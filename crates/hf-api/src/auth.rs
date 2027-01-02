use crate::state::{hf_error_response, sha256_hex, HfAppState};
use argon2::password_hash::rand_core::OsRng as ArgonOsRng;
use argon2::password_hash::{PasswordHash, PasswordHasher, PasswordVerifier, SaltString};
use argon2::Argon2;
use axum::extract::State;
use axum::http::{header, HeaderMap};
use axum::response::{IntoResponse, Response};
use axum::Json;
use base64::Engine;
use chrono::Utc;
use neohub_db::repos::audit::NewAuditEvent;
use neohub_types::{
    AccessTokenRecord, HfAccessTokenInfo, HfWhoamiAuth, HfWhoamiOrg, HfWhoamiResponse, NeoHubError,
    Project, ProjectKind, ProjectVisibility, Repository, Result, User,
};
use rand::RngCore;
use std::collections::BTreeSet;

#[derive(Debug, Clone, Default)]
pub struct AuthContext {
    pub user: Option<User>,
    pub token: Option<AccessTokenRecord>,
    pub is_bootstrap_admin: bool,
    pub token_prefix: Option<String>,
    pub client_ip: Option<String>,
}

impl AuthContext {
    pub fn is_authenticated(&self) -> bool {
        self.is_bootstrap_admin || self.token.is_some() || self.user.is_some()
    }

    pub fn is_sys_admin(&self) -> bool {
        self.is_bootstrap_admin
            || self.token.as_ref().is_some_and(|t| t.scopes.is_admin)
            || self.user.as_ref().is_some_and(|u| u.is_sys_admin)
    }

    pub fn actor_username(&self) -> Option<&str> {
        if let Some(u) = &self.user {
            return Some(u.username.as_str());
        }
        if self.is_bootstrap_admin {
            return Some("admin");
        }
        if let Some(t) = &self.token {
            return Some(t.name.as_str());
        }
        None
    }

    pub fn actor_user_id(&self) -> Option<uuid::Uuid> {
        self.user.as_ref().map(|u| u.id)
    }
}

/// Hash a plaintext password with Argon2id.
pub fn hash_password(password: &str) -> Result<String> {
    let salt = SaltString::generate(&mut ArgonOsRng);
    let argon = Argon2::default();
    argon
        .hash_password(password.as_bytes(), &salt)
        .map(|h| h.to_string())
        .map_err(|e| NeoHubError::Internal(format!("password hash failed: {e}")))
}

/// Verify a plaintext password against an Argon2id PHC hash string.
pub fn verify_password(password: &str, hash: &str) -> bool {
    let Ok(parsed) = PasswordHash::new(hash) else {
        return false;
    };
    Argon2::default()
        .verify_password(password.as_bytes(), &parsed)
        .is_ok()
}

/// Generate a NeoHub access token: returns `(plaintext, prefix_12, sha256_hex)`.
/// Example plaintext format: `nh_w_<32 hex chars>` or `nh_a_<32 hex chars>`.
pub fn generate_token(prefix_tag: &str) -> (String, String, String) {
    let mut raw = [0u8; 24];
    rand::rngs::OsRng.fill_bytes(&mut raw);
    let tag = if prefix_tag.is_empty() {
        "w"
    } else {
        prefix_tag
    };
    let plaintext = format!("nh_{tag}_{}", hex::encode(raw));
    let prefix = plaintext.chars().take(12).collect::<String>();
    let hash = sha256_hex(&plaintext);
    (plaintext, prefix, hash)
}

fn extract_client_ip(headers: &HeaderMap) -> Option<String> {
    headers
        .get("x-forwarded-for")
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.split(',').next())
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .or_else(|| {
            headers
                .get("x-real-ip")
                .and_then(|v| v.to_str().ok())
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
        })
}

