use neohub_types::{NeoHubError, Result, StorageConfig};
use opendal::{services, Operator};
use std::path::{Path, PathBuf};
use std::time::Duration;

#[derive(Clone, Debug)]
pub struct CasStore {
    op: Operator,
    backend_name: &'static str,
    fs_root: Option<PathBuf>,
    staging_dir: PathBuf,
    s3_presigned_enabled: bool,
    max_capacity_bytes: Option<u64>,
}

impl CasStore {
    pub fn from_config(cfg: &StorageConfig) -> Result<Self> {
        let backend_lower = cfg.backend.to_ascii_lowercase();
        if backend_lower == "s3" {
            let bucket = cfg.s3_bucket.as_deref().ok_or_else(|| {
                NeoHubError::BadRequest("s3_bucket is required when storage.backend = 's3'".into())
            })?;
            let mut builder = services::S3::default()
                .bucket(bucket)
                .region(&cfg.s3_region);
            if let Some(ep) = &cfg.s3_endpoint {
                builder = builder.endpoint(ep);
            }
            if let Some(ak) = &cfg.s3_access_key {
                builder = builder.access_key_id(ak);
            }
            if let Some(sk) = &cfg.s3_secret_key {
                builder = builder.secret_access_key(sk);
            }
            let op = Operator::new(builder)
                .map_err(|e| NeoHubError::Storage(format!("init s3 operator failed: {e}")))?
                .finish();

            let staging_dir = cfg
                .local_cache_dir
                .as_deref()
                .map(|d| PathBuf::from(d).join("staging"))
                .unwrap_or_else(|| PathBuf::from(&cfg.fs_root).join("staging"));
            std::fs::create_dir_all(staging_dir.join("inflight"))
                .map_err(|e| NeoHubError::Storage(format!("create staging dir failed: {e}")))?;
            std::fs::create_dir_all(staging_dir.join("uploads"))
                .map_err(|e| NeoHubError::Storage(format!("create upload staging failed: {e}")))?;

            Ok(Self {
                op,
                backend_name: "s3",
                fs_root: None,
                staging_dir,
                s3_presigned_enabled: cfg.enable_s3_presigned_redirect,
                max_capacity_bytes: cfg.max_capacity_bytes.or(cfg.local_cache_max_bytes),
            })
        } else {
            let root = PathBuf::from(&cfg.fs_root);
            std::fs::create_dir_all(root.join("blobs/sha256"))
                .map_err(|e| NeoHubError::Storage(format!("create cas dir failed: {e}")))?;
            let staging_dir = root.join("staging");
            std::fs::create_dir_all(staging_dir.join("inflight"))
                .map_err(|e| NeoHubError::Storage(format!("create staging dir failed: {e}")))?;
            std::fs::create_dir_all(staging_dir.join("uploads"))
                .map_err(|e| NeoHubError::Storage(format!("create upload staging failed: {e}")))?;
            std::fs::create_dir_all(root.join("bundles"))
                .map_err(|e| NeoHubError::Storage(format!("create bundles dir failed: {e}")))?;

            let builder = services::Fs::default().root(&root.to_string_lossy());
            let op = Operator::new(builder)
                .map_err(|e| NeoHubError::Storage(format!("init fs operator failed: {e}")))?
                .finish();

            Ok(Self {
                op,
                backend_name: "fs",
                fs_root: Some(root),
                staging_dir,
                s3_presigned_enabled: false,
                max_capacity_bytes: cfg.max_capacity_bytes,
            })
        }
    }

    pub fn operator(&self) -> &Operator {
        &self.op
    }

