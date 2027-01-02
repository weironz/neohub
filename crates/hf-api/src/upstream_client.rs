use crate::token_crypto::upstream_auth_header_with_key;
use bytes::Bytes;
use futures::stream::BoxStream;
use http::{HeaderMap, HeaderValue, StatusCode};
use neohub_types::{NeoHubError, RepoKind, Result, Upstream, UpstreamKind};
use reqwest::header::{AUTHORIZATION, CONTENT_LENGTH, ETAG, LOCATION, RANGE};
use reqwest::{Client, Method, Response};
use serde_json::Value;
use std::time::Duration;
use tracing::debug;
use url::Url;

const MAX_REDIRECTS: usize = 10;
/// Safety cap for `Link: rel="next"` tree pagination (100 pages x 50 entries = 5000 entries).
const MAX_TREE_PAGES: usize = 100;

/// Captured upstream metadata from hop-1 (e.g. huggingface.co before 302 to cas-bridge.xethub.hf.co).
#[derive(Debug, Clone, Default)]
pub struct ResolvedUpstreamMeta {
    pub status: StatusCode,
    pub commit_oid: Option<String>,
    pub linked_etag: Option<String>,
    pub linked_size: Option<u64>,
    pub content_type: Option<String>,
    pub content_length: Option<u64>,
    pub content_range: Option<String>,
    pub etag: Option<String>,
    pub final_url: String,
    pub auth_stripped_on_redirect: bool,
}

pub struct UpstreamStreamResponse {
    pub meta: ResolvedUpstreamMeta,
    pub stream: Option<BoxStream<'static, std::result::Result<Bytes, reqwest::Error>>>,
}

#[derive(Clone)]
pub struct UpstreamClient {
    http: Client,
    http_insecure: Client,
    token_key: [u8; 32],
}

fn build_http_client(insecure: bool) -> Client {
    Client::builder()
        // Disable automatic redirect following so we can:
        // 1. Capture X-Repo-Commit / X-Linked-Etag / X-Linked-Size on Hop 1
        // 2. Strip Authorization on ANY cross-origin hop (Xet CAS-Bridge / CloudFront / S3)
        .redirect(reqwest::redirect::Policy::none())
        // Force HTTP/1.1 with a multi-connection pool: HTTP/2 multiplexes all
        // concurrent chunk GETs over one TCP connection to the CDN, which caps
        // aggregate range throughput to ~20 MB/s even with 8 parallel chunk
        // workers. HTTP/1.1 opens independent connections and reaches ~80 MB/s.
        .http1_only()
        .pool_max_idle_per_host(32)
        .connect_timeout(Duration::from_secs(15))
        .pool_idle_timeout(Duration::from_secs(90))
        .user_agent(concat!("neohub/", env!("CARGO_PKG_VERSION")))
        .danger_accept_invalid_certs(insecure)
        .build()
        .expect("failed to build reqwest client")
}

impl UpstreamClient {
    pub fn new(token_key: [u8; 32]) -> Self {
        Self {
            http: build_http_client(false),
            http_insecure: build_http_client(true),
            token_key,
        }
    }

    pub fn http(&self) -> &Client {
        &self.http
    }

    fn client_for(&self, upstream: &Upstream) -> &Client {
        if upstream.insecure {
            &self.http_insecure
        } else {
            &self.http
        }
    }

    /// Authorization header for a registry: decrypted token as Bearer, or
    /// Basic when a username is configured.
    fn auth_header(&self, upstream: &Upstream) -> Result<Option<String>> {
        upstream_auth_header_with_key(&self.token_key, upstream)
    }

    pub fn repo_api_url(
        upstream: &Upstream,
        repo_kind: RepoKind,
        repo_path: &str,
        suffix: &str,
    ) -> String {
        let base = upstream.endpoint_url.trim_end_matches('/');
        match upstream.kind {
            UpstreamKind::HuggingFace | UpstreamKind::NeoHub => {
                format!("{base}/api/{}/{repo_path}{suffix}", repo_kind.api_segment())
            }
            UpstreamKind::ModelScope => {
                format!("{base}/api/v1/models/{repo_path}{suffix}")
            }
        }
    }