fn extract_bearer_or_basic_token(headers: &HeaderMap) -> Option<String> {
    let raw = headers.get(header::AUTHORIZATION)?.to_str().ok()?.trim();
    if let Some(rest) = raw
        .strip_prefix("Bearer ")
        .or_else(|| raw.strip_prefix("bearer "))
    {
        let tok = rest.trim();
        return (!tok.is_empty()).then(|| tok.to_string());
    }
    if let Some(b64) = raw
        .strip_prefix("Basic ")
        .or_else(|| raw.strip_prefix("basic "))
    {
        let decoded = base64::engine::general_purpose::STANDARD
            .decode(b64.trim())
            .ok()?;
        let s = String::from_utf8(decoded).ok()?;
        if let Some((user, pass)) = s.split_once(':') {
            if !pass.is_empty() {
                return Some(pass.to_string());
            }
            if !user.is_empty() {
                return Some(user.to_string());
            }
        }
    }
    None
}

#[allow(clippy::too_many_arguments)]
async fn record_auth_denied(
    state: &HfAppState,
    auth_prefix: Option<String>,
    user_id: Option<uuid::Uuid>,
    client_ip: Option<String>,
    project_name: Option<&str>,
    repo_name: Option<&str>,
    status_code: i32,
    reason: &str,
) {
    let _ = state
        .db
        .audit()
        .record(NewAuditEvent {
            actor_user_id: user_id,
            actor_token_prefix: auth_prefix,
            client_ip,
            action: "auth.denied".to_string(),
            project_name: project_name.map(|s| s.to_string()),
            repo_name: repo_name.map(|s| s.to_string()),
            status_code,
            detail: serde_json::json!({ "reason": reason }),
            ..Default::default()
        })
        .await;
}

/// Extract and validate credentials from HTTP headers.
/// Returns anonymous `AuthContext` when no `Authorization` header is present.
/// Returns `401 Unauthorized` when an invalid or expired token is supplied.
pub async fn extract_auth(state: &HfAppState, headers: &HeaderMap) -> Result<AuthContext> {
    let client_ip = extract_client_ip(headers);
    let Some(token_str) = extract_bearer_or_basic_token(headers) else {
        // Browser session fallback: signed cookie verified against active DB user.
        if let Some(sess) = crate::session::verify_session_from_headers(state, headers) {
            if let Ok(Some(user)) = state.db.auth().get_user_by_username(&sess.username).await {
                if user.is_active {
                    return Ok(AuthContext {
                        user: Some(user),
                        token: None,
                        is_bootstrap_admin: false,
                        token_prefix: None,
                        client_ip,
                    });
                }
            } else if sess.is_admin {
                // Bootstrap admin token sessions may not have a DB user row.
                return Ok(AuthContext {
                    user: None,
                    token: None,
                    is_bootstrap_admin: true,
                    token_prefix: None,
                    client_ip,
                });
            }
        }
        return Ok(AuthContext {
            client_ip,
            ..Default::default()
        });
    };

    let token_prefix = Some(token_str.chars().take(12).collect::<String>());
    let hash = sha256_hex(&token_str);

    // 1. Check bootstrap admin token from config / env
    if let Some(admin_hash) = state.admin_token_sha256.read().await.as_deref() {
        if admin_hash == hash {
            return Ok(AuthContext {
                is_bootstrap_admin: true,
                token_prefix,
                client_ip,
                ..Default::default()
            });
        }
    }

    // 2. Check persisted SHA-256 hashed access tokens
    let Some(rec) = state.db.auth().get_token_by_sha256(&hash).await? else {
        record_auth_denied(
            state,
            token_prefix,
            None,
            client_ip,
            None,
            None,
            401,
            "unknown token",
        )
        .await;
        return Err(NeoHubError::Unauthorized("invalid access token".into()));
    };

    if rec.expires_at.is_some_and(|exp| exp < Utc::now()) {
        record_auth_denied(
            state,
            token_prefix,
            rec.user_id,
            client_ip,
            None,
            None,
            401,
            "token expired",
        )
        .await;
        return Err(NeoHubError::Unauthorized("access token expired".into()));
    }

    // Fire-and-forget last_used_at update so auth checks remain low-latency
    let db_touch = state.db.clone();
    let tid = rec.id;
    tokio::spawn(async move {
        let _ = db_touch.auth().touch_token(tid).await;
    });

    let user = if let Some(uid) = rec.user_id {
        state.db.auth().get_user_by_id(uid).await?
    } else {
        None
    };

    if let Some(u) = &user {
        if !u.is_active {
            record_auth_denied(
                state,
                token_prefix,
                Some(u.id),
                client_ip,
                None,
                None,
                403,
                "user disabled",
            )
            .await;
            return Err(NeoHubError::Forbidden("user account is disabled".into()));
        }
    }

    Ok(AuthContext {
        user,
        token: Some(rec),
        is_bootstrap_admin: false,
        token_prefix,
        client_ip,
    })
}

