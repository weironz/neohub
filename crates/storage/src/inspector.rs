use crate::{read_small_blob, CasStore};
use neohub_db::Database;
use neohub_types::{format_params, BlobState, ModelInspectMeta, NeoHubError, Result};
use serde_json::Value;
use std::collections::BTreeMap;
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;
use tracing::warn;
use uuid::Uuid;

pub const MAX_SAFETENSORS_HEADER_BYTES: u64 = 64 * 1024 * 1024; // 64 MiB anti-bomb cap
const GGUF_MAGIC: &[u8; 4] = b"GGUF";

#[derive(Debug, Clone, Default)]
pub struct ShardTensorStats {
    pub total_parameters: u64,
    pub dtype_bytes: BTreeMap<String, u64>,
}

/// Inspect a single `safetensors` file by reading ONLY its 8-byte length prefix + JSON header.
/// Never loads tensor payloads into RAM.
pub fn inspect_safetensors_file(path: &Path) -> Result<ShardTensorStats> {
    let mut file = std::fs::File::open(path)
        .map_err(|e| NeoHubError::Storage(format!("open safetensors failed: {e}")))?;
    let mut len_buf = [0u8; 8];
    file.read_exact(&mut len_buf)
        .map_err(|e| NeoHubError::BadRequest(format!("invalid safetensors length prefix: {e}")))?;
    let header_len = u64::from_le_bytes(len_buf);
    if header_len == 0 || header_len > MAX_SAFETENSORS_HEADER_BYTES {
        return Err(NeoHubError::BadRequest(format!(
            "safetensors header length {header_len} exceeds safety limit {MAX_SAFETENSORS_HEADER_BYTES}"
        )));
    }
    let mut header_buf = vec![0u8; header_len as usize];
    file.read_exact(&mut header_buf)
        .map_err(|e| NeoHubError::BadRequest(format!("truncated safetensors header: {e}")))?;
    // Validate binary framing via official Hugging Face safetensors crate
    let mut framed = Vec::with_capacity(8 + header_buf.len());
    framed.extend_from_slice(&len_buf);
    framed.extend_from_slice(&header_buf);
    let _ = safetensors::SafeTensors::read_metadata(&framed);
    parse_safetensors_header_json(&header_buf)
}

pub fn parse_safetensors_header_json(header_bytes: &[u8]) -> Result<ShardTensorStats> {
    let val: Value = serde_json::from_slice(header_bytes)
        .map_err(|e| NeoHubError::BadRequest(format!("invalid safetensors JSON header: {e}")))?;
    let Some(map) = val.as_object() else {
        return Err(NeoHubError::BadRequest(
            "safetensors header is not a JSON object".into(),
        ));
    };
    let mut stats = ShardTensorStats::default();
    for (name, entry) in map {
        if name == "__metadata__" {
            continue;
        }
        let Some(obj) = entry.as_object() else {
            continue;
        };
        let dtype = obj
            .get("dtype")
            .and_then(|v| v.as_str())
            .unwrap_or("UNKNOWN")
            .to_string();
        let params: u64 = obj
            .get("shape")
            .and_then(|v| v.as_array())
            .map(|dims| {
                dims.iter()
                    .filter_map(|d| d.as_u64())
                    .fold(1u64, |acc, d| acc.saturating_mul(d))
            })
            .unwrap_or(0);
        let byte_size = obj
            .get("data_offsets")
            .and_then(|v| v.as_array())
            .filter(|a| a.len() == 2)
            .and_then(|a| {
                let start = a[0].as_u64()?;
                let end = a[1].as_u64()?;
                Some(end.saturating_sub(start))
            })
            .unwrap_or_else(|| params.saturating_mul(dtype_elem_bytes(&dtype)));

        stats.total_parameters = stats.total_parameters.saturating_add(params);
        *stats.dtype_bytes.entry(dtype).or_insert(0) += byte_size;
    }
    Ok(stats)
}

