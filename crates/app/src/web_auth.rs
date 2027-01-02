use axum::extract::{Request, State};
use axum::http::{header, HeaderMap, HeaderValue, StatusCode};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use axum::Json;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine;
use chrono::Utc;
use hmac::{Hmac, Mac};
use neohub_db::repos::audit::NewAuditEvent;
use neohub_hf_api::auth::{extract_auth, hash_password, verify_password};
use neohub_hf_api::HfAppState;
use neohub_types::User;
use serde::{Deserialize, Serialize};
use serde_json::json;
use sha2::{Digest, Sha256};
use uuid::Uuid;

type HmacSha256 = Hmac<Sha256>;

pub const SESSION_COOKIE_NAME: &str = "neohub_session";
pub const SESSION_TTL_SECS: i64 = 86_400;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionIdentity {
    pub username: String,
    pub is_admin: bool,
}

#[derive(Debug, Serialize, Deserialize)]
struct SessionPayload {
    u: String,
    a: bool,
    exp: i64,
}

fn derive_signing_key(state: &HfAppState) -> [u8; 32] {
    let mut hasher = Sha256::new();
    hasher.update(b"neohub-web-session-v1:");
    hasher.update(state.config.auth.hmac_secret.as_bytes());
    hasher.update(b":");
    hasher.update(
        state
            .config
            .auth
            .admin_token
            .as_deref()
            .unwrap_or("")
            .as_bytes(),
    );
    hasher.finalize().into()
}

fn sign_token_with_exp(state: &HfAppState, username: &str, is_admin: bool, exp: i64) -> String {
    let payload = SessionPayload {
        u: username.to_string(),
        a: is_admin,
        exp,
    };
    let payload_json = serde_json::to_vec(&payload).expect("serialize session payload");
    let payload_b64 = URL_SAFE_NO_PAD.encode(&payload_json);

    let key = derive_signing_key(state);
    let mut mac = HmacSha256::new_from_slice(&key).expect("HMAC accepts 32-byte key");
    mac.update(payload_b64.as_bytes());
    let sig_b64 = URL_SAFE_NO_PAD.encode(mac.finalize().into_bytes());

    format!("{payload_b64}.{sig_b64}")
}

pub fn sign_session_cookie(
    state: &HfAppState,
    username: &str,
    is_admin: bool,
    secure: bool,
) -> String {
    let exp = Utc::now().timestamp() + SESSION_TTL_SECS;
    let token = sign_token_with_exp(state, username, is_admin, exp);
    let secure_attr = if secure { "; Secure" } else { "" };
    format!(
        "{SESSION_COOKIE_NAME}={token}; Path=/; HttpOnly; SameSite=Lax; Max-Age={SESSION_TTL_SECS}{secure_attr}"
    )
}

pub fn clear_session_cookie(secure: bool) -> String {
    let secure_attr = if secure { "; Secure" } else { "" };
    format!("{SESSION_COOKIE_NAME}=; Path=/; HttpOnly; SameSite=Lax; Max-Age=0{secure_attr}")
}

pub fn is_https_request(headers: &HeaderMap) -> bool {
    headers
        .get("x-forwarded-proto")
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.split(',').next())
        .map(str::trim)
        .is_some_and(|proto| proto.eq_ignore_ascii_case("https"))
}

fn extract_cookie_value<'a>(headers: &'a HeaderMap, name: &str) -> Option<&'a str> {
    for raw in headers.get_all(header::COOKIE) {
        let Ok(cookie_hdr) = raw.to_str() else {
            continue;
        };
        for pair in cookie_hdr.split(';') {
            let trimmed = pair.trim();
            if let Some((k, v)) = trimmed.split_once('=') {
                if k.trim() == name {
                    let val = v.trim();
                    if !val.is_empty() {
                        return Some(val);
                    }
                }
            }
        }
    }
    None
}

