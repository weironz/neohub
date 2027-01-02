//! At-rest encryption for registry access tokens (`upstreams.auth_token_enc`).
//!
//! Stored format: `enc:v1:<base64(nonce[12] || ciphertext || tag[16])>` using
//! AES-256-GCM via `ring`. The 256-bit key is derived from the server's auth
//! secrets (`hmac_secret` + optional `admin_token`), so no extra secret has to
//! be provisioned. Rotating those secrets invalidates stored registry tokens;
//! re-enter them in the registry UI after a rotation.
//!
//! Legacy rows written before this module existed have no `enc:v1:` prefix and
//! are still accepted as plaintext so existing deployments keep working; the
//! next registry save re-encrypts them.

use base64::Engine;
use neohub_types::{NeoHubError, Result, Upstream};
use ring::aead::{Aad, LessSafeKey, Nonce, UnboundKey, AES_256_GCM};
use ring::rand::{SecureRandom, SystemRandom};
use sha2::{Digest, Sha256};

const ENC_PREFIX: &str = "enc:v1:";
const NONCE_LEN: usize = 12;
const AAD: &[u8] = b"neohub-upstream-token-v1";

/// Derive the 256-bit upstream token encryption key from the server secrets.
pub fn derive_upstream_token_key(hmac_secret: &str, admin_token: Option<&str>) -> [u8; 32] {
    let mut hasher = Sha256::new();
    hasher.update(b"neohub-upstream-token-key-v1:");
    hasher.update(hmac_secret.as_bytes());
    hasher.update(b":");
    hasher.update(admin_token.unwrap_or("").as_bytes());
    hasher.finalize().into()
}

/// Encrypt a plaintext token. Empty input returns an empty string unchanged.
pub fn encrypt_upstream_token_with_key(key: &[u8; 32], plaintext: &str) -> Result<String> {
    if plaintext.is_empty() {
        return Ok(String::new());
    }
    let mut nonce_bytes = [0u8; NONCE_LEN];
    SystemRandom::new()
        .fill(&mut nonce_bytes)
        .map_err(|_| NeoHubError::Internal("failed to generate token nonce".into()))?;
    let unbound = UnboundKey::new(&AES_256_GCM, key)
        .map_err(|_| NeoHubError::Internal("failed to init token cipher".into()))?;
    let sealing_key = LessSafeKey::new(unbound);
    let nonce = Nonce::assume_unique_for_key(nonce_bytes);

    let mut in_out = plaintext.as_bytes().to_vec();
    sealing_key
        .seal_in_place_append_tag(nonce, Aad::from(AAD), &mut in_out)
        .map_err(|_| NeoHubError::Internal("failed to encrypt upstream token".into()))?;

    let mut blob = Vec::with_capacity(NONCE_LEN + in_out.len());
    blob.extend_from_slice(&nonce_bytes);
    blob.extend_from_slice(&in_out);
    Ok(format!(
        "{ENC_PREFIX}{}",
        base64::engine::general_purpose::STANDARD.encode(blob)
    ))
}

/// Decrypt a stored token. Values without the `enc:v1:` prefix are treated as
/// legacy plaintext and returned as-is.
pub fn decrypt_upstream_token_with_key(key: &[u8; 32], stored: &str) -> Result<String> {
    let Some(encoded) = stored.strip_prefix(ENC_PREFIX) else {
        return Ok(stored.to_string());
    };
    let raw = base64::engine::general_purpose::STANDARD
        .decode(encoded.trim())
        .map_err(|_| {
            NeoHubError::Internal("upstream token ciphertext is not valid base64".into())
        })?;
    if raw.len() <= NONCE_LEN {
        return Err(NeoHubError::Internal(
            "upstream token ciphertext is truncated".into(),
        ));
    }
    let mut nonce_bytes = [0u8; NONCE_LEN];
    nonce_bytes.copy_from_slice(&raw[..NONCE_LEN]);
    let mut in_out = raw[NONCE_LEN..].to_vec();

    let unbound = UnboundKey::new(&AES_256_GCM, key)
        .map_err(|_| NeoHubError::Internal("failed to init token cipher".into()))?;
    let opening_key = LessSafeKey::new(unbound);
    let plaintext = opening_key
        .open_in_place(
            Nonce::assume_unique_for_key(nonce_bytes),
            Aad::from(AAD),
            &mut in_out,
        )
        .map_err(|_| {
            NeoHubError::Internal(
                "failed to decrypt upstream token (secret changed or data corrupted)".into(),
            )
        })?;
    String::from_utf8(plaintext.to_vec())
        .map_err(|_| NeoHubError::Internal("decrypted upstream token is not valid UTF-8".into()))
}