fn dtype_elem_bytes(dtype: &str) -> u64 {
    match dtype.to_ascii_uppercase().as_str() {
        "F64" | "I64" => 8,
        "F32" | "I32" | "U32" => 4,
        "F16" | "BF16" | "I16" | "U16" => 2,
        "F8_E4M3" | "F8_E5M2" | "I8" | "U8" | "BOOL" => 1,
        _ => 2,
    }
}

/// Build aggregated `ModelInspectMeta` from shard stats, optional `config.json`, and optional `model.safetensors.index.json`.
pub fn aggregate_safetensors_meta(
    shard_stats: &[ShardTensorStats],
    config_json: Option<&Value>,
    index_json: Option<&Value>,
    shard_count_hint: Option<u32>,
) -> ModelInspectMeta {
    let mut total_params = 0u64;
    let mut dtype_bytes: BTreeMap<String, u64> = BTreeMap::new();
    for s in shard_stats {
        total_params = total_params.saturating_add(s.total_parameters);
        for (k, v) in &s.dtype_bytes {
            *dtype_bytes.entry(k.clone()).or_insert(0) += *v;
        }
    }

    let mut weight_bytes: u64 = dtype_bytes.values().sum();
    if weight_bytes == 0 {
        if let Some(idx) = index_json {
            weight_bytes = idx
                .get("metadata")
                .and_then(|m| m.get("total_size"))
                .and_then(|v| v.as_u64())
                .unwrap_or(0);
        }
    }

    let architecture = config_json
        .and_then(|c| c.get("architectures"))
        .and_then(|v| v.as_array())
        .and_then(|a| a.first())
        .and_then(|v| v.as_str())
        .map(|s| s.to_string());
    let context_length = config_json.and_then(|c| {
        c.get("max_position_embeddings")
            .or_else(|| c.get("n_ctx"))
            .or_else(|| c.get("context_length"))
            .and_then(|v| v.as_u64())
    });

    let dominant_dtype = dtype_bytes
        .iter()
        .max_by_key(|(_, &b)| b)
        .map(|(k, _)| k.clone());

    let shard_count = shard_count_hint.or_else(|| {
        index_json
            .and_then(|idx| idx.get("weight_map"))
            .and_then(|wm| wm.as_object())
            .map(|m| {
                let mut set = std::collections::HashSet::new();
                for v in m.values() {
                    if let Some(s) = v.as_str() {
                        set.insert(s);
                    }
                }
                set.len() as u32
            })
    });

    let (weight_gb, rec_vram, gpu_spec) = estimate_vram(weight_bytes);
    ModelInspectMeta {
        format: Some("safetensors".into()),
        shard_count,
        architecture,
        model_name: None,
        total_parameters: (total_params > 0).then_some(total_params),
        parameter_label: (total_params > 0).then(|| format_params(total_params)),
        dominant_dtype,
        dtype_bytes,
        context_length,
        weight_size_gb: (weight_bytes > 0).then_some(weight_gb),
        recommended_vram_gb: (weight_bytes > 0).then_some(rec_vram),
        recommended_gpu_spec: (weight_bytes > 0).then_some(gpu_spec),
    }
}