pub fn verify_session_from_headers(
    state: &HfAppState,
    headers: &HeaderMap,
) -> Option<SessionIdentity> {
    let raw = extract_cookie_value(headers, SESSION_COOKIE_NAME)?;
    let (payload_b64, sig_b64) = raw.split_once('.')?;
    let sig_bytes = URL_SAFE_NO_PAD.decode(sig_b64).ok()?;

    let key = derive_signing_key(state);
    let mut mac = HmacSha256::new_from_slice(&key).ok()?;
    mac.update(payload_b64.as_bytes());
    mac.verify_slice(&sig_bytes).ok()?;

    let payload_bytes = URL_SAFE_NO_PAD.decode(payload_b64).ok()?;
    let payload: SessionPayload = serde_json::from_slice(&payload_bytes).ok()?;

    // Session identity is valid for any authenticated user; callers that
    // require admin privilege check `is_admin` themselves (or use admin_router).
    if payload.exp <= Utc::now().timestamp() {
        return None;
    }

    Some(SessionIdentity {
        username: payload.u,
        is_admin: payload.a,
    })
}

pub async fn verify_session_or_admin(
    state: &HfAppState,
    headers: &HeaderMap,
) -> Option<SessionIdentity> {
    if let Some(sess) = verify_session_from_headers(state, headers) {
        return Some(sess);
    }
    if let Ok(auth_ctx) = extract_auth(state, headers).await {
        if auth_ctx.is_sys_admin() {
            return Some(SessionIdentity {
                username: auth_ctx.actor_username().unwrap_or("admin").to_string(),
                is_admin: true,
            });
        }
    }
    None
}

pub async fn authenticate_login(
    state: &HfAppState,
    mode: &str,
    username: &str,
    password: &str,
    token: &str,
) -> Result<SessionIdentity, String> {
    let use_token = mode.eq_ignore_ascii_case("token")
        || (!token.trim().is_empty() && !mode.eq_ignore_ascii_case("password"));

    let res = if use_token {
        let tok = token.trim();
        if tok.is_empty() {
            Err("Admin token is required".to_string())
        } else {
            let mut hdrs = HeaderMap::new();
            let val = HeaderValue::from_str(&format!("Bearer {tok}"))
                .map_err(|_| "Invalid token format".to_string())?;
            hdrs.insert(header::AUTHORIZATION, val);
            match extract_auth(state, &hdrs).await {
                Ok(ctx) if ctx.is_sys_admin() => Ok(SessionIdentity {
                    username: ctx.actor_username().unwrap_or("admin").to_string(),
                    is_admin: true,
                }),
                _ => Err("Invalid or non-admin access token".to_string()),
            }
        }
    } else {
        let uname = username.trim();
        if uname.is_empty() || password.is_empty() {
            Err("Username and password are required".to_string())
        } else {
            match state.db.auth().get_user_by_username(uname).await {
                Ok(Some(user))
                    if user.is_active
                        && user.is_sys_admin
                        && verify_password(password, &user.password_hash) =>
                {
                    Ok(SessionIdentity {
                        username: user.username,
                        is_admin: true,
                    })
                }
                Ok(_) => Err("Invalid username or password".to_string()),
                Err(e) => Err(format!("Authentication error: {e}")),
            }
        }
    };

    match &res {
        Ok(id) => {
            let _ = state
                .db
                .audit()
                .record(NewAuditEvent {
                    action: "auth.login".to_string(),
                    status_code: 200,
                    detail: json!({
                        "username": id.username,
                        "mode": if use_token { "token" } else { "password" }
                    }),
                    ..Default::default()
                })
                .await;
        }
        Err(reason) => {
            let _ = state
                .db
                .audit()
                .record(NewAuditEvent {
                    action: "auth.denied".to_string(),
                    status_code: 401,
                    detail: json!({
                        "reason": reason,
                        "mode": if use_token { "token" } else { "password" }
                    }),
                    ..Default::default()
                })
                .await;
        }
    }

    res
}

fn unauthorized_json() -> Response {
    (
        StatusCode::UNAUTHORIZED,
        Json(json!({ "error": "authentication required" })),
    )
        .into_response()
}

