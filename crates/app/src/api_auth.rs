//! Shared admin-or-admin-session guard for browser-facing REST modules
//! (`project_api`, `registry_api`, `sync_policy_api`).
//!
//! The UI server wraps `/api/v1/admin/*` with `admin_or_session_middleware`,
//! but individual handlers must still verify the caller is a system admin
//! (either a bearer admin token or an admin browser session cookie).

use axum::http::HeaderMap;
use axum::response::Response;
use neohub_hf_api::auth;
use neohub_hf_api::{hf_error_response, HfAppState};
use neohub_types::NeoHubError;
use uuid::Uuid;

#[derive(Debug, Clone, Default)]
pub(crate) struct ApiActor {
    pub user_id: Option<Uuid>,
}

/// Accept either a sysadmin bearer/basic token or an admin browser session
/// cookie. Non-admin credentials and anonymous callers are rejected.
pub(crate) async fn require_admin_or_session(
    state: &HfAppState,
    headers: &HeaderMap,
) -> Result<ApiActor, Response> {
    if let Ok(auth_ctx) = auth::extract_auth(state, headers).await {
        if auth_ctx.is_authenticated() {
            if !auth_ctx.is_sys_admin() {
                return Err(hf_error_response(NeoHubError::Forbidden(
                    "admin privileges required".into(),
                )));
            }
            return Ok(ApiActor {
                user_id: auth_ctx.actor_user_id(),
            });
        }
    }
    if let Some(sess) = crate::web_auth::verify_session_from_headers(state, headers) {
        if sess.is_admin {
            let user_id = state
                .db
                .auth()
                .get_user_by_username(&sess.username)
                .await
                .ok()
                .flatten()
                .map(|u| u.id);
            return Ok(ApiActor { user_id });
        }
        return Err(hf_error_response(NeoHubError::Forbidden(
            "admin session required".into(),
        )));
    }
    Err(hf_error_response(NeoHubError::Unauthorized(
        "admin authentication required".into(),
    )))
}