/// Inspect a `GGUF` v2/v3 file header without reading tensor data.
pub fn inspect_gguf_file(path: &Path) -> Result<ModelInspectMeta> {
    let total_file_bytes = std::fs::metadata(path)
        .map_err(|e| NeoHubError::Storage(format!("stat gguf failed: {e}")))?
        .len();
    let mut file = std::fs::File::open(path)
        .map_err(|e| NeoHubError::Storage(format!("open gguf failed: {e}")))?;

    let mut magic = [0u8; 4];
    file.read_exact(&mut magic)
        .map_err(|e| NeoHubError::BadRequest(format!("invalid gguf magic: {e}")))?;
    if &magic != GGUF_MAGIC {
        return Err(NeoHubError::BadRequest(
            "file is not a valid GGUF binary".into(),
        ));
    }

    let version = read_u32_le(&mut file)?;
    if !(2..=3).contains(&version) {
        return Err(NeoHubError::BadRequest(format!(
            "unsupported GGUF version: {version}"
        )));
    }
    let _tensor_count = read_u64_le(&mut file)?;
    let kv_count = read_u64_le(&mut file)?;

    let mut arch: Option<String> = None;
    let mut name: Option<String> = None;
    let mut size_label: Option<String> = None;
    let mut file_type: Option<u32> = None;
    let mut context_length: Option<u64> = None;

    for _ in 0..kv_count.min(1024) {
        let key = read_gguf_string(&mut file)?;
        let val_type = read_u32_le(&mut file)?;
        match val_type {
            8 => {
                // STRING
                let s = read_gguf_string(&mut file)?;
                match key.as_str() {
                    "general.architecture" => arch = Some(s),
                    "general.name" => name = Some(s),
                    "general.size_label" => size_label = Some(s),
                    _ => {}
                }
            }
            4 => {
                // UINT32
                let v = read_u32_le(&mut file)?;
                if key == "general.file_type" {
                    file_type = Some(v);
                } else if key.ends_with(".context_length") {
                    context_length = Some(v as u64);
                }
            }
            10 => {
                // UINT64
                let v = read_u64_le(&mut file)?;
                if key.ends_with(".context_length") {
                    context_length = Some(v);
                }
            }
            0 | 1 | 7 => skip_bytes(&mut file, 1)?,
            2 | 3 => skip_bytes(&mut file, 2)?,
            5 | 6 => skip_bytes(&mut file, 4)?,
            11 | 12 => skip_bytes(&mut file, 8)?,
            9 => {
                // ARRAY
                let elem_type = read_u32_le(&mut file)?;
                let len = read_u64_le(&mut file)?;
                skip_gguf_array(&mut file, elem_type, len)?;
            }
            other => {
                return Err(NeoHubError::BadRequest(format!(
                    "unknown GGUF KV value type {other}"
                )));
            }
        }
    }

    let dominant_dtype = file_type.map(|ft| gguf_file_type_label(ft).to_string());
    let (weight_gb, rec_vram, gpu_spec) = estimate_vram(total_file_bytes);
    let mut dtype_bytes = BTreeMap::new();
    if let Some(dt) = &dominant_dtype {
        dtype_bytes.insert(dt.clone(), total_file_bytes);
    }

    Ok(ModelInspectMeta {
        format: Some("gguf".into()),
        shard_count: Some(1),
        architecture: arch,
        model_name: name,
        total_parameters: None,
        parameter_label: size_label,
        dominant_dtype,
        dtype_bytes,
        context_length,
        weight_size_gb: Some(weight_gb),
        recommended_vram_gb: Some(rec_vram),
        recommended_gpu_spec: Some(gpu_spec),
    })
}

pub fn estimate_vram(weight_bytes: u64) -> (f64, u64, String) {
    let weight_gb = (weight_bytes as f64) / (1024.0 * 1024.0 * 1024.0);
    let rounded_gb = (weight_gb * 100.0).round() / 100.0;
    let rec = ((weight_gb * 1.20) + 2.0).ceil() as u64;
    let spec = if rec <= 24 {
        "1x RTX 4090 / L4 (24G)".to_string()
    } else if rec <= 48 {
        "1x L40S / A6000 (48G)".to_string()
    } else if rec <= 80 {
        "1x A100 / H100 (80G)".to_string()
    } else if rec <= 160 {
        "2x H100 / A100 (80G)".to_string()
    } else if rec <= 320 {
        "4x H100 (80G) or 4x H200 (141G)".to_string()
    } else if rec <= 640 {
        "8x H100 (80G)".to_string()
    } else {
        "8x H200 (141G) or 2x 8xH100 (80G)".to_string()
    };
    (rounded_gb, rec, spec)
}

fn gguf_file_type_label(ft: u32) -> &'static str {
    match ft {
        0 => "F32",
        1 => "F16",
        2 => "Q4_0",
        3 => "Q4_1",
        7 => "Q8_0",
        10 => "Q2_K",
        12 => "Q3_K_M",
        15 => "Q4_K_M",
        17 => "Q5_K_M",
        18 => "Q6_K",
        32 => "BF16",
        _ => "QUANT",
    }
}

