use axum::extract::Path;
use axum::http::{header, HeaderMap, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use axum::Router;
use futures::StreamExt;
use neohub_db::repos::repositories::NewTreeEntry;
use neohub_db::{AccessTracker, Database};
use neohub_hf_api::{router as hf_router, HfAppState};
use neohub_storage::{write_bytes, CasStore, InflightRegistry};
use neohub_sync::bundle::{export_bundle, import_bundle};
use neohub_sync::failover::FailoverChunkFetcher;
use neohub_sync::replication::{run_replicate_pull, run_replicate_push};
use neohub_types::{
    JobType, NeoHubConfig, ProjectKind, ProjectVisibility, RepoKind, SyncJobPayload, SyncMode,
    UpstreamHealth, UpstreamKind,
};
use sha2::{Digest, Sha256};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;
use tokio::net::TcpListener;

async fn init_hub(dir: &std::path::Path, site_id: &str, admin_token: Option<&str>) -> HfAppState {
    let mut cfg = NeoHubConfig::default();
    cfg.server.site_id = site_id.to_string();
    cfg.database.url = format!("sqlite://{}/meta.db?mode=rwc", dir.display());
    cfg.storage.backend = "fs".into();
    cfg.storage.fs_root = dir.join("cas").display().to_string();
    cfg.storage.chunk_size_bytes = 64 * 1024; // 64 KiB chunks for fast deterministic tests
    cfg.auth.admin_token = admin_token.map(|s| s.to_string());
    cfg.upstreams = vec![];

    let db = Database::connect_and_migrate(&cfg.database.url, 4, 4)
        .await
        .unwrap();
    let cas = CasStore::from_config(&cfg.storage).unwrap();
    let tracker = AccessTracker::spawn(db.clone(), Duration::from_millis(50));
    HfAppState::new(Arc::new(cfg), db, cas, tracker)
}

async fn seed_repo(
    state: &HfAppState,
    ns: &str,
    repo_name: &str,
    files: &[(&str, Vec<u8>, bool)],
) -> Vec<(String, String)> {
    let proj = state
        .db
        .projects()
        .create_or_get(ns, ns, ProjectVisibility::Public, ProjectKind::Hosted, None)
        .await
        .unwrap();
    let repo = state
        .db
        .repos()
        .create_or_get(
            proj.id,
            repo_name,
            RepoKind::Model,
            SyncMode::Hosted,
            None,
            None,
            false,
        )
        .await
        .unwrap();
    let rev = state
        .db
        .repos()
        .upsert_revision(
            repo.id,
            "main",
            "1111111111111111111111111111111111111111",
            None,
            Some("seed"),
            Some("tester"),
            true,
        )
        .await
        .unwrap();

    let mut entries = Vec::new();
    let mut out = Vec::new();
    for (path, data, is_lfs) in files {
        let (sha, sz) = write_bytes(&state.cas, data).await.unwrap();
        state
            .db
            .blobs()
            .mark_ready(&sha, sz as i64, None)
            .await
            .unwrap();
        entries.push(NewTreeEntry {
            file_path: (*path).to_string(),
            size_bytes: sz as i64,
            blob_sha256: sha.clone(),
            is_lfs: *is_lfs,
            upstream_etag: Some(sha.clone()),
        });
        out.push(((*path).to_string(), sha));
    }
    state
        .db
        .repos()
        .replace_tree_entries(rev.id, repo.id, &entries, false)
        .await
        .unwrap();
    out
}

#[tokio::test]
async fn m4_failover_switches_mid_download_and_verifies_sha256() {
    #[allow(deprecated)]
    let _ = rustls::crypto::ring::default_provider().install_default();

    let chunk_sz: usize = 64 * 1024;
    let payload: Vec<u8> = (0..(chunk_sz * 3)).map(|i| (i % 251) as u8).collect();
    let expected_sha = hex::encode(Sha256::digest(&payload));

    // Primary returns 503 on chunk #2 (bytes starting at 65536)
    let p_data = Arc::new(payload.clone());
    let primary_app = Router::new().route(
        "/{ns}/{repo}/resolve/{rev}/{*path}",
        get({
            let data = p_data.clone();
            move |headers: HeaderMap, Path(_): Path<(String, String, String, String)>| {
                let d = data.clone();
                async move {
                    let range = headers
                        .get(header::RANGE)
                        .and_then(|v| v.to_str().ok())
                        .unwrap_or("");
                    if range.starts_with(&format!("bytes={chunk_sz}-")) {
                        return (StatusCode::SERVICE_UNAVAILABLE, "simulated 503").into_response();
                    }
                    serve_range(&d, range)
                }
            }
        }),
    );
    let p_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let p_addr = p_listener.local_addr().unwrap();
    let p_srv = tokio::spawn(async move { axum::serve(p_listener, primary_app).await.unwrap() });

    // Secondary serves every chunk reliably
    let s_data = Arc::new(payload.clone());
    let secondary_hits = Arc::new(AtomicUsize::new(0));
    let secondary_app = Router::new().route(
        "/{ns}/{repo}/resolve/{rev}/{*path}",
        get({
            let data = s_data.clone();
            let hits = secondary_hits.clone();
            move |headers: HeaderMap, Path(_): Path<(String, String, String, String)>| {
                let d = data.clone();
                hits.fetch_add(1, Ordering::SeqCst);
                async move {
                    let range = headers
                        .get(header::RANGE)
                        .and_then(|v| v.to_str().ok())
                        .unwrap_or("");
                    serve_range(&d, range)
                }
            }
        }),
    );
    let s_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let s_addr = s_listener.local_addr().unwrap();
    let s_srv = tokio::spawn(async move { axum::serve(s_listener, secondary_app).await.unwrap() });

    let dir = tempfile::tempdir().unwrap();
    let state = init_hub(dir.path(), "dc-east", None).await;
    let up_primary = state
        .db
        .upstreams()
        .upsert(
            "primary-mock",
            UpstreamKind::HuggingFace,
            &format!("http://{p_addr}"),
            None,
            100,
            true,
            8,
        )
        .await
        .unwrap();
    let up_secondary = state
        .db
        .upstreams()
        .upsert(
            "secondary-mock",
            UpstreamKind::ModelScope,
            &format!("http://{s_addr}"),
            None,
            50,
            true,
            8,
        )
        .await
        .unwrap();

    let fetcher = Arc::new(FailoverChunkFetcher::new(
        state.clone(),
        vec![up_primary.clone(), up_secondary],
        RepoKind::Model,
        "org/failover-model".into(),
        "main".into(),
        "model.bin".into(),
    ));
    let inflight = InflightRegistry::new(chunk_sz as u64, "dc-east".into());
    let (tx, _) = inflight
        .get_or_spawn(
            expected_sha.clone(),
            Some(expected_sha.clone()),
            payload.len() as u64,
            None,
            state.cas.clone(),
            state.db.clone(),
            fetcher,
        )
        .await
        .unwrap();

    let mut received = Vec::new();
    let mut s = tx.subscribe_range_stream(state.cas.clone(), None);
    while let Some(item) = s.next().await {
        received.extend_from_slice(&item.unwrap());
    }
    assert_eq!(hex::encode(Sha256::digest(&received)), expected_sha);
    assert!(
        secondary_hits.load(Ordering::SeqCst) >= 1,
        "expected secondary upstream to serve failed chunk"
    );

    let refreshed = state
        .db
        .upstreams()
        .get_by_id(up_primary.id)
        .await
        .unwrap()
        .unwrap();
    assert_ne!(
        refreshed.health_status,
        UpstreamHealth::Healthy,
        "primary should be degraded/down after 503"
    );

    p_srv.abort();
    s_srv.abort();
}

fn serve_range(data: &[u8], range: &str) -> Response {
    if let Some(rest) = range.strip_prefix("bytes=") {
        if let Some((a, b)) = rest.split_once('-') {
            let start: usize = a.parse().unwrap_or(0);
            let end: usize = b.parse().unwrap_or(data.len() - 1).min(data.len() - 1);
            let slice = data[start..=end].to_vec();
            let mut resp = (StatusCode::PARTIAL_CONTENT, slice).into_response();
            resp.headers_mut().insert(
                header::CONTENT_RANGE,
                HeaderValue::from_str(&format!("bytes {start}-{end}/{}", data.len())).unwrap(),
            );
            return resp;
        }
    }
    (StatusCode::OK, data.to_vec()).into_response()
}

#[tokio::test]
async fn m4_cross_site_replication_pull_and_push_with_dedup() {
    #[allow(deprecated)]
    let _ = rustls::crypto::ring::default_provider().install_default();

    let shared_blob = vec![0xABu8; 80 * 1024]; // > 64 KiB -> LFS
    let unique_blob = vec![0xCDu8; 70 * 1024]; // > 64 KiB -> LFS
    let shared_sha = hex::encode(Sha256::digest(&shared_blob));

    let dir_a = tempfile::tempdir().unwrap();
    let dir_b = tempfile::tempdir().unwrap();
    let dir_c = tempfile::tempdir().unwrap();

    let hub_a = init_hub(dir_a.path(), "dc-global", Some("nh_admin_a")).await;
    let hub_b = init_hub(dir_b.path(), "dc-east", Some("nh_admin_b")).await;
    let hub_c = init_hub(dir_c.path(), "dc-west", Some("nh_admin_c")).await;

    seed_repo(
        &hub_a,
        "deepseek-ai",
        "demo-r1",
        &[
            ("config.json", br#"{"model_type":"llama"}"#.to_vec(), false),
            ("shared.safetensors", shared_blob.clone(), true),
            ("unique.safetensors", unique_blob.clone(), true),
        ],
    )
    .await;

    // Pre-seed shared_blob in Hub-B so replicate_pull must skip it!
    let (s2, sz2) = write_bytes(&hub_b.cas, &shared_blob).await.unwrap();
    assert_eq!(s2, shared_sha);
    hub_b
        .db
        .blobs()
        .mark_ready(&s2, sz2 as i64, None)
        .await
        .unwrap();

    // Serve Hub-A with download hit counter
    let a_dl_paths = Arc::new(tokio::sync::Mutex::new(Vec::<String>::new()));
    let a_app = hf_router()
        .with_state(hub_a.clone())
        .layer(axum::middleware::from_fn({
            let log = a_dl_paths.clone();
            move |req: axum::extract::Request, next: axum::middleware::Next| {
                let l = log.clone();
                let uri = req.uri().path().to_string();
                async move {
                    if uri.contains("/resolve/") {
                        l.lock().await.push(uri);
                    }
                    next.run(req).await
                }
            }
        }));
    let a_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let a_addr = a_listener.local_addr().unwrap();
    let a_srv = tokio::spawn(async move { axum::serve(a_listener, a_app).await.unwrap() });

    hub_b
        .db
        .upstreams()
        .upsert(
            "dc-global-peer-hub",
            UpstreamKind::NeoHub,
            &format!("http://{a_addr}"),
            Some("nh_admin_a"),
            100,
            true,
            8,
        )
        .await
        .unwrap();

    let pull_job = hub_b
        .db
        .sync_jobs()
        .create(
            JobType::ReplicatePull,
            None,
            Some("main"),
            &SyncJobPayload {
                namespace: Some("deepseek-ai".into()),
                repo: Some("demo-r1".into()),
                repo_type: Some(RepoKind::Model),
                source_upstream: Some("dc-global-peer-hub".into()),
                pin: true,
                ..Default::default()
            },
            80,
        )
        .await
        .unwrap();
    let pulled_bytes = run_replicate_pull(&hub_b, &pull_job).await.unwrap();
    assert!(pulled_bytes > 0);

    let hits = a_dl_paths.lock().await.clone();
    assert!(
        !hits.iter().any(|p| p.ends_with("shared.safetensors")),
        "replicate_pull should have skipped shared.safetensors already in Hub-B CAS, hits={hits:?}"
    );
    assert!(
        hits.iter().any(|p| p.ends_with("unique.safetensors")),
        "replicate_pull must pull missing unique.safetensors, hits={hits:?}"
    );

    let b_repo = hub_b
        .db
        .repos()
        .get_by_ns_name("deepseek-ai", RepoKind::Model, "demo-r1")
        .await
        .unwrap()
        .unwrap();
    assert!(b_repo.is_pinned);

    // Now test replicate_push from Hub-A -> Hub-C (with pre-seeded shared_blob on Hub-C -> dedup!)
    let (sc, szc) = write_bytes(&hub_c.cas, &shared_blob).await.unwrap();
    hub_c
        .db
        .blobs()
        .mark_ready(&sc, szc as i64, None)
        .await
        .unwrap();

    let c_app = hf_router().with_state(hub_c.clone());
    let c_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let c_addr = c_listener.local_addr().unwrap();
    let c_srv = tokio::spawn(async move { axum::serve(c_listener, c_app).await.unwrap() });

    hub_a
        .db
        .upstreams()
        .upsert(
            "dc-west-peer",
            UpstreamKind::NeoHub,
            &format!("http://{c_addr}"),
            Some("nh_admin_c"),
            100,
            true,
            8,
        )
        .await
        .unwrap();

    let push_job = hub_a
        .db
        .sync_jobs()
        .create(
            JobType::ReplicatePush,
            None,
            Some("main"),
            &SyncJobPayload {
                namespace: Some("deepseek-ai".into()),
                repo: Some("demo-r1".into()),
                repo_type: Some(RepoKind::Model),
                target_upstream: Some("dc-west-peer".into()),
                ..Default::default()
            },
            80,
        )
        .await
        .unwrap();
    let pushed_bytes = run_replicate_push(&hub_a, &push_job).await.unwrap();
    // Should push only unique_blob (70 KiB) + tiny config.json — NOT shared_blob (80 KiB)!
    assert!(
        pushed_bytes < (shared_blob.len() + unique_blob.len()) as u64,
        "expected dedup to skip shared_blob on push, pushed_bytes={pushed_bytes}"
    );
    assert!(hub_c
        .db
        .repos()
        .get_by_ns_name("deepseek-ai", RepoKind::Model, "demo-r1")
        .await
        .unwrap()
        .is_some());

    // 1) replicate_pull with target_project override: lands under local 'mirror-proj'.
    let pull_renamed = hub_b
        .db
        .sync_jobs()
        .create(
            JobType::ReplicatePull,
            None,
            Some("main"),
            &SyncJobPayload {
                namespace: Some("deepseek-ai".into()),
                repo: Some("demo-r1".into()),
                repo_type: Some(RepoKind::Model),
                source_upstream: Some("dc-global-peer-hub".into()),
                target_project: Some("mirror-proj".into()),
                is_overwrite: Some(false),
                bandwidth_kbps: Some(4096),
                ..Default::default()
            },
            80,
        )
        .await
        .unwrap();
    run_replicate_pull(&hub_b, &pull_renamed).await.unwrap();
    let mirrored = hub_b
        .db
        .repos()
        .get_by_ns_name("mirror-proj", RepoKind::Model, "demo-r1")
        .await
        .unwrap()
        .expect("pulled repo should land in target_project mirror-proj");
    let mrev = hub_b
        .db
        .repos()
        .get_revision(mirrored.id, "main")
        .await
        .unwrap()
        .unwrap();
    assert!(mrev.is_complete);

    // 2) is_overwrite = Some(false) skips an already-complete local revision.
    let skip_pull = hub_b
        .db
        .sync_jobs()
        .create(
            JobType::ReplicatePull,
            None,
            Some("main"),
            &SyncJobPayload {
                namespace: Some("deepseek-ai".into()),
                repo: Some("demo-r1".into()),
                repo_type: Some(RepoKind::Model),
                source_upstream: Some("dc-global-peer-hub".into()),
                target_project: Some("mirror-proj".into()),
                is_overwrite: Some(false),
                ..Default::default()
            },
            80,
        )
        .await
        .unwrap();
    assert_eq!(run_replicate_pull(&hub_b, &skip_pull).await.unwrap(), 0);

    // 3) Push with target_project remote organization override + encrypted target token.
    let enc_c_token = hub_a.encrypt_upstream_token("nh_admin_c").unwrap();
    assert!(enc_c_token.starts_with("enc:v1:"));
    hub_a
        .db
        .upstreams()
        .upsert(
            "dc-west-peer",
            UpstreamKind::NeoHub,
            &format!("http://{c_addr}"),
            Some(&enc_c_token),
            100,
            true,
            8,
        )
        .await
        .unwrap();

    let push_renamed = hub_a
        .db
        .sync_jobs()
        .create(
            JobType::ReplicatePush,
            None,
            Some("main"),
            &SyncJobPayload {
                namespace: Some("deepseek-ai".into()),
                repo: Some("demo-r1".into()),
                repo_type: Some(RepoKind::Model),
                target_upstream: Some("dc-west-peer".into()),
                target_project: Some("remote-org".into()),
                is_overwrite: Some(false),
                ..Default::default()
            },
            80,
        )
        .await
        .unwrap();
    let _ = run_replicate_push(&hub_a, &push_renamed).await.unwrap();
    assert!(
        hub_c
            .db
            .repos()
            .get_by_ns_name("remote-org", RepoKind::Model, "demo-r1")
            .await
            .unwrap()
            .is_some(),
        "push with target_project must create remote org remote-org/demo-r1"
    );

    // 4) Second push with is_overwrite=false skips existing remote branch -> 0 bytes.
    let skip_push = hub_a
        .db
        .sync_jobs()
        .create(
            JobType::ReplicatePush,
            None,
            Some("main"),
            &SyncJobPayload {
                namespace: Some("deepseek-ai".into()),
                repo: Some("demo-r1".into()),
                repo_type: Some(RepoKind::Model),
                target_upstream: Some("dc-west-peer".into()),
                target_project: Some("remote-org".into()),
                is_overwrite: Some(false),
                ..Default::default()
            },
            80,
        )
        .await
        .unwrap();
    assert_eq!(run_replicate_push(&hub_a, &skip_push).await.unwrap(), 0);

    a_srv.abort();
    c_srv.abort();
}

#[tokio::test]
async fn m4_offline_bundle_export_import_and_tamper_rejection() {
    #[allow(deprecated)]
    let _ = rustls::crypto::ring::default_provider().install_default();

    let dir_a = tempfile::tempdir().unwrap();
    let dir_b = tempfile::tempdir().unwrap();
    let bundle_dir = tempfile::tempdir().unwrap();
    let bundle_path = bundle_dir.path().join("demo.nhbundle");

    let hub_a = init_hub(dir_a.path(), "dc-east", None).await;
    let hub_b = init_hub(dir_b.path(), "airgap-site", None).await; // ZERO upstreams!

    let weights = vec![0x77u8; 32 * 1024];
    seed_repo(
        &hub_a,
        "org",
        "offline-model",
        &[
            ("README.md", b"# Offline Model".to_vec(), false),
            ("weights.bin", weights.clone(), true),
        ],
    )
    .await;

    let exported = export_bundle(
        &hub_a.db,
        &hub_a.cas,
        RepoKind::Model,
        "org",
        "offline-model",
        "main",
        &bundle_path,
    )
    .await
    .unwrap();
    assert_eq!(exported.files.len(), 2);

    let imported = import_bundle(&hub_b.db, &hub_b.cas, &bundle_path, true)
        .await
        .unwrap();
    assert_eq!(imported.commit_oid, exported.commit_oid);

    // Offline Hub-B serves weights.bin via HF resolve with exact bytes
    let b_app = hf_router().with_state(hub_b.clone());
    let b_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let b_addr = b_listener.local_addr().unwrap();
    let b_srv = tokio::spawn(async move { axum::serve(b_listener, b_app).await.unwrap() });

    let got = reqwest::get(format!(
        "http://{b_addr}/org/offline-model/resolve/main/weights.bin"
    ))
    .await
    .unwrap();
    assert_eq!(got.status(), StatusCode::OK);
    assert_eq!(got.bytes().await.unwrap().as_ref(), weights.as_slice());

    // Tampered bundle must fail import
    let mut raw = std::fs::read(&bundle_path).unwrap();
    let mid = raw.len() / 2;
    raw[mid] ^= 0xFF;
    let bad_path = bundle_dir.path().join("tampered.nhbundle");
    std::fs::write(&bad_path, raw).unwrap();
    assert!(import_bundle(&hub_b.db, &hub_b.cas, &bad_path, false)
        .await
        .is_err());

    b_srv.abort();
}