/// Authorize read access to a repository or namespace.
/// Records `auth.denied` in `audit_events` whenever access is rejected.
pub async fn authorize_read(
    state: &HfAppState,
    auth: &AuthContext,
    ns: &str,
    repo_opt: Option<&Repository>,
) -> Result<()> {
    if auth.is_sys_admin() {
        return Ok(());
    }

    let project = state.db.projects().get_by_name(ns).await?;
    let is_private = repo_opt.is_some_and(|r| r.is_private)
        || project
            .as_ref()
            .is_some_and(|p| p.visibility == ProjectVisibility::Private);
    let repo_name = repo_opt.map(|r| r.name.as_str());

    if !is_private {
        if !auth.is_authenticated() {
            if state.config.auth.allow_anonymous_public_read {
                return Ok(());
            }
            record_auth_denied(
                state,
                auth.token_prefix.clone(),
                auth.actor_user_id(),
                auth.client_ip.clone(),
                Some(ns),
                repo_name,
                401,
                "anonymous public read disabled",
            )
            .await;
            return Err(NeoHubError::Unauthorized("authentication required".into()));
        }

        if let Some(tok) = &auth.token {
            if tok.scopes.can_read_public() || tok.scopes.can_read_project(ns) {
                return Ok(());
            }
        } else if auth.user.is_some() {
            // Browser session (no personal token): active users may read public repos.
            return Ok(());
        }
        if let (Some(u), Some(p)) = (&auth.user, &project) {
            if let Some(role) = state.db.projects().get_member_role(p.id, u.id).await? {
                if role.can_read() {
                    return Ok(());
                }
            }
        }

        record_auth_denied(
            state,
            auth.token_prefix.clone(),
            auth.actor_user_id(),
            auth.client_ip.clone(),
            Some(ns),
            repo_name,
            403,
            "token lacks public/project read scope",
        )
        .await;
        return Err(NeoHubError::Forbidden(format!(
            "missing read access to '{ns}'"
        )));
    }

    // Private resource
    if !auth.is_authenticated() {
        record_auth_denied(
            state,
            auth.token_prefix.clone(),
            auth.actor_user_id(),
            auth.client_ip.clone(),
            Some(ns),
            repo_name,
            401,
            "private repo requires authentication",
        )
        .await;
        return Err(NeoHubError::Unauthorized(
            "authentication required for private repository".into(),
        ));
    }

    if let Some(tok) = &auth.token {
        if tok.scopes.can_read_project(ns) {
            return Ok(());
        }
    }
    if let (Some(u), Some(p)) = (&auth.user, &project) {
        if let Some(role) = state.db.projects().get_member_role(p.id, u.id).await? {
            if role.can_read() {
                return Ok(());
            }
        }
    }

    record_auth_denied(
        state,
        auth.token_prefix.clone(),
        auth.actor_user_id(),
        auth.client_ip.clone(),
        Some(ns),
        repo_name,
        403,
        "insufficient permissions for private repo",
    )
    .await;
    Err(NeoHubError::Forbidden(format!(
        "access denied to private namespace '{ns}'"
    )))
}

/// Non-auditing boolean check for list filtering.
pub async fn can_read_repo(state: &HfAppState, auth: &AuthContext, repo: &Repository) -> bool {
    if auth.is_sys_admin() {
        return true;
    }
    if !repo.is_private {
        if !auth.is_authenticated() {
            return state.config.auth.allow_anonymous_public_read;
        }
        if let Some(tok) = &auth.token {
            if tok.scopes.can_read_public() || tok.scopes.can_read_project(&repo.project_name) {
                return true;
            }
        } else if auth.user.is_some() {
            return true;
        }
    }
    if let Some(tok) = &auth.token {
        if tok.scopes.can_read_project(&repo.project_name) {
            return true;
        }
    }
    if let Some(u) = &auth.user {
        if let Ok(Some(role)) = state
            .db
            .projects()
            .get_member_role(repo.project_id, u.id)
            .await
        {
            return role.can_read();
        }
    }
    false
}