fn read_u32_le(r: &mut impl Read) -> Result<u32> {
    let mut b = [0u8; 4];
    r.read_exact(&mut b)
        .map_err(|e| NeoHubError::BadRequest(format!("gguf read u32 failed: {e}")))?;
    Ok(u32::from_le_bytes(b))
}

fn read_u64_le(r: &mut impl Read) -> Result<u64> {
    let mut b = [0u8; 8];
    r.read_exact(&mut b)
        .map_err(|e| NeoHubError::BadRequest(format!("gguf read u64 failed: {e}")))?;
    Ok(u64::from_le_bytes(b))
}

fn read_gguf_string(r: &mut impl Read) -> Result<String> {
    let len = read_u64_le(r)?;
    if len > 1024 * 1024 {
        return Err(NeoHubError::BadRequest(format!(
            "gguf string length {len} exceeds 1 MiB cap"
        )));
    }
    let mut buf = vec![0u8; len as usize];
    r.read_exact(&mut buf)
        .map_err(|e| NeoHubError::BadRequest(format!("gguf read string failed: {e}")))?;
    Ok(String::from_utf8_lossy(&buf).into_owned())
}

fn skip_bytes(r: &mut impl Seek, n: i64) -> Result<()> {
    r.seek(SeekFrom::Current(n))
        .map_err(|e| NeoHubError::BadRequest(format!("gguf seek failed: {e}")))?;
    Ok(())
}

fn skip_gguf_array<R: Read + Seek>(r: &mut R, elem_type: u32, len: u64) -> Result<()> {
    match elem_type {
        0 | 1 | 7 => skip_bytes(r, len as i64),
        2 | 3 => skip_bytes(r, (len.saturating_mul(2)) as i64),
        4..=6 => skip_bytes(r, (len.saturating_mul(4)) as i64),
        10..=12 => skip_bytes(r, (len.saturating_mul(8)) as i64),
        8 => {
            for _ in 0..len.min(1_000_000) {
                let slen = read_u64_le(r)?;
                skip_bytes(r, slen as i64)?;
            }
            Ok(())
        }
        _ => Err(NeoHubError::BadRequest(format!(
            "unsupported GGUF array element type {elem_type}"
        ))),
    }
}