    pub fn resolve_url(
        upstream: &Upstream,
        repo_kind: RepoKind,
        repo_path: &str,
        revision: &str,
        file_path: &str,
    ) -> String {
        let base = upstream.endpoint_url.trim_end_matches('/');
        let safe_path = file_path
            .split('/')
            .map(|seg| {
                let mut out = String::with_capacity(seg.len());
                for ch in seg.chars() {
                    if ch.is_ascii_alphanumeric() || ch == '-' || ch == '_' || ch == '.' {
                        out.push(ch);
                    } else {
                        out.push_str(
                            &percent_encoding::utf8_percent_encode(
                                &ch.to_string(),
                                percent_encoding::NON_ALPHANUMERIC,
                            )
                            .to_string(),
                        );
                    }
                }
                out
            })
            .collect::<Vec<_>>()
            .join("/");
        match upstream.kind {
            UpstreamKind::HuggingFace | UpstreamKind::NeoHub => {
                format!(
                    "{base}/{}{repo_path}/resolve/{revision}/{safe_path}",
                    repo_kind.url_prefix()
                )
            }
            UpstreamKind::ModelScope => {
                format!("{base}/{repo_path}/resolve/{revision}/{safe_path}")
            }
        }
    }

    pub async fn fetch_json(&self, url: &str, auth_header: Option<&str>) -> Result<Value> {
        Ok(self.fetch_json_page(&self.http, url, auth_header).await?.0)
    }

    /// Fetch a JSON document and also return the `Link: <...>; rel="next"` URL, if the
    /// upstream paginates the response (Hugging Face `/tree` with `expand=true` is capped
    /// at 50 entries per page and advertises the next cursor through this header).
    async fn fetch_json_page(
        &self,
        http: &Client,
        url: &str,
        auth_header: Option<&str>,
    ) -> Result<(Value, Option<String>)> {
        let mut req = http.get(url);
        if let Some(auth) = auth_header {
            req = req.header(AUTHORIZATION, auth);
        }
        let resp = self
            .follow_redirects_get(http, req, url, auth_header, None, false)
            .await?;
        let status = resp.0.status();
        if status == StatusCode::NOT_FOUND {
            return Err(NeoHubError::NotFound(format!("upstream 404: {url}")));
        }
        if status == StatusCode::TOO_MANY_REQUESTS {
            return Err(NeoHubError::RateLimited(format!("upstream 429: {url}")));
        }
        if !status.is_success() {
            return Err(NeoHubError::Upstream(format!(
                "upstream returned HTTP {status} for {url}"
            )));
        }
        let next = parse_next_link(resp.0.headers());
        let value =
            resp.0.json::<Value>().await.map_err(|e| {
                NeoHubError::Upstream(format!("invalid upstream JSON from {url}: {e}"))
            })?;
        Ok((value, next))
    }

    pub async fn fetch_repo_info(
        &self,
        upstream: &Upstream,
        repo_kind: RepoKind,
        repo_path: &str,
        revision: Option<&str>,
    ) -> Result<Value> {
        let suffix = match revision {
            Some(rev) if !rev.is_empty() => format!("/revision/{rev}"),
            _ => String::new(),
        };
        let url = Self::repo_api_url(upstream, repo_kind, repo_path, &suffix);
        let http = self.client_for(upstream);
        let auth = self.auth_header(upstream)?;
        Ok(self
            .fetch_json_page(http, &url, auth.as_deref())
            .await?
            .0)
    }

