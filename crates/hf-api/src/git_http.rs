use axum::body::{Body, Bytes};
use axum::extract::{Path, Query, State};
use axum::http::{header, HeaderMap, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use futures::Stream;
use std::collections::BTreeMap;
use std::pin::Pin;
use std::process::Stdio;
use std::task::{Context, Poll};
use tokio::io::AsyncWriteExt;
use tokio::process::{Child, Command};
use tokio_util::io::ReaderStream;
use tracing::warn;

use neohub_types::{NeoHubError, Repository};

use crate::auth::{can_read_repo, extract_auth};
use crate::git_store::{find_repo, git_binary, materialize_git_repo, GitRepoSnapshot};
use crate::state::HfAppState;

const GIT_SERVICE: &str = "git-upload-pack";
const BASIC_REALM: &str = r#"Basic realm="NeoHub""#;

/// Encode `# service=git-upload-pack\n` as a git pkt-line followed by flush-pkt.
pub(crate) fn service_announcement_bytes() -> Vec<u8> {
    let line = format!("# service={GIT_SERVICE}\n");
    let header = format!("{:04x}", 4 + line.len());
    format!("{header}{line}0000").into_bytes()
}

fn error_response_with_auth(status: StatusCode, msg: &str, with_basic_challenge: bool) -> Response {
    let mut resp = (status, format!("{msg}\n")).into_response();
    resp.headers_mut().insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("text/plain; charset=utf-8"),
    );
    if with_basic_challenge {
        resp.headers_mut().insert(
            header::WWW_AUTHENTICATE,
            HeaderValue::from_static(BASIC_REALM),
        );
    }
    resp
}

fn neo_error_response(err: NeoHubError) -> Response {
    let status =
        StatusCode::from_u16(err.status_code()).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
    let challenge = err.status_code() == 401;
    error_response_with_auth(status, &err.to_string(), challenge)
}

async fn authorize_repo_read(
    state: &HfAppState,
    headers: &HeaderMap,
    ns: &str,
    repo_name: &str,
) -> Result<Repository, Response> {
    let auth_ctx = extract_auth(state, headers)
        .await
        .map_err(neo_error_response)?;
    let repo = find_repo(state, ns, repo_name)
        .await
        .map_err(neo_error_response)?;
    if !can_read_repo(state, &auth_ctx, &repo).await {
        return Err(error_response_with_auth(
            StatusCode::UNAUTHORIZED,
            "authentication required or insufficient repository read permission",
            true,
        ));
    }
    Ok(repo)
}

/// `GET /{ns}/{repo}/info/refs?service=git-upload-pack`
pub async fn handle_info_refs(
    State(state): State<HfAppState>,
    headers: HeaderMap,
    Path((ns, repo)): Path<(String, String)>,
    Query(params): Query<BTreeMap<String, String>>,
) -> Response {
    match params.get("service").map(String::as_str) {
        Some(GIT_SERVICE) => {}
        _ => {
            return error_response_with_auth(
                StatusCode::FORBIDDEN,
                "only git-upload-pack supported (read-only git transport)",
                false,
            );
        }
    }

    if let Err(resp) = authorize_repo_read(&state, &headers, &ns, &repo).await {
        return resp;
    }

    let snapshot = match materialize_git_repo(&state, &ns, &repo, "").await {
        Ok(s) => s,
        Err(e) => return neo_error_response(e),
    };

    match run_advertise_refs(&snapshot).await {
        Ok(advertise) => {
            let mut body = service_announcement_bytes();
            body.extend_from_slice(&advertise);
            let mut resp = (StatusCode::OK, body).into_response();
            let h = resp.headers_mut();
            h.insert(
                header::CONTENT_TYPE,
                HeaderValue::from_static("application/x-git-upload-pack-advertisement"),
            );
            h.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-cache"));
            resp
        }
        Err(e) => neo_error_response(e),
    }
}