/// Run the pure-Rust `safetensors` / `GGUF` inspector on all ready files of `revision_id`
/// and store the extracted architecture & VRAM sizing metadata in `repositories.model_meta`.
pub async fn inspect_and_save_model_meta(
    db: &Database,
    cas: &CasStore,
    repo_id: Uuid,
    revision_id: Uuid,
) -> Result<()> {
    let entries = db.repos().list_tree_entries(revision_id).await?;
    let mut config_json: Option<Value> = None;
    let mut index_json: Option<Value> = None;
    let mut shard_stats: Vec<ShardTensorStats> = Vec::new();
    let mut gguf_meta = None;

    for e in &entries {
        if e.storage_state != Some(BlobState::Ready) {
            continue;
        }
        let lower = e.file_path.to_ascii_lowercase();
        if lower == "config.json" {
            if let Ok(b) = read_small_blob(cas, &e.blob_sha256, 2 * 1024 * 1024).await {
                config_json = serde_json::from_slice(&b).ok();
            }
        } else if lower.ends_with("safetensors.index.json") {
            if let Ok(b) = read_small_blob(cas, &e.blob_sha256, 16 * 1024 * 1024).await {
                index_json = serde_json::from_slice(&b).ok();
            }
        } else if lower.ends_with(".safetensors") {
            if let Ok(Some(path)) = cas.local_blob_path(&e.blob_sha256) {
                match inspect_safetensors_file(&path) {
                    Ok(st) => shard_stats.push(st),
                    Err(err) => {
                        warn!(file = %e.file_path, error = %err, "safetensors inspect failed")
                    }
                }
            }
        } else if lower.ends_with(".gguf") && gguf_meta.is_none() {
            if let Ok(Some(path)) = cas.local_blob_path(&e.blob_sha256) {
                match inspect_gguf_file(&path) {
                    Ok(m) => gguf_meta = Some(m),
                    Err(err) => warn!(file = %e.file_path, error = %err, "gguf inspect failed"),
                }
            }
        }
    }

    let meta = if let Some(m) = gguf_meta {
        m
    } else if !shard_stats.is_empty() || index_json.is_some() {
        let count = (!shard_stats.is_empty()).then_some(shard_stats.len() as u32);
        aggregate_safetensors_meta(
            &shard_stats,
            config_json.as_ref(),
            index_json.as_ref(),
            count,
        )
    } else {
        return Ok(());
    };

    db.repos().update_model_meta(repo_id, &meta).await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    #[test]
    fn inspects_safetensors_and_rejects_header_bomb() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("model.safetensors");
        let header = serde_json::json!({
            "__metadata__": {"format": "pt"},
            "embed.weight": {"dtype": "BF16", "shape": [1000, 1024], "data_offsets": [0, 2048000]},
            "lm_head.weight": {"dtype": "BF16", "shape": [1000, 1024], "data_offsets": [2048000, 4096000]}
        })
        .to_string();
        let mut f = std::fs::File::create(&path).unwrap();
        f.write_all(&(header.len() as u64).to_le_bytes()).unwrap();
        f.write_all(header.as_bytes()).unwrap();
        f.write_all(&[0u8; 64]).unwrap(); // tiny dummy tensor tail

        let shard = inspect_safetensors_file(&path).unwrap();
        assert_eq!(shard.total_parameters, 2_048_000);
        let cfg = serde_json::json!({"architectures": ["Qwen3ForCausalLM"], "max_position_embeddings": 32768});
        let meta = aggregate_safetensors_meta(&[shard], Some(&cfg), None, Some(1));
        assert_eq!(meta.architecture.as_deref(), Some("Qwen3ForCausalLM"));
        assert_eq!(meta.dominant_dtype.as_deref(), Some("BF16"));
        assert_eq!(meta.parameter_label.as_deref(), Some("2M"));
        assert_eq!(meta.context_length, Some(32768));
        assert!(meta.recommended_vram_gb.unwrap() >= 2);

        // Header bomb (> 64 MiB) must be rejected immediately
        let bomb_path = dir.path().join("bomb.safetensors");
        std::fs::write(&bomb_path, (MAX_SAFETENSORS_HEADER_BYTES + 1).to_le_bytes()).unwrap();
        assert!(inspect_safetensors_file(&bomb_path).is_err());
    }

    #[test]
    fn inspects_gguf_v3_header() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("demo.gguf");
        let mut buf = Vec::new();
        buf.extend_from_slice(b"GGUF");
        buf.extend_from_slice(&3u32.to_le_bytes()); // version 3
        buf.extend_from_slice(&12u64.to_le_bytes()); // tensor_count
        buf.extend_from_slice(&4u64.to_le_bytes()); // kv_count

        let push_str = |b: &mut Vec<u8>, s: &str| {
            b.extend_from_slice(&(s.len() as u64).to_le_bytes());
            b.extend_from_slice(s.as_bytes());
        };
        push_str(&mut buf, "general.architecture");
        buf.extend_from_slice(&8u32.to_le_bytes());
        push_str(&mut buf, "llama");

        push_str(&mut buf, "general.size_label");
        buf.extend_from_slice(&8u32.to_le_bytes());
        push_str(&mut buf, "8B");

        push_str(&mut buf, "general.file_type");
        buf.extend_from_slice(&4u32.to_le_bytes());
        buf.extend_from_slice(&15u32.to_le_bytes()); // Q4_K_M

        push_str(&mut buf, "llama.context_length");
        buf.extend_from_slice(&4u32.to_le_bytes());
        buf.extend_from_slice(&131072u32.to_le_bytes());

        std::fs::write(&path, &buf).unwrap();
        let meta = inspect_gguf_file(&path).unwrap();
        assert_eq!(meta.format.as_deref(), Some("gguf"));
        assert_eq!(meta.architecture.as_deref(), Some("llama"));
        assert_eq!(meta.parameter_label.as_deref(), Some("8B"));
        assert_eq!(meta.dominant_dtype.as_deref(), Some("Q4_K_M"));
        assert_eq!(meta.context_length, Some(131072));
    }
}