    pub fn backend_name(&self) -> &'static str {
        self.backend_name
    }

    pub fn fs_root(&self) -> Option<&Path> {
        self.fs_root.as_deref()
    }

    pub fn staging_dir(&self) -> &Path {
        &self.staging_dir
    }

    pub fn s3_presigned_enabled(&self) -> bool {
        self.s3_presigned_enabled && self.backend_name == "s3"
    }

    pub fn max_capacity_bytes(&self) -> Option<u64> {
        self.max_capacity_bytes
    }

    /// 2-level fan-out CAS object key: `blobs/sha256/{ab}/{cd}/{sha256}`.
    pub fn blob_key(sha256: &str) -> Result<String> {
        if sha256.len() != 64 || !sha256.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err(NeoHubError::BadRequest(format!(
                "invalid sha256 digest: '{sha256}'"
            )));
        }
        let lower = sha256.to_ascii_lowercase();
        Ok(format!(
            "blobs/sha256/{}/{}/{}",
            &lower[0..2],
            &lower[2..4],
            lower
        ))
    }

    /// Absolute local filesystem path for a CAS blob (only when backend is `fs`).
    pub fn local_blob_path(&self, sha256: &str) -> Result<Option<PathBuf>> {
        let key = Self::blob_key(sha256)?;
        Ok(self.fs_root.as_ref().map(|r| r.join(key)))
    }

    pub fn inflight_staging_path(&self, sha256: &str) -> PathBuf {
        self.staging_dir
            .join("inflight")
            .join(format!("{}.part", sha256.to_ascii_lowercase()))
    }

    pub fn upload_staging_path(&self, upload_id: &str) -> PathBuf {
        self.staging_dir
            .join("uploads")
            .join(format!("{upload_id}.part"))
    }

    pub async fn exists(&self, sha256: &str) -> Result<bool> {
        let key = Self::blob_key(sha256)?;
        self.op
            .exists(&key)
            .await
            .map_err(|e| NeoHubError::Storage(format!("exists({key}) failed: {e}")))
    }

    pub async fn stat_size(&self, sha256: &str) -> Result<Option<u64>> {
        let key = Self::blob_key(sha256)?;
        match self.op.stat(&key).await {
            Ok(meta) => Ok(Some(meta.content_length())),
            Err(e) if e.kind() == opendal::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(NeoHubError::Storage(format!("stat({key}) failed: {e}"))),
        }
    }

    pub async fn delete_blob(&self, sha256: &str) -> Result<()> {
        let key = Self::blob_key(sha256)?;
        match self.op.delete(&key).await {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == opendal::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(NeoHubError::Storage(format!("delete({key}) failed: {e}"))),
        }
    }

    /// Generate a short-lived S3 presigned GET URL for offloading ready large blobs.
    pub async fn presign_get(&self, sha256: &str, expire: Duration) -> Result<Option<String>> {
        if !self.s3_presigned_enabled() {
            return Ok(None);
        }
        let key = Self::blob_key(sha256)?;
        let req = self
            .op
            .presign_read(&key, expire)
            .await
            .map_err(|e| NeoHubError::Storage(format!("presign_read({key}) failed: {e}")))?;
        Ok(Some(req.uri().to_string()))
    }

    /// Promote a verified local staging file atomically into the CAS backend.
    pub async fn promote_file(&self, sha256: &str, staging_path: &Path) -> Result<u64> {
        let size = tokio::fs::metadata(staging_path)
            .await
            .map_err(|e| NeoHubError::Storage(format!("stat staging failed: {e}")))?
            .len();

        if let Some(final_path) = self.local_blob_path(sha256)? {
            if let Some(parent) = final_path.parent() {
                tokio::fs::create_dir_all(parent)
                    .await
                    .map_err(|e| NeoHubError::Storage(format!("create fan-out dir failed: {e}")))?;
            }
            if tokio::fs::try_exists(&final_path).await.unwrap_or(false) {
                let _ = tokio::fs::remove_file(staging_path).await;
                return Ok(size);
            }
            match tokio::fs::rename(staging_path, &final_path).await {
                Ok(()) => return Ok(size),
                Err(_) => {
                    // Cross-device fallback: copy + delete
                    tokio::fs::copy(staging_path, &final_path)
                        .await
                        .map_err(|e| NeoHubError::Storage(format!("copy promote failed: {e}")))?;
                    let _ = tokio::fs::remove_file(staging_path).await;
                    return Ok(size);
                }
            }
        }

        // S3 backend: stream staging file via OpenDAL writer
        let key = Self::blob_key(sha256)?;
        if self.op.exists(&key).await.unwrap_or(false) {
            let _ = tokio::fs::remove_file(staging_path).await;
            return Ok(size);
        }
        use tokio::io::AsyncReadExt;
        let mut file = tokio::fs::File::open(staging_path)
            .await
            .map_err(|e| NeoHubError::Storage(format!("open staging for s3 failed: {e}")))?;
        let mut writer = self
            .op
            .writer(&key)
            .await
            .map_err(|e| NeoHubError::Storage(format!("open s3 writer failed: {e}")))?;
        let mut buf = vec![0u8; 1024 * 1024];
        loop {
            let n = file
                .read(&mut buf)
                .await
                .map_err(|e| NeoHubError::Storage(format!("read staging failed: {e}")))?;
            if n == 0 {
                break;
            }
            writer
                .write(buf[..n].to_vec())
                .await
                .map_err(|e| NeoHubError::Storage(format!("s3 write chunk failed: {e}")))?;
        }
        writer
            .close()
            .await
            .map_err(|e| NeoHubError::Storage(format!("s3 close writer failed: {e}")))?;
        let _ = tokio::fs::remove_file(staging_path).await;
        Ok(size)
    }

    /// Best-effort storage capacity probe (uses configured max_capacity_bytes or Linux statvfs).
    pub fn capacity_bytes(&self) -> u64 {
        if let Some(cap) = self.max_capacity_bytes {
            return cap;
        }
        if let Some(root) = &self.fs_root {
            if let Some(bytes) = probe_fs_total_bytes(root) {
                return bytes;
            }
        }
        // Fallback default: 100 GiB
        100 * 1024 * 1024 * 1024
    }
}

#[cfg(unix)]
fn probe_fs_total_bytes(path: &Path) -> Option<u64> {
    let out = std::process::Command::new("df")
        .arg("-B1")
        .arg("--output=size")
        .arg(path)
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let s = String::from_utf8_lossy(&out.stdout);
    s.lines().nth(1)?.trim().parse::<u64>().ok()
}

#[cfg(not(unix))]
fn probe_fs_total_bytes(_path: &Path) -> Option<u64> {
    None
}