    pub async fn fetch_tree(
        &self,
        upstream: &Upstream,
        repo_kind: RepoKind,
        repo_path: &str,
        revision: &str,
        recursive: bool,
    ) -> Result<Value> {
        let suffix = if recursive {
            format!("/tree/{revision}?recursive=true&expand=true")
        } else {
            format!("/tree/{revision}")
        };
        let first_url = Self::repo_api_url(upstream, repo_kind, repo_path, &suffix);
        let http = self.client_for(upstream);
        let auth = self.auth_header(upstream)?;
        let auth_header = auth.as_deref();

        // Follow `Link: rel="next"` pagination. Hugging Face caps expanded recursive tree
        // responses at 50 entries per page, so reading only the first page silently drops
        // files from prewarm / snapshot indexing on any repo with more than 50 entries.
        let mut merged: Vec<Value> = Vec::new();
        let mut next_url = Some(first_url.clone());
        let mut pages = 0usize;
        while let Some(url) = next_url.take() {
            let (value, next) = self.fetch_json_page(http, &url, auth_header).await?;
            match value {
                Value::Array(items) => merged.extend(items),
                other => {
                    if merged.is_empty() {
                        return Ok(other);
                    }
                    debug!(%url, "upstream tree page returned non-array payload; stopping pagination");
                    break;
                }
            }
            pages += 1;
            next_url = match next {
                Some(candidate) if same_origin(&first_url, &candidate) => Some(candidate),
                Some(candidate) => {
                    debug!(%candidate, "ignoring cross-origin tree pagination link");
                    None
                }
                None => None,
            };
            if pages >= MAX_TREE_PAGES {
                if next_url.is_some() {
                    debug!(url = %first_url, "tree pagination page cap reached");
                }
                break;
            }
        }
        Ok(Value::Array(merged))
    }