pub async fn ui_auth_middleware(
    State(state): State<HfAppState>,
    req: Request,
    next: Next,
) -> Response {
    let path = req.uri().path();
    if path.starts_with("/api/ui/")
        && !matches!(
            path,
            "/api/ui/auth/me" | "/api/ui/auth/login" | "/api/ui/auth/logout"
        )
        && verify_session_or_admin(&state, req.headers())
            .await
            .is_none()
    {
        return unauthorized_json();
    }
    next.run(req).await
}

pub async fn admin_or_session_middleware(
    State(state): State<HfAppState>,
    req: Request,
    next: Next,
) -> Response {
    if verify_session_or_admin(&state, req.headers())
        .await
        .is_none()
    {
        return unauthorized_json();
    }
    next.run(req).await
}

pub const MIN_PASSWORD_LEN: usize = 8;

fn validate_username(raw: &str) -> Result<String, String> {
    let u = raw.trim();
    if u.len() < 2 || u.len() > 64 {
        return Err("Username must be between 2 and 64 characters".to_string());
    }
    if !u
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.'))
    {
        return Err("Username may only contain letters, digits, '.', '_' or '-'".to_string());
    }
    Ok(u.to_string())
}

fn validate_password(pw: &str) -> Result<(), String> {
    if pw.len() < MIN_PASSWORD_LEN {
        return Err(format!(
            "Password must be at least {MIN_PASSWORD_LEN} characters"
        ));
    }
    Ok(())
}

async fn count_active_sys_admins(state: &HfAppState) -> Result<usize, String> {
    let users = state
        .db
        .auth()
        .list_users()
        .await
        .map_err(|e| e.to_string())?;
    Ok(users
        .into_iter()
        .filter(|u| u.is_active && u.is_sys_admin)
        .count())
}

pub async fn create_managed_user(
    state: &HfAppState,
    actor_username: &str,
    username: &str,
    email: Option<&str>,
    password: &str,
    is_sys_admin: bool,
) -> Result<User, String> {
    let uname = validate_username(username)?;
    validate_password(password)?;

    if state
        .db
        .auth()
        .get_user_by_username(&uname)
        .await
        .map_err(|e| e.to_string())?
        .is_some()
    {
        return Err(format!("Username '{uname}' already exists"));
    }

    let email_clean = email.map(str::trim).filter(|s| !s.is_empty());
    let pw_hash = hash_password(password).map_err(|e| e.to_string())?;
    let created = state
        .db
        .auth()
        .create_user(&uname, email_clean, &pw_hash, is_sys_admin)
        .await
        .map_err(|e| e.to_string())?;

    let _ = state
        .db
        .audit()
        .record(NewAuditEvent {
            action: "user.create".to_string(),
            status_code: 201,
            detail: json!({
                "actor": actor_username,
                "username": created.username,
                "is_sys_admin": created.is_sys_admin
            }),
            ..Default::default()
        })
        .await;

    Ok(created)
}

pub async fn update_managed_user(
    state: &HfAppState,
    actor_username: &str,
    id: Uuid,
    email: Option<&str>,
    is_sys_admin: bool,
    is_active: bool,
) -> Result<User, String> {
    let existing = state
        .db
        .auth()
        .get_user_by_id(id)
        .await
        .map_err(|e| e.to_string())?
        .ok_or_else(|| "User not found".to_string())?;

    if existing.username == actor_username && (!is_active || !is_sys_admin) {
        return Err("Cannot disable or demote your own currently signed-in account".to_string());
    }

    if existing.is_active && existing.is_sys_admin && (!is_active || !is_sys_admin) {
        let active_admins = count_active_sys_admins(state).await?;
        if active_admins <= 1 {
            return Err("Cannot disable or demote the last active admin account".to_string());
        }
    }

    let email_clean = email.map(str::trim).filter(|s| !s.is_empty());
    let updated = state
        .db
        .auth()
        .update_user(id, email_clean, is_sys_admin, is_active)
        .await
        .map_err(|e| e.to_string())?
        .ok_or_else(|| "User not found".to_string())?;

    let _ = state
        .db
        .audit()
        .record(NewAuditEvent {
            action: "user.update".to_string(),
            status_code: 200,
            detail: json!({
                "actor": actor_username,
                "username": updated.username,
                "is_sys_admin": updated.is_sys_admin,
                "is_active": updated.is_active
            }),
            ..Default::default()
        })
        .await;

    Ok(updated)
}