/// Build the `Authorization` header value for an upstream registry request:
/// Basic when a username is configured (token is the password), otherwise
/// Bearer. Returns `Ok(None)` when no token is stored.
pub fn upstream_auth_header_with_key(
    key: &[u8; 32],
    upstream: &Upstream,
) -> Result<Option<String>> {
    let Some(stored) = upstream
        .auth_token_enc
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    else {
        return Ok(None);
    };
    let token = decrypt_upstream_token_with_key(key, stored)?;
    if token.is_empty() {
        return Ok(None);
    }
    if let Some(user) = upstream
        .username
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        let encoded = base64::engine::general_purpose::STANDARD.encode(format!("{user}:{token}"));
        Ok(Some(format!("Basic {encoded}")))
    } else {
        Ok(Some(format!("Bearer {token}")))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::Utc;
    use neohub_types::{UpstreamHealth, UpstreamKind};
    use uuid::Uuid;

    fn key(seed: &str) -> [u8; 32] {
        derive_upstream_token_key(seed, Some("admin-token"))
    }

    #[test]
    fn roundtrip_encrypts_and_randomizes_nonce() {
        let k = key("hmac-secret");
        let c1 = encrypt_upstream_token_with_key(&k, "hf_secret_value").unwrap();
        let c2 = encrypt_upstream_token_with_key(&k, "hf_secret_value").unwrap();
        assert!(c1.starts_with("enc:v1:"));
        assert_ne!(c1, c2, "fresh nonce per encryption");
        assert!(!c1.contains("hf_secret_value"));
        assert_eq!(
            decrypt_upstream_token_with_key(&k, &c1).unwrap(),
            "hf_secret_value"
        );
        assert_eq!(
            decrypt_upstream_token_with_key(&k, &c2).unwrap(),
            "hf_secret_value"
        );
    }

    #[test]
    fn wrong_key_and_tamper_are_rejected() {
        let k = key("secret-a");
        let ct = encrypt_upstream_token_with_key(&k, "token-123").unwrap();
        let other = key("secret-b");
        assert!(decrypt_upstream_token_with_key(&other, &ct).is_err());

        // Flip one byte in the base64 payload -> authentication tag mismatch.
        let mut raw = base64::engine::general_purpose::STANDARD
            .decode(ct.strip_prefix(ENC_PREFIX).unwrap())
            .unwrap();
        let last = raw.len() - 1;
        raw[last] ^= 0x01;
        let tampered = format!(
            "{ENC_PREFIX}{}",
            base64::engine::general_purpose::STANDARD.encode(raw)
        );
        assert!(decrypt_upstream_token_with_key(&k, &tampered).is_err());

        // Truncated ciphertext is rejected without panicking.
        assert!(decrypt_upstream_token_with_key(&k, "enc:v1:AAAA").is_err());
        assert!(decrypt_upstream_token_with_key(&k, "enc:v1:not-base64!!").is_err());
    }

    #[test]
    fn legacy_plaintext_values_pass_through_and_empty_stays_empty() {
        let k = key("secret-a");
        assert_eq!(
            decrypt_upstream_token_with_key(&k, "hf_legacy_plain").unwrap(),
            "hf_legacy_plain"
        );
        assert_eq!(encrypt_upstream_token_with_key(&k, "").unwrap(), "");
    }

    fn upstream(token: Option<&str>, username: Option<&str>) -> Upstream {
        Upstream {
            id: Uuid::now_v7(),
            name: "up".into(),
            kind: UpstreamKind::NeoHub,
            endpoint_url: "http://peer:18080".into(),
            auth_token_enc: token.map(str::to_string),
            priority: 100,
            is_enabled: true,
            health_status: UpstreamHealth::Healthy,
            concurrency_limit: 16,
            description: None,
            username: username.map(str::to_string),
            insecure: false,
            created_at: Utc::now(),
            updated_at: Utc::now(),
        }
    }

    #[test]
    fn auth_header_uses_bearer_or_basic_and_decrypts() {
        let k = key("secret-a");
        let enc = encrypt_upstream_token_with_key(&k, "tok-abc").unwrap();
        assert_eq!(
            upstream_auth_header_with_key(&k, &upstream(Some(&enc), None))
                .unwrap()
                .as_deref(),
            Some("Bearer tok-abc")
        );
        assert_eq!(
            upstream_auth_header_with_key(&k, &upstream(Some(&enc), Some("bot")))
                .unwrap()
                .as_deref(),
            Some("Basic Ym90OnRvay1hYmM=") // base64("bot:tok-abc")
        );
        assert!(upstream_auth_header_with_key(&k, &upstream(None, None))
            .unwrap()
            .is_none());
        assert!(
            upstream_auth_header_with_key(&k, &upstream(Some("   "), None))
                .unwrap()
                .is_none()
        );
        // Legacy plaintext still produces a header.
        assert_eq!(
            upstream_auth_header_with_key(&k, &upstream(Some("plain-tok"), None))
                .unwrap()
                .as_deref(),
            Some("Bearer plain-tok")
        );
    }
}