    /// Resolve a file via `HEAD` or `GET`, manually handling cross-origin redirects (Xet / CAS-Bridge / S3)
    /// while capturing HF metadata headers on Hop 1 and stripping `Authorization` on cross-origin hops.
    #[allow(clippy::too_many_arguments)]
    pub async fn resolve_file(
        &self,
        upstream: &Upstream,
        repo_kind: RepoKind,
        repo_path: &str,
        revision: &str,
        file_path: &str,
        range_header: Option<&str>,
        is_head: bool,
    ) -> Result<UpstreamStreamResponse> {
        let url = Self::resolve_url(upstream, repo_kind, repo_path, revision, file_path);
        let http = self.client_for(upstream);
        let auth = self.auth_header(upstream)?;
        let auth_header = auth.as_deref();
        let method = if is_head { Method::HEAD } else { Method::GET };

        let mut req = http.request(method, &url);
        if let Some(auth) = auth_header {
            req = req.header(AUTHORIZATION, auth);
        }
        if let Some(r) = range_header {
            req = req.header(RANGE, r);
        }

        let (resp, mut meta) = self
            .follow_redirects_get(http, req, &url, auth_header, range_header, is_head)
            .await?;

        let status = resp.status();
        meta.status = status;
        capture_meta_headers(resp.headers(), &mut meta);

        if status == StatusCode::NOT_FOUND {
            return Err(NeoHubError::NotFound(format!("upstream 404: {url}")));
        }
        if status == StatusCode::UNAUTHORIZED || status == StatusCode::FORBIDDEN {
            return Err(NeoHubError::Upstream(format!(
                "upstream auth error HTTP {status} for {url}"
            )));
        }
        if status == StatusCode::TOO_MANY_REQUESTS {
            return Err(NeoHubError::RateLimited(format!("upstream 429: {url}")));
        }
        if status == StatusCode::RANGE_NOT_SATISFIABLE {
            return Err(NeoHubError::RangeNotSatisfiable {
                total_size: meta.linked_size.unwrap_or(0),
            });
        }
        if !status.is_success() {
            return Err(NeoHubError::Upstream(format!(
                "upstream returned HTTP {status} for {url}"
            )));
        }

        let stream = if is_head {
            None
        } else {
            Some(Box::pin(resp.bytes_stream()) as BoxStream<'static, _>)
        };

        Ok(UpstreamStreamResponse { meta, stream })
    }

    /// List repository ids (`namespace/repo`) published by a remote registry.
    ///
    /// Supports Hugging Face–compatible registries (HF Hub + NeoHub peers) via
    /// `GET /api/{models|datasets}?limit=..&search=..`, following `Link:
    /// rel="next"` pagination up to `max_items`. returns `(ids, truncated)`.
    /// ModelScope's catalog API has a different shape and is not supported.
    pub async fn list_repos(
        &self,
        upstream: &Upstream,
        repo_kind: RepoKind,
        search: Option<&str>,
        max_items: usize,
    ) -> Result<(Vec<String>, bool)> {
        if upstream.kind == UpstreamKind::ModelScope {
            return Err(NeoHubError::BadRequest(
                "remote repository listing is not supported for modelscope registries"
                    .into(),
            ));
        }
        let http = self.client_for(upstream);
        let auth = self.auth_header(upstream)?;
        let auth_header = auth.as_deref();

        let base = upstream.endpoint_url.trim_end_matches('/');
        let page_limit = max_items.clamp(1, 1000);
        let mut first_url = format!(
            "{base}/api/{}?limit={page_limit}",
            repo_kind.api_segment()
        );
        if let Some(q) = search.map(str::trim).filter(|s| !s.is_empty()) {
            let encoded: String =
                url::form_urlencoded::Serializer::new(String::new())
                    .append_pair("search", q)
                    .finish();
            first_url.push('&');
            first_url.push_str(&encoded);
        }

        let mut ids: Vec<String> = Vec::new();
        let mut seen = std::collections::BTreeSet::new();
        let mut next_url = Some(first_url.clone());
        let mut pages = 0usize;
        let mut truncated = false;
        while let Some(url) = next_url.take() {
            let (value, next) = self.fetch_json_page(http, &url, auth_header).await?;
            let items = match value {
                Value::Array(items) => items,
                _ => break,
            };
            for item in items {
                let id = item
                    .get("id")
                    .and_then(|v| v.as_str())
                    .or_else(|| item.get("model_id").and_then(|v| v.as_str()))
                    .or_else(|| item.get("path").and_then(|v| v.as_str()))
                    .map(str::trim)
                    .filter(|s| !s.is_empty());
                if let Some(id) = id {
                    if seen.insert(id.to_string()) {
                        ids.push(id.to_string());
                    }
                }
                if ids.len() >= max_items {
                    truncated = true;
                    break;
                }
            }
            if truncated {
                break;
            }
            pages += 1;
            if pages >= 20 {
                if next.is_some() {
                    truncated = true;
                }
                break;
            }
            next_url = match next {
                Some(candidate) if same_origin(&first_url, &candidate) => Some(candidate),
                _ => None,
            };
        }
        Ok((ids, truncated))
    }

    async fn follow_redirects_get(
        &self,
        http: &Client,
        initial_req: reqwest::RequestBuilder,
        initial_url: &str,
        auth_header: Option<&str>,
        range_header: Option<&str>,
        is_head: bool,
    ) -> Result<(Response, ResolvedUpstreamMeta)> {
        let mut current_url = Url::parse(initial_url).map_err(|e| {
            NeoHubError::BadRequest(format!("invalid upstream url {initial_url}: {e}"))
        })?;
        let origin_host = current_url.host_str().map(|s| s.to_ascii_lowercase());
        let origin_port = current_url.port_or_known_default();
        let origin_scheme = current_url.scheme().to_ascii_lowercase();

        let mut meta = ResolvedUpstreamMeta {
            final_url: initial_url.to_string(),
            ..Default::default()
        };

        let mut resp = initial_req.send().await.map_err(|e| {
            NeoHubError::Upstream(format!("upstream request failed for {initial_url}: {e}"))
        })?;

        let mut same_origin = true;

        for _hop in 0..MAX_REDIRECTS {
            capture_meta_headers(resp.headers(), &mut meta);

            if !resp.status().is_redirection() {
                meta.final_url = current_url.to_string();
                return Ok((resp, meta));
            }

            let Some(loc) = resp.headers().get(LOCATION).and_then(|v| v.to_str().ok()) else {
                meta.final_url = current_url.to_string();
                return Ok((resp, meta));
            };

            let next_url = current_url.join(loc).map_err(|e| {
                NeoHubError::Upstream(format!("invalid redirect location '{loc}': {e}"))
            })?;

            let next_same_origin = next_url.scheme().eq_ignore_ascii_case(&origin_scheme)
                && next_url.host_str().map(|s| s.to_ascii_lowercase()) == origin_host
                && next_url.port_or_known_default() == origin_port;

            if !next_same_origin {
                if auth_header.is_some() {
                    meta.auth_stripped_on_redirect = true;
                }
                debug!(from = %current_url, to = %next_url, "cross-origin redirect; stripping Authorization header");
            }
            same_origin = same_origin && next_same_origin;

            let method = if is_head && resp.status() != StatusCode::SEE_OTHER {
                Method::HEAD
            } else {
                Method::GET
            };
            let mut next_req = http.request(method, next_url.clone());

            // CRITICAL: Only attach upstream Authorization header when staying on the original origin!
            if same_origin {
                if let Some(auth) = auth_header {
                    next_req = next_req.header(AUTHORIZATION, auth);
                }
            }
            if let Some(r) = range_header {
                next_req = next_req.header(RANGE, r);
            }

            current_url = next_url;
            resp = next_req.send().await.map_err(|e| {
                NeoHubError::Upstream(format!("redirect hop failed for {current_url}: {e}"))
            })?;
        }

        Err(NeoHubError::Upstream(format!(
            "exceeded {MAX_REDIRECTS} redirects for {initial_url}"
        )))
    }
}

fn capture_meta_headers(headers: &HeaderMap, meta: &mut ResolvedUpstreamMeta) {
    if meta.commit_oid.is_none() {
        if let Some(v) = header_str(headers, "x-repo-commit") {
            meta.commit_oid = Some(v.to_ascii_lowercase());
        }
    }
    if meta.linked_etag.is_none() {
        if let Some(v) = header_str(headers, "x-linked-etag") {
            meta.linked_etag = Some(strip_quotes(v));
        }
    }
    if meta.linked_size.is_none() {
        if let Some(v) = header_str(headers, "x-linked-size") {
            if let Ok(n) = v.parse::<u64>() {
                meta.linked_size = Some(n);
            }
        }
    }
    if let Some(v) = headers.get(ETAG).and_then(|v| v.to_str().ok()) {
        meta.etag = Some(strip_quotes(v));
    }
    if let Some(v) = headers.get(CONTENT_LENGTH).and_then(|v| v.to_str().ok()) {
        if let Ok(n) = v.parse::<u64>() {
            meta.content_length = Some(n);
        }
    }
    if let Some(v) = header_str(headers, "content-type") {
        meta.content_type = Some(v.to_string());
    }
    if let Some(v) = header_str(headers, "content-range") {
        meta.content_range = Some(v.to_string());
    }
}

fn header_str<'a>(headers: &'a HeaderMap, name: &str) -> Option<&'a str> {
    headers
        .get(name)
        .and_then(|v: &HeaderValue| v.to_str().ok())
}