async fn run_advertise_refs(snapshot: &GitRepoSnapshot) -> neohub_types::Result<Vec<u8>> {
    let out = Command::new(git_binary())
        .args(["upload-pack", "--stateless-rpc", "--advertise-refs"])
        .arg(&snapshot.dir)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .output()
        .await
        .map_err(|e| NeoHubError::Internal(format!("spawn git upload-pack failed: {e}")))?;
    if !out.status.success() {
        return Err(NeoHubError::Internal(format!(
            "git upload-pack --advertise-refs failed: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        )));
    }
    Ok(out.stdout)
}

/// Stream wrapper keeping `Child` alive until stdout EOF (and reaping it), while
/// `kill_on_drop(true)` cleans up the process if the HTTP client disconnects early.
struct UploadPackStream {
    inner: ReaderStream<tokio::process::ChildStdout>,
    child: Child,
    reaped: bool,
}

impl Stream for UploadPackStream {
    type Item = std::result::Result<Bytes, std::io::Error>;

    fn poll_next(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        let next = Pin::new(&mut self.inner).poll_next(cx);
        if let Poll::Ready(None) = &next {
            if !self.reaped {
                let _ = self.child.try_wait();
                self.reaped = true;
            }
        }
        next
    }
}

/// `POST /{ns}/{repo}/git-upload-pack`
pub async fn handle_upload_pack(
    State(state): State<HfAppState>,
    headers: HeaderMap,
    Path((ns, repo)): Path<(String, String)>,
    body: Bytes,
) -> Response {
    if let Err(resp) = authorize_repo_read(&state, &headers, &ns, &repo).await {
        return resp;
    }

    let snapshot = match materialize_git_repo(&state, &ns, &repo, "").await {
        Ok(s) => s,
        Err(e) => return neo_error_response(e),
    };

    let mut child = match Command::new(git_binary())
        .arg("upload-pack")
        .arg("--stateless-rpc")
        .arg(&snapshot.dir)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
    {
        Ok(c) => c,
        Err(e) => {
            return neo_error_response(NeoHubError::Internal(format!(
                "spawn git upload-pack failed: {e}"
            )))
        }
    };

    let mut stdin = match child.stdin.take() {
        Some(s) => s,
        None => {
            return neo_error_response(NeoHubError::Internal(
                "git upload-pack stdin unavailable".into(),
            ))
        }
    };
    let Some(stdout) = child.stdout.take() else {
        return neo_error_response(NeoHubError::Internal(
            "git upload-pack stdout unavailable".into(),
        ));
    };

    // Feed the full request body into git stdin concurrently with streaming stdout.
    // Closing stdin signals EOF so upload-pack finishes its stateless-rpc response.
    tokio::spawn(async move {
        if let Err(e) = stdin.write_all(&body).await {
            warn!(error = %e, "git upload-pack stdin write failed");
        }
        let _ = stdin.shutdown().await;
        drop(stdin);
    });

    let stream = UploadPackStream {
        inner: ReaderStream::new(stdout),
        child,
        reaped: false,
    };
    let mut resp = Response::new(Body::from_stream(stream));
    resp.headers_mut().insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/x-git-upload-pack-result"),
    );
    resp.headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-cache"));
    resp
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::git_store::{build_lfs_pointer, materialize_git_repo};
    use axum::http::StatusCode;
    use neohub_db::repos::repositories::NewTreeEntry;
    use neohub_db::{AccessTracker, Database};
    use neohub_storage::{write_bytes, CasStore};
    use neohub_types::{ProjectKind, ProjectVisibility, RepoKind, SyncMode};
    use std::sync::Arc;
    use std::time::Duration;
    use tokio::net::TcpListener;

    #[test]
    fn pkt_line_service_announcement_well_formed() {
        let bytes = service_announcement_bytes();
        let s = std::str::from_utf8(&bytes).unwrap();
        assert_eq!(s, "001e# service=git-upload-pack\n0000");
        // First 4 hex digits must equal header length + payload length.
        let hex_len = &s[..4];
        let declared = usize::from_str_radix(hex_len, 16).unwrap();
        assert_eq!(declared, 4 + "# service=git-upload-pack\n".len());
        assert!(s.ends_with("0000"));
    }

    async fn write_cas_blob(cas: &CasStore, db: &Database, data: &[u8]) -> (String, i64) {
        let (sha, size) = write_bytes(cas, data).await.unwrap();
        db.blobs()
            .mark_ready(&sha, size as i64, None)
            .await
            .unwrap();
        (sha, size as i64)
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn smart_http_clone_and_auth_end_to_end() {
        // Skip cleanly on hosts without git installed.
        match std::process::Command::new(git_binary())
            .arg("--version")
            .output()
        {
            Ok(o) if o.status.success() => {}
            _ => {
                eprintln!("SKIP smart_http_clone_end_to_end: git binary not available");
                return;
            }
        }

        let dir = tempfile::tempdir().unwrap();
        let db_path = dir.path().join("git-test.db");
        let cas_dir = dir.path().join("cas");

        let mut cfg = neohub_types::NeoHubConfig::default();
        cfg.database.url = format!("sqlite://{}?mode=rwc", db_path.display());
        cfg.storage.backend = "fs".into();
        cfg.storage.fs_root = cas_dir.display().to_string();
        cfg.auth.admin_token = Some("nh_admin_git_test_secret".into());
        cfg.upstreams = vec![];

        let db = Database::connect_and_migrate(&cfg.database.url, 4, 4)
            .await
            .unwrap();
        let cas = CasStore::from_config(&cfg.storage).unwrap();
        let tracker = AccessTracker::spawn(db.clone(), Duration::from_millis(50));
        let state = HfAppState::new(Arc::new(cfg), db.clone(), cas.clone(), tracker);

        // Public repo with small config + nested file + 2 MiB LFS weights.
        let project = db
            .projects()
            .create_or_get(
                "acme",
                "Acme",
                ProjectVisibility::Public,
                ProjectKind::Hosted,
                None,
            )
            .await
            .unwrap();
        let repo = db
            .repos()
            .create_or_get(
                project.id,
                "demo-model",
                RepoKind::Model,
                SyncMode::Hosted,
                None,
                None,
                false,
            )
            .await
            .unwrap();

        let config_bytes = b"{\"model_type\":\"test\"}\n".to_vec();
        let notes_bytes = b"hello nested directory\n".to_vec();
        let mut weights = vec![0u8; 2 * 1024 * 1024];
        for (i, b) in weights.iter_mut().enumerate() {
            *b = (i % 251) as u8;
        }
        let (config_sha, config_size) = write_cas_blob(&cas, &db, &config_bytes).await;
        let (notes_sha, notes_size) = write_cas_blob(&cas, &db, &notes_bytes).await;
        let (weights_sha, weights_size) = write_cas_blob(&cas, &db, &weights).await;

        let upstream_oid = "1111111111111111111111111111111111111111";
        let rev = db
            .repos()
            .upsert_revision(
                repo.id,
                "main",
                upstream_oid,
                None,
                Some("Test snapshot commit"),
                Some("Tester"),
                true,
            )
            .await
            .unwrap();
        for (path, sha, size, lfs) in [
            ("config.json", config_sha.as_str(), config_size, false),
            ("nested/notes.txt", notes_sha.as_str(), notes_size, false),
            (
                "model.safetensors",
                weights_sha.as_str(),
                weights_size,
                true,
            ),
        ] {
            db.repos()
                .upsert_tree_entry(
                    rev.id,
                    &NewTreeEntry {
                        file_path: path.to_string(),
                        size_bytes: size,
                        blob_sha256: sha.to_string(),
                        is_lfs: lfs,
                        upstream_etag: None,
                    },
                )
                .await
                .unwrap();
        }

        // Incomplete revision must be rejected by materialize_git_repo.
        let inc_rev = db
            .repos()
            .upsert_revision(
                repo.id,
                "inc",
                "2222222222222222222222222222222222222222",
                None,
                None,
                None,
                false,
            )
            .await
            .unwrap();
        let inc_err = materialize_git_repo(&state, "acme", "demo-model", "inc").await;
        assert!(matches!(inc_err, Err(NeoHubError::BadRequest(_))));
        drop(inc_rev);

        // Unsafe path entry fails closed with BadRequest.
        let bad_rev = db
            .repos()
            .upsert_revision(
                repo.id,
                "badpath",
                "3333333333333333333333333333333333333333",
                None,
                None,
                None,
                true,
            )
            .await
            .unwrap();
        db.repos()
            .upsert_tree_entry(
                bad_rev.id,
                &NewTreeEntry {
                    file_path: "../escape.txt".into(),
                    size_bytes: config_size,
                    blob_sha256: config_sha.clone(),
                    is_lfs: false,
                    upstream_etag: None,
                },
            )
            .await
            .unwrap();
        let bad_err = materialize_git_repo(&state, "acme", "demo-model", "badpath").await;
        assert!(matches!(bad_err, Err(NeoHubError::BadRequest(_))));

        // Private repo to verify 401 challenge + Basic token auth via URL credentials.
        let priv_repo = db
            .repos()
            .create_or_get(
                project.id,
                "secret-model",
                RepoKind::Model,
                SyncMode::Hosted,
                None,
                None,
                true,
            )
            .await
            .unwrap();
        let priv_rev = db
            .repos()
            .upsert_revision(
                priv_repo.id,
                "main",
                "5555555555555555555555555555555555555555",
                None,
                None,
                None,
                true,
            )
            .await
            .unwrap();
        db.repos()
            .upsert_tree_entry(
                priv_rev.id,
                &NewTreeEntry {
                    file_path: "config.json".into(),
                    size_bytes: config_size,
                    blob_sha256: config_sha.clone(),
                    is_lfs: false,
                    upstream_etag: None,
                },
            )
            .await
            .unwrap();

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let app = crate::router::router().with_state(state.clone());
        let server = tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });

        let base = format!("http://127.0.0.1:{}", addr.port());
        let client = reqwest::Client::new();

        // Anonymous public info/refs OK, push service rejected, private repo 401 + challenge.
        let r = client
            .get(format!(
                "{base}/acme/demo-model/info/refs?service=git-upload-pack"
            ))
            .send()
            .await
            .unwrap();
        assert_eq!(r.status(), StatusCode::OK);
        assert_eq!(
            r.headers()
                .get(header::CONTENT_TYPE)
                .unwrap()
                .to_str()
                .unwrap(),
            "application/x-git-upload-pack-advertisement"
        );

        let r = client
            .get(format!(
                "{base}/acme/demo-model/info/refs?service=git-receive-pack"
            ))
            .send()
            .await
            .unwrap();
        assert_eq!(r.status(), StatusCode::FORBIDDEN);

        let r = client
            .get(format!(
                "{base}/acme/secret-model/info/refs?service=git-upload-pack"
            ))
            .send()
            .await
            .unwrap();
        assert_eq!(r.status(), StatusCode::UNAUTHORIZED);
        assert!(r.headers().contains_key(header::WWW_AUTHENTICATE));

        // Run real git binary off the async executor.
        let clone_url = format!("{base}/acme/demo-model");
        let dest = dir.path().join("clone-dest");
        let priv_base = format!(
            "http://admin:nh_admin_git_test_secret@127.0.0.1:{}",
            addr.port()
        );
        let priv_dest = dir.path().join("clone-priv");
        let clone_url_c = clone_url.clone();
        let dest_c = dest.clone();
        let priv_dest_c = priv_dest.clone();

        let anon_priv_url = format!("http://127.0.0.1:{}/acme/secret-model", addr.port());
        let priv_clone_url = format!("{priv_base}/acme/secret-model");
        let (anon_priv_out, pub_clone, priv_clone, pull_out) =
            tokio::task::spawn_blocking(move || {
                let git_bin = git_binary();

                // Anonymous clone of private repo must fail (GIT_TERMINAL_PROMPT=0 prevents prompt hang).
                let anon_priv = std::process::Command::new(&git_bin)
                    .args([
                        "-c",
                        "credential.helper=",
                        "-c",
                        "core.autocrlf=false",
                        "clone",
                    ])
                    .arg(&anon_priv_url)
                    .arg(dest_c.with_file_name("clone-anon-priv"))
                    .env("GIT_TERMINAL_PROMPT", "0")
                    .env("GIT_LFS_SKIP_SMUDGE", "1")
                    .output();

                let pub_out = std::process::Command::new(&git_bin)
                    .args([
                        "-c",
                        "credential.helper=",
                        "-c",
                        "core.autocrlf=false",
                        "clone",
                    ])
                    .arg(&clone_url_c)
                    .arg(&dest_c)
                    .env("GIT_TERMINAL_PROMPT", "0")
                    .env("GIT_LFS_SKIP_SMUDGE", "1")
                    .output();

                let priv_out = std::process::Command::new(&git_bin)
                    .args([
                        "-c",
                        "credential.helper=",
                        "-c",
                        "core.autocrlf=false",
                        "clone",
                    ])
                    .arg(&priv_clone_url)
                    .arg(&priv_dest_c)
                    .env("GIT_TERMINAL_PROMPT", "0")
                    .env("GIT_LFS_SKIP_SMUDGE", "1")
                    .output();

                let pull = std::process::Command::new(&git_bin)
                    .args([
                        "-c",
                        "credential.helper=",
                        "-c",
                        "core.autocrlf=false",
                        "pull",
                    ])
                    .current_dir(&dest_c)
                    .env("GIT_TERMINAL_PROMPT", "0")
                    .env("GIT_LFS_SKIP_SMUDGE", "1")
                    .output();

                (anon_priv, pub_out, priv_out, pull)
            })
            .await
            .unwrap();

        let anon_priv_out = anon_priv_out.expect("run anonymous private clone");
        assert!(
            !anon_priv_out.status.success(),
            "anonymous clone of private repo must fail"
        );

        let pub_out = pub_clone.expect("run git clone");
        assert!(
            pub_out.status.success(),
            "git clone failed: {}",
            String::from_utf8_lossy(&pub_out.stderr)
        );

        // Small non-LFS files byte-identical, nested file present.
        assert_eq!(
            std::fs::read(dest.join("config.json")).unwrap(),
            config_bytes
        );
        assert_eq!(
            std::fs::read(dest.join("nested/notes.txt")).unwrap(),
            notes_bytes
        );
        // LFS file checked out as exact LFS pointer text.
        let ptr = std::fs::read_to_string(dest.join("model.safetensors")).unwrap();
        assert_eq!(ptr, build_lfs_pointer(&weights_sha, weights_size as u64));
        assert!(ptr.contains(&format!("oid sha256:{weights_sha}")));

        let pull_out = pull_out.expect("run git pull");
        assert!(
            pull_out.status.success(),
            "git pull failed: {}",
            String::from_utf8_lossy(&pull_out.stderr)
        );

        let priv_out = priv_clone.expect("run private git clone");
        assert!(
            priv_out.status.success(),
            "private git clone with Basic token failed: {}",
            String::from_utf8_lossy(&priv_out.stderr)
        );
        assert_eq!(
            std::fs::read_to_string(priv_dest.join("config.json")).unwrap(),
            String::from_utf8(config_bytes).unwrap()
        );

        // Materialized snapshot is cached on disk and reused.
        let snap1 = materialize_git_repo(&state, "acme", "demo-model", "main")
            .await
            .unwrap();
        let snap2 = materialize_git_repo(&state, "acme", "demo-model", "")
            .await
            .unwrap();
        assert_eq!(snap1.dir, snap2.dir);
        assert_eq!(snap1.git_oid, snap2.git_oid);
        assert!(snap1.dir.join(".git-complete").exists());

        server.abort();
    }
}