pub async fn change_own_password(
    state: &HfAppState,
    username: &str,
    current_password: &str,
    new_password: &str,
) -> Result<(), String> {
    validate_password(new_password)?;
    let user = state
        .db
        .auth()
        .get_user_by_username(username)
        .await
        .map_err(|e| e.to_string())?
        .ok_or_else(|| {
            "Current session is not backed by a database user (e.g. bootstrap token). Create or reset a user account below.".to_string()
        })?;

    if !verify_password(current_password, &user.password_hash) {
        return Err("Current password is incorrect".to_string());
    }

    let new_hash = hash_password(new_password).map_err(|e| e.to_string())?;
    state
        .db
        .auth()
        .update_user_password(user.id, &new_hash)
        .await
        .map_err(|e| e.to_string())?;

    let _ = state
        .db
        .audit()
        .record(NewAuditEvent {
            actor_user_id: Some(user.id),
            action: "user.password_change".to_string(),
            status_code: 200,
            detail: json!({ "username": user.username }),
            ..Default::default()
        })
        .await;

    Ok(())
}

pub async fn reset_user_password(
    state: &HfAppState,
    actor_username: &str,
    id: Uuid,
    new_password: &str,
) -> Result<String, String> {
    validate_password(new_password)?;
    let target = state
        .db
        .auth()
        .get_user_by_id(id)
        .await
        .map_err(|e| e.to_string())?
        .ok_or_else(|| "User not found".to_string())?;

    let new_hash = hash_password(new_password).map_err(|e| e.to_string())?;
    state
        .db
        .auth()
        .update_user_password(target.id, &new_hash)
        .await
        .map_err(|e| e.to_string())?;

    let _ = state
        .db
        .audit()
        .record(NewAuditEvent {
            action: "user.password_reset".to_string(),
            status_code: 200,
            detail: json!({
                "actor": actor_username,
                "username": target.username
            }),
            ..Default::default()
        })
        .await;

    Ok(target.username)
}