/// Authorize write access to a namespace, creating the `Hosted` project if allowed and missing.
pub async fn authorize_write(
    state: &HfAppState,
    auth: &AuthContext,
    ns: &str,
    default_visibility: ProjectVisibility,
) -> Result<Project> {
    if !auth.is_authenticated() {
        record_auth_denied(
            state,
            auth.token_prefix.clone(),
            auth.actor_user_id(),
            auth.client_ip.clone(),
            Some(ns),
            None,
            401,
            "write requires authentication",
        )
        .await;
        return Err(NeoHubError::Unauthorized("authentication required".into()));
    }

    let project_opt = state.db.projects().get_by_name(ns).await?;

    if auth.is_sys_admin() {
        return match project_opt {
            Some(p) => Ok(p),
            None => {
                state
                    .db
                    .projects()
                    .create_or_get(ns, ns, default_visibility, ProjectKind::Hosted, None)
                    .await
            }
        };
    }

    let token_allows = auth
        .token
        .as_ref()
        .is_some_and(|t| t.scopes.can_write_project(ns));

    if token_allows {
        return match project_opt {
            Some(p) => Ok(p),
            None => {
                state
                    .db
                    .projects()
                    .create_or_get(ns, ns, default_visibility, ProjectKind::Hosted, None)
                    .await
            }
        };
    }

    if let (Some(u), Some(p)) = (&auth.user, &project_opt) {
        if let Some(role) = state.db.projects().get_member_role(p.id, u.id).await? {
            if role.can_write() {
                return Ok(p.clone());
            }
        }
    }

    record_auth_denied(
        state,
        auth.token_prefix.clone(),
        auth.actor_user_id(),
        auth.client_ip.clone(),
        Some(ns),
        None,
        403,
        "insufficient write permissions",
    )
    .await;
    Err(NeoHubError::Forbidden(format!(
        "write access denied for namespace '{ns}'"
    )))
}

/// Ensure adding `incoming_bytes` does not exceed the project's storage quota.
pub async fn check_project_quota(
    state: &HfAppState,
    project: &Project,
    incoming_bytes: i64,
) -> Result<()> {
    if let Some(limit) = project.quota_limit_bytes {
        if limit >= 0 {
            let used = state.db.projects().used_bytes(project.id).await?;
            if used.saturating_add(incoming_bytes.max(0)) > limit {
                return Err(NeoHubError::QuotaExceeded(format!(
                    "project '{}' quota exceeded ({} + {} > {} bytes)",
                    project.name,
                    used,
                    incoming_bytes.max(0),
                    limit
                )));
            }
        }
    }
    Ok(())
}

