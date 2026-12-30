use axum::extract::State;
use axum::http::{header, HeaderMap, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use axum::{Json, Router};
use neohub_db::{AccessTracker, Database};
use neohub_hf_api::{router, HfAppState};
use neohub_storage::CasStore;
use neohub_types::{NeoHubConfig, UpstreamConfig, UpstreamKind};
use serde_json::json;
use sha2::{Digest, Sha256};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;
use tokio::net::TcpListener;

#[derive(Clone)]
struct MockXetState {
    payload: Vec<u8>,
    saw_auth_header: Arc<AtomicBool>,
    hits: Arc<AtomicUsize>,
    corrupt: Arc<AtomicBool>,
}

async fn xet_handler(State(st): State<MockXetState>, headers: HeaderMap) -> Response {
    st.hits.fetch_add(1, Ordering::SeqCst);
    if headers.contains_key(header::AUTHORIZATION) {
        st.saw_auth_header.store(true, Ordering::SeqCst);
    }
    let body = if st.corrupt.load(Ordering::SeqCst) {
        let mut b = st.payload.clone();
        b[0] ^= 0xff;
        b
    } else {
        st.payload.clone()
    };
    (
        StatusCode::OK,
        [(header::CONTENT_TYPE, "application/octet-stream")],
        body,
    )
        .into_response()
}

#[derive(Clone)]
struct MockHfState {
    xet_url: String,
    commit_oid: String,
    sha256: String,
    size: usize,
    meta_hits: Arc<AtomicUsize>,
    resolve_hits: Arc<AtomicUsize>,
    fail_meta: Arc<AtomicBool>,
}

async fn hf_info(State(st): State<MockHfState>) -> Response {
    st.meta_hits.fetch_add(1, Ordering::SeqCst);
    if st.fail_meta.load(Ordering::SeqCst) {
        return (StatusCode::SERVICE_UNAVAILABLE, "down").into_response();
    }
    Json(json!({
        "id": "demo/xet-model",
        "modelId": "demo/xet-model",
        "sha": st.commit_oid,
        "private": false,
        "disabled": false,
        "gated": false,
        "downloads": 1,
        "likes": 0,
        "tags": [],
        "siblings": [{"rfilename": "weights.bin"}]
    }))
    .into_response()
}

async fn hf_tree(State(st): State<MockHfState>) -> Response {
    if st.fail_meta.load(Ordering::SeqCst) {
        return (StatusCode::SERVICE_UNAVAILABLE, "down").into_response();
    }
    Json(json!([
        {
            "type": "file",
            "oid": st.sha256,
            "path": "weights.bin",
            "size": st.size,
            "lfs": {"oid": st.sha256, "size": st.size, "pointerSize": 130}
        }
    ]))
    .into_response()
}

async fn hf_resolve(State(st): State<MockHfState>) -> Response {
    st.resolve_hits.fetch_add(1, Ordering::SeqCst);
    let mut resp = StatusCode::FOUND.into_response();
    let h = resp.headers_mut();
    h.insert(
        header::LOCATION,
        HeaderValue::from_str(&st.xet_url).unwrap(),
    );
    h.insert(
        "x-repo-commit",
        HeaderValue::from_str(&st.commit_oid).unwrap(),
    );
    h.insert(
        "x-linked-etag",
        HeaderValue::from_str(&format!("\"{}\"", st.sha256)).unwrap(),
    );
    h.insert(
        "x-linked-size",
        HeaderValue::from_str(&st.size.to_string()).unwrap(),
    );
    resp
}

#[tokio::test]
async fn proxy_xet_redirect_strips_auth_supports_range_and_stale_fallback() {
    #[allow(deprecated)]
    let _ = rustls::crypto::ring::default_provider().install_default();

    let payload: Vec<u8> = (0..4096).map(|i| (i % 251) as u8).collect();
    let sha256 = hex::encode(Sha256::digest(&payload));
    let commit_oid = "a".repeat(40);

    // 1. Start Mock Xet CDN server on separate origin port
    let xet_state = MockXetState {
        payload: payload.clone(),
        saw_auth_header: Arc::new(AtomicBool::new(false)),
        hits: Arc::new(AtomicUsize::new(0)),
        corrupt: Arc::new(AtomicBool::new(false)),
    };
    let xet_saw_auth = xet_state.saw_auth_header.clone();
    let xet_hits = xet_state.hits.clone();
    let xet_corrupt = xet_state.corrupt.clone();
    let xet_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let xet_addr = xet_listener.local_addr().unwrap();
    let xet_url = format!("http://{xet_addr}/cas/blob");
    tokio::spawn(async move {
        let app = Router::new()
            .route("/cas/blob", get(xet_handler))
            .with_state(xet_state);
        axum::serve(xet_listener, app).await.unwrap();
    });

    // 2. Start Mock HF Hub server returning 302 -> Mock Xet
    let hf_state = MockHfState {
        xet_url,
        commit_oid: commit_oid.clone(),
        sha256: sha256.clone(),
        size: payload.len(),
        meta_hits: Arc::new(AtomicUsize::new(0)),
        resolve_hits: Arc::new(AtomicUsize::new(0)),
        fail_meta: Arc::new(AtomicBool::new(false)),
    };
    let hf_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let hf_addr = hf_listener.local_addr().unwrap();
    let hf_origin = format!("http://{hf_addr}");
    let hf_resolve_hits = hf_state.resolve_hits.clone();
    let hf_fail_meta = hf_state.fail_meta.clone();
    tokio::spawn(async move {
        let app = Router::new()
            .route("/api/models/{ns}/{repo}", get(hf_info))
            .route("/api/models/{ns}/{repo}/tree/{rev}", get(hf_tree))
            .route("/{ns}/{repo}/resolve/{rev}/{*path}", get(hf_resolve))
            .with_state(hf_state);
        axum::serve(hf_listener, app).await.unwrap();
    });

    // 3. Start NeoHub instance
    let tmp = tempfile::tempdir().unwrap();
    let mut cfg = NeoHubConfig::default();
    cfg.database.url = format!("sqlite://{}?mode=rwc", tmp.path().join("meta.db").display());
    cfg.storage.fs_root = tmp.path().join("cas").display().to_string();
    cfg.server.metadata_ttl_secs = 0; // force re-fetch so we can test Stale-if-Error
    cfg.upstreams = vec![UpstreamConfig {
        name: "mock-hf".into(),
        kind: UpstreamKind::HuggingFace,
        endpoint: hf_origin,
        priority: 100,
        enabled: true,
        auth_token: Some("hf_secret_upstream_token".into()),
        concurrency_limit: 8,
    }];

    let db = Database::connect_and_migrate(&cfg.database.url, 1, 8)
        .await
        .unwrap();
    let cas = CasStore::from_config(&cfg.storage).unwrap();
    let tracker = AccessTracker::spawn(db.clone(), Duration::from_secs(60));
    let state = HfAppState::new(Arc::new(cfg), db, cas, tracker);
    state.seed_default_upstreams().await.unwrap();

    let nh_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let nh_addr = nh_listener.local_addr().unwrap();
    let nh_base = format!("http://{nh_addr}");
    tokio::spawn(async move {
        let app = router().with_state(state);
        axum::serve(nh_listener, app).await.unwrap();
    });

    let client = reqwest::Client::new();

    // Test A: Corrupt payload must be rejected with 400 (SHA-256 mismatch)
    xet_corrupt.store(true, Ordering::SeqCst);
    let bad = client
        .get(format!("{nh_base}/demo/xet-model/resolve/main/weights.bin"))
        .send()
        .await
        .unwrap();
    assert_eq!(bad.status(), StatusCode::BAD_REQUEST);
    xet_corrupt.store(false, Ordering::SeqCst);

    // Test B: First clean download caches via Xet 302 and MUST strip Authorization header
    let resp1 = client
        .get(format!("{nh_base}/demo/xet-model/resolve/main/weights.bin"))
        .send()
        .await
        .unwrap();
    assert_eq!(resp1.status(), StatusCode::OK);
    assert_eq!(resp1.headers().get("x-neohub-cache").unwrap(), "MISS");
    assert_eq!(resp1.headers().get("x-repo-commit").unwrap(), &commit_oid);
    assert_eq!(
        resp1.headers().get("etag").unwrap().to_str().unwrap(),
        format!("\"{sha256}\"")
    );
    assert_eq!(
        resp1
            .headers()
            .get("x-linked-etag")
            .unwrap()
            .to_str()
            .unwrap(),
        format!("\"{sha256}\"")
    );
    let body1 = resp1.bytes().await.unwrap();
    assert_eq!(&body1[..], &payload[..]);
    assert!(
        !xet_saw_auth.load(Ordering::SeqCst),
        "Authorization leaked to cross-origin Xet!"
    );

    // Test C: Second download is HIT with zero extra upstream requests
    let prev_resolve = hf_resolve_hits.load(Ordering::SeqCst);
    let prev_xet = xet_hits.load(Ordering::SeqCst);
    let resp2 = client
        .get(format!("{nh_base}/demo/xet-model/resolve/main/weights.bin"))
        .send()
        .await
        .unwrap();
    assert_eq!(resp2.status(), StatusCode::OK);
    assert_eq!(resp2.headers().get("x-neohub-cache").unwrap(), "HIT");
    assert_eq!(&resp2.bytes().await.unwrap()[..], &payload[..]);
    assert_eq!(hf_resolve_hits.load(Ordering::SeqCst), prev_resolve);
    assert_eq!(xet_hits.load(Ordering::SeqCst), prev_xet);

    // Test D: RFC 9110 Range 206 (explicit, open-ended, suffix) and 416
    let r_slice = client
        .get(format!("{nh_base}/demo/xet-model/resolve/main/weights.bin"))
        .header(header::RANGE, "bytes=0-15")
        .send()
        .await
        .unwrap();
    assert_eq!(r_slice.status(), StatusCode::PARTIAL_CONTENT);
    assert_eq!(
        r_slice.headers().get(header::CONTENT_RANGE).unwrap(),
        "bytes 0-15/4096"
    );
    assert_eq!(&r_slice.bytes().await.unwrap()[..], &payload[0..16]);

    let r_open = client
        .get(format!("{nh_base}/demo/xet-model/resolve/main/weights.bin"))
        .header(header::RANGE, "bytes=4080-")
        .send()
        .await
        .unwrap();
    assert_eq!(r_open.status(), StatusCode::PARTIAL_CONTENT);
    assert_eq!(&r_open.bytes().await.unwrap()[..], &payload[4080..]);

    let r_suffix = client
        .get(format!("{nh_base}/demo/xet-model/resolve/main/weights.bin"))
        .header(header::RANGE, "bytes=-16")
        .send()
        .await
        .unwrap();
    assert_eq!(r_suffix.status(), StatusCode::PARTIAL_CONTENT);
    assert_eq!(&r_suffix.bytes().await.unwrap()[..], &payload[4080..]);

    let r_oob = client
        .get(format!("{nh_base}/demo/xet-model/resolve/main/weights.bin"))
        .header(header::RANGE, "bytes=5000-6000")
        .send()
        .await
        .unwrap();
    assert_eq!(r_oob.status(), StatusCode::RANGE_NOT_SATISFIABLE);

    // Test E: Metadata snapshot + Stale-if-Error fallback when upstream returns 503
    let meta1 = client
        .get(format!("{nh_base}/api/models/demo/xet-model"))
        .send()
        .await
        .unwrap();
    assert_eq!(meta1.status(), StatusCode::OK);
    hf_fail_meta.store(true, Ordering::SeqCst);
    let meta2 = client
        .get(format!("{nh_base}/api/models/demo/xet-model"))
        .send()
        .await
        .unwrap();
    assert_eq!(meta2.status(), StatusCode::OK);
    let meta_json: serde_json::Value = meta2.json().await.unwrap();
    assert_eq!(meta_json["sha"], commit_oid);
}
