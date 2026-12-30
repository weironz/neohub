use axum::http::{header, StatusCode};
use neohub_db::{AccessTracker, Database};
use neohub_hf_api::auth::generate_token;
use neohub_hf_api::{router, sha256_hex, HfAppState};
use neohub_storage::CasStore;
use neohub_types::{NeoHubConfig, TokenScopes};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;
use tokio::net::TcpListener;

fn make_safetensors_bytes(tensor_name: &str, rows: usize, cols: usize) -> Vec<u8> {
    let payload_len = rows * cols * 2; // BF16
    let hdr = json!({
        "__metadata__": { "format": "pt" },
        tensor_name: {
            "dtype": "BF16",
            "shape": [rows, cols],
            "data_offsets": [0, payload_len]
        }
    })
    .to_string();
    let mut buf = Vec::with_capacity(8 + hdr.len() + payload_len);
    buf.extend_from_slice(&(hdr.len() as u64).to_le_bytes());
    buf.extend_from_slice(hdr.as_bytes());
    buf.resize(buf.len() + payload_len, 0x42);
    buf
}

#[tokio::test]
async fn m3_upload_lfs_dedup_rbac_and_audit() {
    #[allow(deprecated)]
    let _ = rustls::crypto::ring::default_provider().install_default();
    let dir = tempfile::tempdir().unwrap();
    let db_path = dir.path().join("m3.db");
    let cas_dir = dir.path().join("cas");

    let mut cfg = NeoHubConfig::default();
    cfg.database.url = format!("sqlite://{}?mode=rwc", db_path.display());
    cfg.storage.backend = "fs".into();
    cfg.storage.fs_root = cas_dir.display().to_string();
    cfg.auth.admin_token = Some("nh_admin_test_bootstrap".into());
    cfg.upstreams = vec![];

    let db = Database::connect_and_migrate(&cfg.database.url, 4, 4)
        .await
        .unwrap();
    let cas = CasStore::from_config(&cfg.storage).unwrap();
    let tracker = AccessTracker::spawn(db.clone(), Duration::from_millis(50));
    let state = HfAppState::new(Arc::new(cfg), db.clone(), cas, tracker);

    // Issue tenant-acme write token and tenant-other write token
    let mut acme_projects = BTreeMap::new();
    acme_projects.insert("tenant-acme".into(), vec!["read".into(), "write".into()]);
    let acme_scopes = TokenScopes {
        is_admin: false,
        public_proxy_read: true,
        global: vec![],
        projects: acme_projects,
    };
    let (acme_tok, acme_prefix, acme_sha) = generate_token("w");
    db.auth()
        .create_token(None, "acme-ci", &acme_prefix, &acme_sha, &acme_scopes, None)
        .await
        .unwrap();

    let mut other_projects = BTreeMap::new();
    other_projects.insert("tenant-other".into(), vec!["read".into(), "write".into()]);
    let other_scopes = TokenScopes {
        is_admin: false,
        public_proxy_read: true,
        global: vec![],
        projects: other_projects,
    };
    let (other_tok, other_prefix, other_sha) = generate_token("w");
    db.auth()
        .create_token(
            None,
            "other-ci",
            &other_prefix,
            &other_sha,
            &other_scopes,
            None,
        )
        .await
        .unwrap();

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let base = format!("http://{addr}");
    let app = router().with_state(state.clone());
    let server = tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });

    let client = reqwest::Client::new();

    // 1. whoami-v2: 401 anonymous, 200 with valid token
    let res = client
        .get(format!("{base}/api/whoami-v2"))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::UNAUTHORIZED);

    let res = client
        .get(format!("{base}/api/whoami-v2"))
        .bearer_auth(&acme_tok)
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    let who: Value = res.json().await.unwrap();
    assert_eq!(who["name"], "acme-ci");
    assert_eq!(who["orgs"][0]["name"], "tenant-acme");

    // 2. Create private repo under tenant-acme
    let res = client
        .post(format!("{base}/api/repos/create"))
        .bearer_auth(&acme_tok)
        .json(&json!({
            "name": "demo-model",
            "organization": "tenant-acme",
            "private": true,
            "type": "model"
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);

    // 3. Preupload: config.json -> regular, model.safetensors -> lfs
    let weights = make_safetensors_bytes("w.weight", 64, 32);
    let weights_oid = hex::encode(Sha256::digest(&weights));
    let res = client
        .post(format!(
            "{base}/api/models/tenant-acme/demo-model/preupload/main"
        ))
        .bearer_auth(&acme_tok)
        .json(&json!({
            "files": [
                { "path": "config.json", "size": 48 },
                { "path": "model.safetensors", "size": weights.len() }
            ]
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    let pre: Value = res.json().await.unwrap();
    assert_eq!(pre["files"][0]["uploadMode"], "regular");
    assert_eq!(pre["files"][1]["uploadMode"], "lfs");

    // 4. LFS Batch upload (first time -> includes upload + verify actions)
    let res = client
        .post(format!(
            "{base}/tenant-acme/demo-model.git/info/lfs/objects/batch"
        ))
        .bearer_auth(&acme_tok)
        .json(&json!({
            "operation": "upload",
            "objects": [{ "oid": weights_oid, "size": weights.len() }]
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    let batch: Value = res.json().await.unwrap();
    let up_href = batch["objects"][0]["actions"]["upload"]["href"]
        .as_str()
        .unwrap()
        .to_string();
    let vr_href = batch["objects"][0]["actions"]["verify"]["href"]
        .as_str()
        .unwrap()
        .to_string();

    // Corrupt PUT must be rejected with 400
    let bad_put = client
        .put(&up_href)
        .body(vec![0u8; weights.len()])
        .send()
        .await
        .unwrap();
    assert_eq!(bad_put.status(), StatusCode::BAD_REQUEST);

    // Valid streaming PUT (no Bearer token!) + verify
    let put = client
        .put(&up_href)
        .body(weights.clone())
        .send()
        .await
        .unwrap();
    assert_eq!(put.status(), StatusCode::OK);
    let vr = client.post(&vr_href).send().await.unwrap();
    assert_eq!(vr.status(), StatusCode::OK);

    // 5. Commit NDJSON (config.json + model.safetensors)
    let cfg_json =
        json!({"architectures": ["TinyLlamaForCausalLM"], "max_position_embeddings": 4096})
            .to_string();
    let cfg_b64 = base64::Engine::encode(
        &base64::engine::general_purpose::STANDARD,
        cfg_json.as_bytes(),
    );
    let ndjson = format!(
        "{}\n{}\n{}\n",
        json!({"key": "header", "value": {"summary": "initial upload"}}),
        json!({"key": "file", "value": {"path": "config.json", "encoding": "base64", "content": cfg_b64}}),
        json!({"key": "lfsFile", "value": {"path": "model.safetensors", "oid": weights_oid, "size": weights.len()}}),
    );
    let commit = client
        .post(format!(
            "{base}/api/models/tenant-acme/demo-model/commit/main"
        ))
        .bearer_auth(&acme_tok)
        .header(header::CONTENT_TYPE, "application/x-ndjson")
        .body(ndjson)
        .send()
        .await
        .unwrap();
    assert_eq!(commit.status(), StatusCode::OK);
    let cbody: Value = commit.json().await.unwrap();
    assert!(cbody["commitOid"].as_str().unwrap().len() == 40);

    // Pure-Rust inspector must have populated model_meta right after commit
    let repo_rec = db
        .repos()
        .get_by_ns_name("tenant-acme", neohub_types::RepoKind::Model, "demo-model")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        repo_rec.model_meta.architecture.as_deref(),
        Some("TinyLlamaForCausalLM")
    );
    assert_eq!(repo_rec.model_meta.dominant_dtype.as_deref(), Some("BF16"));

    // 6. CAS Dedup Hit: 2nd repo sharing exact same weights omits `actions`
    let _ = client
        .post(format!("{base}/api/repos/create"))
        .bearer_auth(&acme_tok)
        .json(&json!({"name": "demo-v2", "organization": "tenant-acme", "private": true}))
        .send()
        .await
        .unwrap();
    let dedup_batch: Value = client
        .post(format!(
            "{base}/tenant-acme/demo-v2.git/info/lfs/objects/batch"
        ))
        .bearer_auth(&acme_tok)
        .json(&json!({
            "operation": "upload",
            "objects": [{ "oid": weights_oid, "size": weights.len() }]
        }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(
        dedup_batch["objects"][0].get("actions").is_none(),
        "expected CAS dedup hit to omit actions, got {dedup_batch}"
    );

    // 7. RBAC isolation: anonymous gets 401, tenant-other gets 403, tenant-acme gets 200
    let anon_info = client
        .get(format!("{base}/api/models/tenant-acme/demo-model"))
        .send()
        .await
        .unwrap();
    assert_eq!(anon_info.status(), StatusCode::UNAUTHORIZED);

    let other_dl = client
        .get(format!(
            "{base}/tenant-acme/demo-model/resolve/main/model.safetensors"
        ))
        .bearer_auth(&other_tok)
        .send()
        .await
        .unwrap();
    assert_eq!(other_dl.status(), StatusCode::FORBIDDEN);

    let acme_dl = client
        .get(format!(
            "{base}/tenant-acme/demo-model/resolve/main/model.safetensors"
        ))
        .bearer_auth(&acme_tok)
        .send()
        .await
        .unwrap();
    assert_eq!(acme_dl.status(), StatusCode::OK);
    let got_bytes = acme_dl.bytes().await.unwrap();
    assert_eq!(got_bytes.as_ref(), weights.as_slice());

    // Ensure non-admin token cannot write to tenant-acme
    let other_write = client
        .post(format!("{base}/api/repos/create"))
        .bearer_auth(&other_tok)
        .json(&json!({"name": "hacked", "organization": "tenant-acme", "private": true}))
        .send()
        .await
        .unwrap();
    assert_eq!(other_write.status(), StatusCode::FORBIDDEN);

    // Verify audit events contain repo.create, repo.push, auth.denied
    tokio::time::sleep(Duration::from_millis(100)).await;
    let events = db.audit().list(None, None, 100).await.unwrap();
    assert!(events.iter().any(|e| e.action == "repo.create"));
    assert!(events.iter().any(|e| e.action == "repo.push"));
    assert!(events.iter().any(|e| e.action == "auth.denied"));
    let _ = sha256_hex("ok");

    server.abort();
}