/// `GET /api/whoami-v2` (compatible with Hugging Face CLI & `huggingface_hub.HfApi.whoami()`).
pub async fn handle_whoami(State(state): State<HfAppState>, headers: HeaderMap) -> Response {
    let auth = match extract_auth(&state, &headers).await {
        Ok(a) => a,
        Err(e) => return hf_error_response(e),
    };
    if !auth.is_authenticated() {
        return hf_error_response(NeoHubError::Unauthorized(
            "Invalid username or password.".into(),
        ));
    }

    let mut orgs_map: std::collections::BTreeMap<String, String> =
        std::collections::BTreeMap::new();
    if let Some(u) = &auth.user {
        if let Ok(list) = state.db.projects().list_user_projects(u.id).await {
            for (proj, role) in list {
                orgs_map.insert(proj.name, role.as_str().to_string());
            }
        }
    }
    if let Some(tok) = &auth.token {
        for (proj, perms) in &tok.scopes.projects {
            let role = if perms.iter().any(|p| p == "admin") {
                "admin"
            } else if perms.iter().any(|p| p == "write") {
                "write"
            } else {
                "read"
            };
            orgs_map.entry(proj.clone()).or_insert_with(|| role.into());
        }
    }

    let orgs: Vec<HfWhoamiOrg> = orgs_map
        .into_iter()
        .collect::<BTreeSet<_>>()
        .into_iter()
        .map(|(name, role_in_org)| HfWhoamiOrg { name, role_in_org })
        .collect();

    let (id, name, email, display_name, role) = if let Some(u) = &auth.user {
        let role = if auth.is_sys_admin()
            || auth
                .token
                .as_ref()
                .is_some_and(|t| !t.scopes.projects.is_empty() || !t.scopes.global.is_empty())
        {
            if auth.token.as_ref().is_some_and(|t| {
                t.scopes.is_admin
                    || t.scopes.global.iter().any(|g| g == "write" || g == "admin")
                    || t.scopes
                        .projects
                        .values()
                        .any(|ps| ps.iter().any(|p| p == "write" || p == "admin"))
            }) {
                "write"
            } else {
                "read"
            }
        } else {
            "write"
        };
        let dname = auth
            .token
            .as_ref()
            .map(|t| t.name.clone())
            .unwrap_or_else(|| u.username.clone());
        (
            u.id.to_string(),
            u.username.clone(),
            u.email.clone(),
            dname,
            role.to_string(),
        )
    } else if auth.is_bootstrap_admin {
        (
            "00000000-0000-0000-0000-000000000001".to_string(),
            "admin".to_string(),
            None,
            "bootstrap-admin".to_string(),
            "write".to_string(),
        )
    } else {
        let tok = auth.token.as_ref().unwrap();
        let role = if tok.scopes.is_admin
            || tok
                .scopes
                .global
                .iter()
                .any(|g| g == "write" || g == "admin")
            || tok
                .scopes
                .projects
                .values()
                .any(|ps| ps.iter().any(|p| p == "write" || p == "admin"))
        {
            "write"
        } else {
            "read"
        };
        (
            tok.id.to_string(),
            tok.name.clone(),
            None,
            tok.name.clone(),
            role.to_string(),
        )
    };

    Json(HfWhoamiResponse {
        kind: "user".to_string(),
        id,
        fullname: name.clone(),
        name,
        email,
        email_verified: true,
        is_pro: false,
        can_pay: false,
        orgs,
        auth: HfWhoamiAuth {
            access_token: HfAccessTokenInfo { display_name, role },
        },
    })
    .into_response()
}

#[cfg(test)]
mod session_rbac_tests {
    use super::*;
    use axum::http::StatusCode;
    use neohub_db::repos::repositories::NewTreeEntry;
    use neohub_db::{AccessTracker, Database};
    use neohub_storage::{write_bytes, CasStore};
    use neohub_types::{ProjectKind, ProjectRole, RepoKind, SyncMode};
    use std::sync::Arc;
    use std::time::Duration;

    async fn seed_repo(
        state: &HfAppState,
        ns: &str,
        repo_name: &str,
        visibility: ProjectVisibility,
        content: &[u8],
    ) -> uuid::Uuid {
        let project = state
            .db
            .projects()
            .create_or_get(ns, ns, visibility, ProjectKind::Hosted, None)
            .await
            .unwrap();
        let is_private = visibility == ProjectVisibility::Private;
        let repo = state
            .db
            .repos()
            .create_or_get(
                project.id,
                repo_name,
                RepoKind::Model,
                SyncMode::Hosted,
                None,
                None,
                is_private,
            )
            .await
            .unwrap();
        let (sha, size) = write_bytes(&state.cas, content).await.unwrap();
        state
            .db
            .blobs()
            .mark_ready(&sha, size as i64, None)
            .await
            .unwrap();
        let rev = state
            .db
            .repos()
            .upsert_revision(
                repo.id,
                "main",
                "0123456789abcdef0123456789abcdef01234567",
                None,
                Some("init"),
                Some("tester"),
                true,
            )
            .await
            .unwrap();
        state
            .db
            .repos()
            .upsert_tree_entry(
                rev.id,
                &NewTreeEntry {
                    file_path: "config.json".into(),
                    size_bytes: size as i64,
                    blob_sha256: sha,
                    is_lfs: false,
                    upstream_etag: None,
                },
            )
            .await
            .unwrap();
        project.id
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn browser_session_download_and_rbac_on_data_plane() {
        let dir = tempfile::tempdir().unwrap();
        let mut cfg = neohub_types::NeoHubConfig::default();
        cfg.database.url = format!(
            "sqlite://{}?mode=rwc",
            dir.path().join("session-auth.db").display()
        );
        cfg.storage.backend = "fs".into();
        cfg.storage.fs_root = dir.path().join("cas").display().to_string();
        cfg.auth.admin_token = Some("nh_admin_session_test".into());
        cfg.upstreams = vec![];

        let db = Database::connect_and_migrate(&cfg.database.url, 4, 2)
            .await
            .unwrap();
        let cas = CasStore::from_config(&cfg.storage).unwrap();
        let tracker = AccessTracker::spawn(db.clone(), Duration::from_millis(50));
        let state = HfAppState::new(Arc::new(cfg), db.clone(), cas, tracker);

        let alice = db
            .auth()
            .create_user("alice", None, &hash_password("pw-a").unwrap(), false)
            .await
            .unwrap();
        let _bob = db
            .auth()
            .create_user("bob", None, &hash_password("pw-b").unwrap(), false)
            .await
            .unwrap();

        let priv_pid = seed_repo(
            &state,
            "secret-ns",
            "priv-model",
            ProjectVisibility::Private,
            b"secret-weights",
        )
        .await;
        seed_repo(
            &state,
            "pub-ns",
            "pub-model",
            ProjectVisibility::Public,
            b"public-weights",
        )
        .await;
        db.projects()
            .upsert_member(priv_pid, alice.id, ProjectRole::Viewer)
            .await
            .unwrap();

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let app = crate::router().with_state(state.clone());
        tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });
        let client = reqwest::Client::builder().no_proxy().build().unwrap();
        let base = format!("http://{addr}");