pub async fn delete_managed_user(
    state: &HfAppState,
    actor_username: &str,
    id: Uuid,
) -> Result<String, String> {
    let target = state
        .db
        .auth()
        .get_user_by_id(id)
        .await
        .map_err(|e| e.to_string())?
        .ok_or_else(|| "User not found".to_string())?;

    if target.username == actor_username {
        return Err("Cannot delete your own currently signed-in account".to_string());
    }

    if target.is_active && target.is_sys_admin {
        let active_admins = count_active_sys_admins(state).await?;
        if active_admins <= 1 {
            return Err("Cannot delete the last active admin account".to_string());
        }
    }

    state
        .db
        .auth()
        .delete_user(id)
        .await
        .map_err(|e| e.to_string())?;

    let _ = state
        .db
        .audit()
        .record(NewAuditEvent {
            action: "user.delete".to_string(),
            status_code: 200,
            detail: json!({
                "actor": actor_username,
                "username": target.username
            }),
            ..Default::default()
        })
        .await;

    Ok(target.username)
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::Body;
    use axum::routing::get;
    use axum::Router;
    use neohub_db::{AccessTracker, Database};
    use neohub_hf_api::auth::hash_password;
    use neohub_storage::CasStore;
    use neohub_types::NeoHubConfig;
    use std::sync::Arc;
    use std::time::Duration;
    use tower::ServiceExt;

    async fn test_state() -> (HfAppState, tempfile::TempDir) {
        let tmp = tempfile::tempdir().expect("tempdir");
        let mut cfg = NeoHubConfig::default();
        cfg.auth.admin_token = Some("nh_admin_secret_test".into());
        cfg.auth.hmac_secret = "test-hmac-secret-value".into();
        cfg.database.url = format!("sqlite://{}/meta.db?mode=rwc", tmp.path().display());
        cfg.storage.backend = "fs".into();
        cfg.storage.fs_root = tmp.path().join("cas").display().to_string();

        let db = Database::connect_and_migrate(&cfg.database.url, 4, 2)
            .await
            .expect("db");
        let cas = CasStore::from_config(&cfg.storage).expect("cas");
        let tracker = AccessTracker::spawn(db.clone(), Duration::from_secs(60));
        let state = HfAppState::new(Arc::new(cfg), db, cas, tracker);

        let admin_hash = hash_password("correct-horse").expect("hash");
        state
            .db
            .auth()
            .create_user("admin", None, &admin_hash, true)
            .await
            .expect("create admin");
        let user_hash = hash_password("regular-pass").expect("hash");
        state
            .db
            .auth()
            .create_user("viewer", None, &user_hash, false)
            .await
            .expect("create viewer");

        (state, tmp)
    }

    fn cookie_pair_from_set_cookie(set_cookie: &str) -> String {
        set_cookie.split(';').next().unwrap().to_string()
    }

    #[tokio::test]
    async fn session_cookie_sign_verify_tamper_and_expiry() {
        let (state, _tmp) = test_state().await;

        let sc = sign_session_cookie(&state, "admin", true, true);
        assert!(sc.contains("HttpOnly"));
        assert!(sc.contains("SameSite=Lax"));
        assert!(sc.contains("Secure"));
        let pair = cookie_pair_from_set_cookie(&sc);

        let mut hdrs = HeaderMap::new();
        hdrs.insert(header::COOKIE, HeaderValue::from_str(&pair).unwrap());
        let id = verify_session_from_headers(&state, &hdrs).expect("valid cookie");
        assert_eq!(id.username, "admin");
        assert!(id.is_admin);

        // Tampered signature rejected
        let tampered = format!("{pair}X");
        let mut bad_hdrs = HeaderMap::new();
        bad_hdrs.insert(header::COOKIE, HeaderValue::from_str(&tampered).unwrap());
        assert!(verify_session_from_headers(&state, &bad_hdrs).is_none());

        // Expired token rejected
        let expired_tok = sign_token_with_exp(&state, "admin", true, Utc::now().timestamp() - 10);
        let mut exp_hdrs = HeaderMap::new();
        exp_hdrs.insert(
            header::COOKIE,
            HeaderValue::from_str(&format!("{SESSION_COOKIE_NAME}={expired_tok}")).unwrap(),
        );
        assert!(verify_session_from_headers(&state, &exp_hdrs).is_none());
    }

    #[tokio::test]
    async fn non_admin_session_cookie_is_accepted_and_marked_non_admin() {
        let (state, _tmp) = test_state().await;
        let sc = sign_session_cookie(&state, "viewer", false, true);
        let pair = cookie_pair_from_set_cookie(&sc);
        let mut hdrs = HeaderMap::new();
        hdrs.insert(header::COOKIE, HeaderValue::from_str(&pair).unwrap());
        let id = verify_session_from_headers(&state, &hdrs)
            .expect("non-admin session cookie must verify");
        assert_eq!(id.username, "viewer");
        assert!(!id.is_admin);
    }

    #[tokio::test]
    async fn authenticate_login_password_and_token_paths() {
        let (state, _tmp) = test_state().await;

        let ok_pw = authenticate_login(&state, "password", "admin", "correct-horse", "")
            .await
            .expect("admin password login");
        assert_eq!(ok_pw.username, "admin");

        assert!(authenticate_login(&state, "password", "admin", "wrong", "")
            .await
            .is_err());
        assert!(
            authenticate_login(&state, "password", "viewer", "regular-pass", "")
                .await
                .is_err()
        );

        let ok_tok = authenticate_login(&state, "token", "", "", "nh_admin_secret_test")
            .await
            .expect("admin token login");
        assert!(ok_tok.is_admin);

        assert!(authenticate_login(&state, "token", "", "", "nh_wrong")
            .await
            .is_err());
    }

    #[tokio::test]
    async fn middlewares_enforce_auth_on_ui_and_metrics() {
        let (state, _tmp) = test_state().await;

        let ui_app = Router::new()
            .route("/api/ui/auth/me", get(|| async { "me" }))
            .route("/api/ui/dashboard", get(|| async { "dash" }))
            .layer(axum::middleware::from_fn_with_state(
                state.clone(),
                ui_auth_middleware,
            ));

        // Public auth endpoint allowed
        let resp = ui_app
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/api/ui/auth/me")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);

        // Protected UI endpoint blocked without auth
        let resp = ui_app
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/api/ui/dashboard")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::UNAUTHORIZED);

        // Allowed with session cookie
        let cookie_pair =
            cookie_pair_from_set_cookie(&sign_session_cookie(&state, "admin", true, false));
        let resp = ui_app
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/api/ui/dashboard")
                    .header(header::COOKIE, &cookie_pair)
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);

        // Allowed with admin bearer token
        let resp = ui_app
            .oneshot(
                Request::builder()
                    .uri("/api/ui/dashboard")
                    .header(header::AUTHORIZATION, "Bearer nh_admin_secret_test")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);

        // Metrics middleware blocks unauthenticated and allows cookie/bearer
        let metrics_app = Router::new()
            .route("/metrics", get(|| async { "ok" }))
            .layer(axum::middleware::from_fn_with_state(
                state.clone(),
                admin_or_session_middleware,
            ));
        let resp = metrics_app
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/metrics")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::UNAUTHORIZED);

        let resp = metrics_app
            .oneshot(
                Request::builder()
                    .uri("/metrics")
                    .header(header::COOKIE, cookie_pair)
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
    }

    #[tokio::test]
    async fn user_management_and_password_change_lifecycle() {
        let (state, _tmp) = test_state().await;

        // Create second admin
        let ops = create_managed_user(
            &state,
            "admin",
            "ops_admin",
            Some("ops@example.com"),
            "initial-pass-123",
            true,
        )
        .await
        .expect("create ops_admin");
        assert!(ops.is_sys_admin);
        assert!(ops.is_active);

        // Duplicate username rejected
        assert!(
            create_managed_user(&state, "admin", "ops_admin", None, "another-pass", false)
                .await
                .is_err()
        );

        // Self password change checks current password
        assert!(
            change_own_password(&state, "ops_admin", "wrong-pass", "new-pass-456")
                .await
                .is_err()
        );
        change_own_password(&state, "ops_admin", "initial-pass-123", "new-pass-456")
            .await
            .expect("change own password");
        assert!(
            authenticate_login(&state, "password", "ops_admin", "initial-pass-123", "")
                .await
                .is_err()
        );
        authenticate_login(&state, "password", "ops_admin", "new-pass-456", "")
            .await
            .expect("login with new password");

        // Admin reset password
        reset_user_password(&state, "admin", ops.id, "reset-pass-789")
            .await
            .expect("reset password");
        authenticate_login(&state, "password", "ops_admin", "reset-pass-789", "")
            .await
            .expect("login with reset password");

        // Cannot disable or delete own account
        assert!(
            update_managed_user(&state, "ops_admin", ops.id, None, true, false)
                .await
                .is_err()
        );
        assert!(delete_managed_user(&state, "ops_admin", ops.id)
            .await
            .is_err());

        // Disable and then delete ops_admin as admin
        let disabled = update_managed_user(&state, "admin", ops.id, None, true, false)
            .await
            .expect("disable ops_admin");
        assert!(!disabled.is_active);
        assert!(
            authenticate_login(&state, "password", "ops_admin", "reset-pass-789", "")
                .await
                .is_err()
        );

        delete_managed_user(&state, "admin", ops.id)
            .await
            .expect("delete ops_admin");

        // Last active admin cannot be demoted or deleted even by another actor name
        let admin = state
            .db
            .auth()
            .get_user_by_username("admin")
            .await
            .unwrap()
            .unwrap();
        assert!(
            update_managed_user(&state, "bootstrap", admin.id, None, false, true)
                .await
                .is_err()
        );
        assert!(delete_managed_user(&state, "bootstrap", admin.id)
            .await
            .is_err());
    }
}