pub fn strip_quotes(s: &str) -> String {
    s.trim()
        .trim_start_matches("W/")
        .trim_matches('"')
        .to_string()
}

/// Format an ETag strictly wrapped in double quotes per RFC 9110 and huggingface_hub expectations.
pub fn quote_etag(etag: &str) -> String {
    let clean = strip_quotes(etag);
    format!("\"{clean}\"")
}

/// Validate or deterministically derive a 40-char lowercase hex commit OID.
pub fn normalize_commit_oid(candidate: Option<&str>, fallback_seed: &str) -> String {
    if let Some(c) = candidate {
        let trimmed = c.trim().to_ascii_lowercase();
        if trimmed.len() == 40 && trimmed.bytes().all(|b| b.is_ascii_hexdigit()) {
            return trimmed;
        }
    }
    use sha2::{Digest, Sha256};
    let hash = hex::encode(Sha256::digest(fallback_seed.as_bytes()));
    hash[..40].to_string()
}

/// Extract the `rel="next"` URL from an RFC 8288 `Link` response header, if present.
fn parse_next_link(headers: &HeaderMap) -> Option<String> {
    let raw = headers.get(reqwest::header::LINK)?.to_str().ok()?;
    for part in raw.split(',') {
        let mut segments = part.split(';');
        let Some(target) = segments.next() else {
            continue;
        };
        let target = target.trim();
        let Some(url) = target.strip_prefix('<').and_then(|s| s.strip_suffix('>')) else {
            continue;
        };
        let is_next = segments.any(|param| {
            let param = param.trim();
            param.eq_ignore_ascii_case("rel=next") || param.eq_ignore_ascii_case("rel=\"next\"")
        });
        if is_next && !url.is_empty() {
            return Some(url.to_string());
        }
    }
    None
}

