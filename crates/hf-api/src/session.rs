//! Signed browser-session cookies shared by the admin UI and the data plane.
//!
//! The UI signs a cookie after login; the data plane accepts the same cookie
//! for read APIs so browser download links work for private repositories
//! without embedding a long-lived access token in the URL.

use crate::state::HfAppState;
use axum::http::{header, HeaderMap};
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine;
use chrono::Utc;
use hmac::{Hmac, Mac};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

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

fn sign_token_with_key(key: &[u8; 32], username: &str, is_admin: bool, exp: i64) -> String {
    let payload = SessionPayload {
        u: username.to_string(),
        a: is_admin,
        exp,
    };
    let payload_json = serde_json::to_vec(&payload).expect("serialize session payload");
    let payload_b64 = URL_SAFE_NO_PAD.encode(&payload_json);

    let mut mac = HmacSha256::new_from_slice(key).expect("HMAC accepts 32-byte key");
    mac.update(payload_b64.as_bytes());
    let sig_b64 = URL_SAFE_NO_PAD.encode(mac.finalize().into_bytes());

    format!("{payload_b64}.{sig_b64}")
}

/// Sign a session token with an explicit expiry (Unix seconds).
pub fn sign_session_token_with_exp(
    state: &HfAppState,
    username: &str,
    is_admin: bool,
    exp: i64,
) -> String {
    sign_token_with_key(&derive_signing_key(state), username, is_admin, exp)
}

/// Build a `Set-Cookie` header value for a fresh browser session.
pub fn sign_session_cookie(
    state: &HfAppState,
    username: &str,
    is_admin: bool,
    secure: bool,
) -> String {
    let exp = Utc::now().timestamp() + SESSION_TTL_SECS;
    let token = sign_session_token_with_exp(state, username, is_admin, exp);
    let secure_attr = if secure { "; Secure" } else { "" };
    format!(
        "{SESSION_COOKIE_NAME}={token}; Path=/; HttpOnly; SameSite=Lax; Max-Age={SESSION_TTL_SECS}{secure_attr}"
    )
}

/// Build a `Set-Cookie` header value that clears the session cookie.
pub fn clear_session_cookie(secure: bool) -> String {
    let secure_attr = if secure { "; Secure" } else { "" };
    format!("{SESSION_COOKIE_NAME}=; Path=/; HttpOnly; SameSite=Lax; Max-Age=0{secure_attr}")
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

/// Verify the signed session cookie from request headers. Returns `None` when
/// the cookie is absent, malformed, tampered with, or expired.
pub fn verify_session_from_headers(
    state: &HfAppState,
    headers: &HeaderMap,
) -> Option<SessionIdentity> {
    let raw = extract_cookie_value(headers, SESSION_COOKIE_NAME)?;
    verify_token_with_key(&derive_signing_key(state), raw, Utc::now().timestamp())
}

fn verify_token_with_key(key: &[u8; 32], raw: &str, now_ts: i64) -> Option<SessionIdentity> {
    let (payload_b64, sig_b64) = raw.split_once('.')?;
    let sig_bytes = URL_SAFE_NO_PAD.decode(sig_b64).ok()?;

    let mut mac = HmacSha256::new_from_slice(key).ok()?;
    mac.update(payload_b64.as_bytes());
    mac.verify_slice(&sig_bytes).ok()?;

    let payload_bytes = URL_SAFE_NO_PAD.decode(payload_b64).ok()?;
    let payload: SessionPayload = serde_json::from_slice(&payload_bytes).ok()?;

    if payload.exp <= now_ts {
        return None;
    }

    Some(SessionIdentity {
        username: payload.u,
        is_admin: payload.a,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cookie_roundtrip_and_tamper_and_expiry() {
        let key = [7u8; 32];
        let other = [8u8; 32];
        let exp = 1_800_000_000;
        let tok = sign_token_with_key(&key, "alice", false, exp);
        assert_eq!(
            verify_token_with_key(&key, &tok, exp - 10),
            Some(SessionIdentity {
                username: "alice".into(),
                is_admin: false
            })
        );
        assert_eq!(
            verify_token_with_key(&key, &tok, exp),
            None,
            "expired token rejected"
        );
        assert_eq!(
            verify_token_with_key(&other, &tok, exp - 10),
            None,
            "wrong key rejected"
        );
        assert_eq!(
            verify_token_with_key(&key, &format!("{tok}x"), exp - 10),
            None,
            "tampered signature rejected"
        );

        // Extracted from Cookie header alongside other cookies.
        let mut headers = HeaderMap::new();
        headers.insert(
            header::COOKIE,
            axum::http::HeaderValue::from_str(&format!("foo=bar; {SESSION_COOKIE_NAME}={tok}"))
                .unwrap(),
        );
        let sig_key = key;
        assert_eq!(
            extract_cookie_value(&headers, SESSION_COOKIE_NAME),
            Some(tok.as_str())
        );
        assert_eq!(
            verify_token_with_key(&sig_key, tok.as_str(), exp - 1)
                .unwrap()
                .username,
            "alice"
        );
    }
}