        // 1. Anonymous -> 401 on private download
        let r = client
            .get(format!(
                "{base}/secret-ns/priv-model/resolve/main/config.json"
            ))
            .send()
            .await
            .unwrap();
        assert_eq!(r.status(), StatusCode::UNAUTHORIZED);

        let alice_cookie = crate::session::sign_session_cookie(&state, "alice", false, false)
            .split(';')
            .next()
            .unwrap()
            .to_string();
        let bob_cookie = crate::session::sign_session_cookie(&state, "bob", false, false)
            .split(';')
            .next()
            .unwrap()
            .to_string();

        // 2. Alice (member via session cookie, no token) -> 200 and exact body
        let r = client
            .get(format!(
                "{base}/secret-ns/priv-model/resolve/main/config.json"
            ))
            .header(header::COOKIE, &alice_cookie)
            .send()
            .await
            .unwrap();
        assert_eq!(r.status(), StatusCode::OK);
        assert_eq!(r.bytes().await.unwrap().as_ref(), b"secret-weights");

        // 3. Bob (non-member session) -> 403 on private download & repo info
        let r = client
            .get(format!(
                "{base}/secret-ns/priv-model/resolve/main/config.json"
            ))
            .header(header::COOKIE, &bob_cookie)
            .send()
            .await
            .unwrap();
        assert_eq!(r.status(), StatusCode::FORBIDDEN);
        let r = client
            .get(format!("{base}/api/models/secret-ns/priv-model"))
            .header(header::COOKIE, &bob_cookie)
            .send()
            .await
            .unwrap();
        assert_eq!(r.status(), StatusCode::FORBIDDEN);

        // 4. Alice on private repo metadata -> 200
        let r = client
            .get(format!("{base}/api/models/secret-ns/priv-model"))
            .header(header::COOKIE, &alice_cookie)
            .send()
            .await
            .unwrap();
        assert_eq!(r.status(), StatusCode::OK);

        // 5. Bob (non-member session) on PUBLIC repo -> 200 (session public-read rule)
        let r = client
            .get(format!("{base}/pub-ns/pub-model/resolve/main/config.json"))
            .header(header::COOKIE, &bob_cookie)
            .send()
            .await
            .unwrap();
        assert_eq!(r.status(), StatusCode::OK);
        assert_eq!(r.bytes().await.unwrap().as_ref(), b"public-weights");

        // 6. Tampered session cookie -> 401 (never trusted)
        let r = client
            .get(format!(
                "{base}/secret-ns/priv-model/resolve/main/config.json"
            ))
            .header(header::COOKIE, format!("{alice_cookie}tamper"))
            .send()
            .await
            .unwrap();
        assert_eq!(r.status(), StatusCode::UNAUTHORIZED);
    }
}