/// Only follow pagination links that stay on the same origin as the initial request so we
/// never leak the upstream Authorization header to a foreign host.
fn same_origin(base: &str, candidate: &str) -> bool {
    let (Ok(base), Ok(candidate)) = (Url::parse(base), Url::parse(candidate)) else {
        return false;
    };
    base.scheme().eq_ignore_ascii_case(candidate.scheme())
        && base.host_str() == candidate.host_str()
        && base.port_or_known_default() == candidate.port_or_known_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_rel_next_link_header() {
        let mut headers = HeaderMap::new();
        headers.insert(
            reqwest::header::LINK,
            HeaderValue::from_static(
                "<https://huggingface.co/api/models/a/b/tree/main?expand=true&recursive=true&limit=50&cursor=abc%3D%3D>; rel=\"next\"",
            ),
        );
        assert_eq!(
            parse_next_link(&headers).as_deref(),
            Some("https://huggingface.co/api/models/a/b/tree/main?expand=true&recursive=true&limit=50&cursor=abc%3D%3D")
        );
    }

    #[test]
    fn ignores_link_headers_without_next_relation() {
        let mut headers = HeaderMap::new();
        headers.insert(
            reqwest::header::LINK,
            HeaderValue::from_static(
                "<https://huggingface.co/api/models/a/b/tree/main?cursor=x>; rel=\"prev\"",
            ),
        );
        assert!(parse_next_link(&headers).is_none());
        let empty = HeaderMap::new();
        assert!(parse_next_link(&empty).is_none());
    }

    #[test]
    fn handles_unquoted_rel_and_multiple_links() {
        let mut headers = HeaderMap::new();
        headers.insert(
            reqwest::header::LINK,
            HeaderValue::from_static(
                "<https://example.test/api/tree?cursor=p>; rel=prev, <https://example.test/api/tree?cursor=n>; rel=next",
            ),
        );
        assert_eq!(
            parse_next_link(&headers).as_deref(),
            Some("https://example.test/api/tree?cursor=n")
        );
    }

    #[test]
    fn same_origin_rejects_cross_host_and_scheme() {
        let base = "https://huggingface.co/api/models/a/b/tree/main?recursive=true&expand=true";
        assert!(same_origin(
            base,
            "https://huggingface.co/api/models/a/b/tree/main?cursor=abc"
        ));
        assert!(!same_origin(
            base,
            "https://evil.example/api/models/a/b/tree/main?cursor=abc"
        ));
        assert!(!same_origin(
            base,
            "http://huggingface.co/api/models/a/b/tree/main"
        ));
        assert!(!same_origin(base, "not a url"));
    }
}
