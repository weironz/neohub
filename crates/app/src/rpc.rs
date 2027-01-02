use dioxus::prelude::*;
use neohub_types::{
    AuditEvent, CreateSyncJobRequest, DashboardStatsDto, Project, RepoKind, Repository, SyncJob,
    Upstream, UpstreamProbeResult,
};
use serde::{Deserialize, Serialize};
#[cfg(feature = "server")]
use uuid::Uuid;

/// Metadata parsed from the YAML front-matter block of a model card README.md.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModelCardMeta {
    #[serde(default)]
    pub license: Option<String>,
    #[serde(default)]
    pub pipeline_tag: Option<String>,
    #[serde(default)]
    pub library_name: Option<String>,
    #[serde(default)]
    pub tags: Vec<String>,
    #[serde(default)]
    pub base_model: Option<String>,
}

/// One branch / tag revision of a repository for the revision selector.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RevisionDto {
    pub ref_name: String,
    pub commit_oid: String,
    pub updated_at: String,
}

/// Commit summary (author, message, oid, timestamp) of the currently selected revision.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CommitDto {
    pub author: String,
    pub message: String,
    pub oid: String,
    pub updated_at: String,
}

#[cfg(feature = "server")]
#[derive(Clone)]
pub struct UiContext {
    pub state: neohub_hf_api::HfAppState,
}

#[cfg(feature = "server")]
static UI_CTX: std::sync::OnceLock<UiContext> = std::sync::OnceLock::new();

#[cfg(feature = "server")]
pub fn init_ui_context(ctx: UiContext) {
    let _ = UI_CTX.set(ctx);
}

#[cfg(feature = "server")]
pub(crate) fn get_ctx() -> Result<&'static UiContext, ServerFnError> {
    UI_CTX
        .get()
        .ok_or_else(|| ServerFnError::new("missing NeoHub UI server context"))
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RepoDetailDto {
    pub repo: Repository,
    pub files: Vec<RepoFileDto>,
    pub readme_html: Option<String>,
    pub commit_oid: Option<String>,
    #[serde(default)]
    pub card_meta: ModelCardMeta,
    #[serde(default)]
    pub revisions: Vec<RevisionDto>,
    #[serde(default)]
    pub commit: Option<CommitDto>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RepoFileDto {
    pub file_path: String,
    pub size_bytes: i64,
    pub sha256: String,
    pub is_lfs: bool,
    pub ready: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CreateUpstreamInput {
    pub name: String,
    pub kind: String,
    pub endpoint_url: String,
    pub priority: i32,
    pub is_enabled: bool,
    pub auth_token: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct AuthSessionDto {
    pub authenticated: bool,
    pub username: Option<String>,
    pub is_admin: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LoginInput {
    pub mode: String,
    pub username: String,
    pub password: String,
    pub token: String,
}

#[get("/api/ui/auth/me")]
pub async fn fetch_auth_session() -> Result<AuthSessionDto, ServerFnError> {
    #[cfg(feature = "server")]
    {
        let ctx = get_ctx()?;
        let headers = dioxus::fullstack::FullstackContext::current()
            .map(|fc| fc.parts_mut().headers.clone())
            .unwrap_or_default();
        match crate::web_auth::verify_session_or_admin(&ctx.state, &headers).await {
            Some(id) => Ok(AuthSessionDto {
                authenticated: true,
                username: Some(id.username),
                is_admin: id.is_admin,
            }),
            None => Ok(AuthSessionDto {
                authenticated: false,
                username: None,
                is_admin: false,
            }),
        }
    }
    #[cfg(not(feature = "server"))]
    {
        unreachable!()
    }
}

#[post("/api/ui/auth/login")]
pub async fn login_rpc(input: LoginInput) -> Result<AuthSessionDto, ServerFnError> {
    #[cfg(feature = "server")]
    {
        let ctx = get_ctx()?;
        let id = crate::web_auth::authenticate_login(
            &ctx.state,
            &input.mode,
            &input.username,
            &input.password,
            &input.token,
        )
        .await
        .map_err(ServerFnError::new)?;

        if let Some(fc) = dioxus::fullstack::FullstackContext::current() {
            let secure = {
                let parts = fc.parts_mut();
                crate::web_auth::is_https_request(&parts.headers)
            };
            let cookie =
                crate::web_auth::sign_session_cookie(&ctx.state, &id.username, id.is_admin, secure);
            if let Ok(hv) = axum::http::HeaderValue::from_str(&cookie) {
                fc.add_response_header(axum::http::header::SET_COOKIE, hv);
            }
        }

        Ok(AuthSessionDto {
            authenticated: true,
            username: Some(id.username),
            is_admin: id.is_admin,
        })
    }
    #[cfg(not(feature = "server"))]
    {
        unreachable!()
    }
}

#[post("/api/ui/auth/logout")]
pub async fn logout_rpc() -> Result<(), ServerFnError> {
    #[cfg(feature = "server")]
    {
        if let Some(fc) = dioxus::fullstack::FullstackContext::current() {
            let secure = {
                let parts = fc.parts_mut();
                crate::web_auth::is_https_request(&parts.headers)
            };
            let cookie = crate::web_auth::clear_session_cookie(secure);
            if let Ok(hv) = axum::http::HeaderValue::from_str(&cookie) {
                fc.add_response_header(axum::http::header::SET_COOKIE, hv);
            }
        }
        Ok(())
    }
    #[cfg(not(feature = "server"))]
    {
        unreachable!()
    }
}

#[get("/api/ui/dashboard")]
pub async fn fetch_dashboard() -> Result<DashboardStatsDto, ServerFnError> {
    #[cfg(feature = "server")]
    {
        let ctx = get_ctx()?;
        crate::admin_api::build_dashboard_stats(&ctx.state)
            .await
            .map_err(|e| ServerFnError::new(e.to_string()))
    }
    #[cfg(not(feature = "server"))]
    {
        unreachable!()
    }
}

#[get("/api/ui/repos?kind&search")]
pub async fn fetch_repos(
    kind: Option<String>,
    search: Option<String>,
) -> Result<Vec<Repository>, ServerFnError> {
    #[cfg(feature = "server")]
    {
        use std::str::FromStr;
        let ctx = get_ctx()?;
        let repo_kind = kind
            .as_deref()
            .filter(|s| !s.is_empty() && *s != "all")
            .and_then(|s| RepoKind::from_str(s).ok());
        ctx.state
            .db
            .repos()
            .list(repo_kind, search.as_deref(), 100)
            .await
            .map_err(|e| ServerFnError::new(e.to_string()))
    }
    #[cfg(not(feature = "server"))]
    {
        unreachable!()
    }
}

#[get("/api/ui/repo-detail?repo_type&ns&repo&revision")]
pub async fn fetch_repo_detail(
    repo_type: String,
    ns: String,
    repo: String,
    revision: Option<String>,
) -> Result<RepoDetailDto, ServerFnError> {
    #[cfg(feature = "server")]
    {
        use std::str::FromStr;
        let ctx = get_ctx()?;
        let kind = RepoKind::from_str(&repo_type).unwrap_or(RepoKind::Model);
        let r = ctx
            .state
            .db
            .repos()
            .get_by_ns_name(&ns, kind, &repo)
            .await
            .map_err(|e| ServerFnError::new(e.to_string()))?
            .ok_or_else(|| ServerFnError::new("repository not found"))?;

        // Revisions list: default branch first, then whatever order the store returned.
        let mut raw_revs = ctx
            .state
            .db
            .repos()
            .list_revisions(r.id)
            .await
            .unwrap_or_default();
        if let Some(pos) = raw_revs
            .iter()
            .position(|rv| rv.ref_name == r.default_branch)
        {
            if pos > 0 {
                let d = raw_revs.remove(pos);
                raw_revs.insert(0, d);
            }
        }
        let revisions: Vec<RevisionDto> = raw_revs
            .iter()
            .map(|rv| RevisionDto {
                ref_name: rv.ref_name.clone(),
                commit_oid: rv.commit_oid.clone(),
                updated_at: neohub_types::format_ts_utc(rv.updated_at),
            })
            .collect();

        let selected = revision.as_deref().map(str::trim).filter(|s| !s.is_empty());
        let target_ref = selected.unwrap_or(r.default_branch.as_str());
        let rev = ctx
            .state
            .db
            .repos()
            .get_revision(r.id, target_ref)
            .await
            .map_err(|e| ServerFnError::new(e.to_string()))?;
        if rev.is_none() && selected.is_some() {
            return Err(ServerFnError::new(format!(
                "revision '{target_ref}' not found"
            )));
        }
        let (commit_oid, commit, entries) = match rev {
            Some(rv) => {
                let commit = CommitDto {
                    author: rv
                        .author_name
                        .clone()
                        .filter(|s| !s.trim().is_empty())
                        .unwrap_or_else(|| "neohub".to_string()),
                    message: rv.commit_message.clone().unwrap_or_default(),
                    oid: rv.commit_oid.clone(),
                    updated_at: neohub_types::format_ts_utc(rv.updated_at),
                };
                let entries = ctx
                    .state
                    .db
                    .repos()
                    .list_tree_entries(rv.id)
                    .await
                    .unwrap_or_default();
                (Some(rv.commit_oid), Some(commit), entries)
            }
            None => (None, None, vec![]),
        };
        let mut readme_html = None;
        let mut card_meta = ModelCardMeta::default();
        let mut files = Vec::with_capacity(entries.len());
        for e in entries {
            let ready = e.storage_state == Some(neohub_types::BlobState::Ready);
            if ready && e.file_path.eq_ignore_ascii_case("README.md") && readme_html.is_none() {
                if let Ok(bytes) =
                    neohub_storage::read_small_blob(&ctx.state.cas, &e.blob_sha256, 512 * 1024)
                        .await
                {
                    let md = String::from_utf8_lossy(&bytes);
                    card_meta = parse_card_meta(&md);
                    readme_html = Some(render_markdown_safe(&md));
                }
            }
            files.push(RepoFileDto {
                file_path: e.file_path,
                size_bytes: e.size_bytes,
                sha256: e.blob_sha256,
                is_lfs: e.is_lfs,
                ready,
            });
        }
        Ok(RepoDetailDto {
            repo: r,
            files,
            readme_html,
            commit_oid,
            card_meta,
            revisions,
            commit,
        })
    }
    #[cfg(not(feature = "server"))]
    {
        let _ = (repo_type, ns, repo, revision);
        unreachable!()
    }
}

/// Strip a UTF-8 BOM and return the raw YAML front-matter block (without the
/// `---` delimiters) when a complete `---` ... `---`/`...` block exists at the
/// top of the document. Returns `None` for missing or unterminated blocks.
#[allow(dead_code)]
pub(crate) fn front_matter_block(md: &str) -> Option<&str> {
    let s = md.strip_prefix('\u{feff}').unwrap_or(md);
    let first_nl = s.find('\n')?;
    if s[..first_nl].trim_end_matches('\r').trim() != "---" {
        return None;
    }
    let rest_start = first_nl + 1;
    let mut offset = rest_start;
    for line in s[rest_start..].split_inclusive('\n') {
        let trimmed = line.trim_end_matches('\n').trim_end_matches('\r').trim();
        if trimmed == "---" || trimmed == "..." {
            return Some(&s[rest_start..offset]);
        }
        offset += line.len();
    }
    None
}

#[allow(dead_code)]
fn unquote_yaml(s: &str) -> String {
    let s = s.trim();
    let b = s.as_bytes();
    if b.len() >= 2
        && ((b[0] == b'"' && b[b.len() - 1] == b'"') || (b[0] == b'\'' && b[b.len() - 1] == b'\''))
    {
        s[1..s.len() - 1].to_string()
    } else {
        s.to_string()
    }
}

/// Parse a scalar or inline YAML flow list (`[a, b]`) into a list of values.
#[allow(dead_code)]
fn parse_yaml_value_list(value: &str) -> Vec<String> {
    let v = value.trim();
    if let Some(inner) = v.strip_prefix('[').and_then(|x| x.strip_suffix(']')) {
        inner
            .split(',')
            .map(|p| unquote_yaml(p.trim()))
            .filter(|s| !s.is_empty())
            .collect()
    } else {
        let one = unquote_yaml(v);
        if one.is_empty() {
            vec![]
        } else {
            vec![one]
        }
    }
}

/// Parse the YAML front-matter of a model card README into typed metadata.
/// Handles `key: value`, block lists (`tags:` followed by `- item`), inline
/// lists (`[a, b]`), quoted scalars, UTF-8 BOM and CRLF line endings.
#[allow(dead_code)]
pub(crate) fn parse_card_meta(md: &str) -> ModelCardMeta {
    let mut meta = ModelCardMeta::default();
    let Some(block) = front_matter_block(md) else {
        return meta;
    };
    let mut in_tags = false;
    let mut in_base_model = false;
    for raw in block.lines() {
        let line = raw.trim_end_matches('\r');
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        if let Some(rest) = trimmed.strip_prefix('-') {
            let val = unquote_yaml(rest.trim());
            if val.is_empty() {
                continue;
            }
            if in_tags {
                meta.tags.push(val);
            } else if in_base_model && meta.base_model.is_none() {
                meta.base_model = Some(val);
            }
            continue;
        }
        // Only top-level (unindented) keys are interpreted; nested mappings are ignored.
        if line.len() != line.trim_start().len() {
            continue;
        }
        let Some((key, value)) = trimmed.split_once(':') else {
            continue;
        };
        let key = key.trim();
        let value = value.trim();
        in_tags = false;
        in_base_model = false;
        match key {
            "tags" | "tag" => {
                if value.is_empty() {
                    in_tags = true;
                } else {
                    meta.tags.extend(parse_yaml_value_list(value));
                }
            }
            "base_model" => {
                if value.is_empty() {
                    in_base_model = true;
                } else {
                    let items = parse_yaml_value_list(value);
                    if let Some(first) = items.into_iter().next() {
                        meta.base_model = Some(first);
                    }
                }
            }
            "license" => {
                let v = unquote_yaml(value);
                if !v.is_empty() {
                    meta.license = Some(v);
                }
            }
            "pipeline_tag" => {
                let v = unquote_yaml(value);
                if !v.is_empty() {
                    meta.pipeline_tag = Some(v);
                }
            }
            "library_name" => {
                let v = unquote_yaml(value);
                if !v.is_empty() {
                    meta.library_name = Some(v);
                }
            }
            _ => {}
        }
    }
    meta
}

/// Validate a namespace / repository identifier: non-empty, ASCII
/// `[A-Za-z0-9][A-Za-z0-9._-]*`, and never containing `..`.
pub(crate) fn validate_identifier(s: &str) -> Result<(), &'static str> {
    let s = s.trim();
    if s.is_empty() {
        return Err("must not be empty");
    }
    if s.contains("..") {
        return Err("must not contain '..'");
    }
    let mut chars = s.chars();
    let first = chars.next().unwrap_or('\0');
    if !first.is_ascii_alphanumeric() {
        return Err("must start with an ASCII letter or digit");
    }
    if !chars.all(|c| c.is_ascii_alphanumeric() || c == '.' || c == '_' || c == '-') {
        return Err("may only contain ASCII letters, digits, '.', '_' and '-'");
    }
    Ok(())
}

/// Parse the UI repo-type value; the create-model UI only supports model/dataset.
pub(crate) fn parse_ui_repo_kind(s: &str) -> Result<RepoKind, String> {
    match s.trim().to_ascii_lowercase().as_str() {
        "model" | "models" => Ok(RepoKind::Model),
        "dataset" | "datasets" => Ok(RepoKind::Dataset),
        other => Err(format!("unsupported repo type: {other}")),
    }
}

#[cfg(feature = "server")]
fn ui_commit_oid(seed: &str) -> String {
    use sha2::{Digest, Sha256};
    let digest = hex::encode(Sha256::digest(seed.as_bytes()));
    digest[..40].to_string()
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CreateRepoUiInput {
    pub project: String,
    pub name: String,
    pub repo_type: String,
    pub visibility: String,
}

/// Create a hosted repository from the UI "Create Model" form.
#[post("/api/ui/repo-create")]
pub async fn create_repo_rpc(input: CreateRepoUiInput) -> Result<Repository, ServerFnError> {
    #[cfg(feature = "server")]
    {
        use std::str::FromStr;
        let ctx = get_ctx()?;
        let project_name = input.project.trim();
        let repo_name = input.name.trim();
        validate_identifier(project_name)
            .map_err(|e| ServerFnError::new(format!("namespace {e}")))?;
        validate_identifier(repo_name).map_err(|e| ServerFnError::new(format!("name {e}")))?;
        let kind = parse_ui_repo_kind(&input.repo_type).map_err(ServerFnError::new)?;
        let visibility = neohub_types::ProjectVisibility::from_str(input.visibility.trim())
            .map_err(ServerFnError::new)?;
        let is_private = matches!(visibility, neohub_types::ProjectVisibility::Private);

        let project = ctx
            .state
            .db
            .projects()
            .create_or_get(
                project_name,
                project_name,
                visibility,
                neohub_types::ProjectKind::Hosted,
                None,
            )
            .await
            .map_err(|e| ServerFnError::new(e.to_string()))?;

        if ctx
            .state
            .db
            .repos()
            .get_by_project_and_name(project.id, kind, repo_name)
            .await
            .map_err(|e| ServerFnError::new(e.to_string()))?
            .is_some()
        {
            return Err(ServerFnError::new(format!(
                "{} '{}' already exists in namespace '{}'",
                kind.as_db_str(),
                repo_name,
                project.name
            )));
        }

        let repo = ctx
            .state
            .db
            .repos()
            .create_or_get(
                project.id,
                repo_name,
                kind,
                neohub_types::SyncMode::Hosted,
                None,
                None,
                is_private,
            )
            .await
            .map_err(|e| ServerFnError::new(e.to_string()))?;

        let actor = current_actor_username(&ctx).await;
        let init_oid = ui_commit_oid(&format!(
            "init:{}:{}",
            repo.id,
            chrono::Utc::now().timestamp_nanos_opt().unwrap_or(0)
        ));
        let default_branch = if repo.default_branch.trim().is_empty() {
            "main".to_string()
        } else {
            repo.default_branch.clone()
        };
        if let Err(e) = ctx
            .state
            .db
            .repos()
            .upsert_revision(
                repo.id,
                &default_branch,
                &init_oid,
                None,
                Some("Initial commit"),
                Some(actor.as_str()),
                true,
            )
            .await
        {
            tracing::warn!(repo = %format!("{}/{}", project.name, repo_name), error = %e, "initial revision creation failed");
        }

        let _ = ctx
            .state
            .db
            .audit()
            .record(neohub_db::repos::audit::NewAuditEvent {
                action: "repo.create".to_string(),
                project_name: Some(project.name.clone()),
                repo_name: Some(repo_name.to_string()),
                revision_ref: Some(default_branch),
                status_code: 200,
                detail: serde_json::json!({
                    "repo_type": kind.as_db_str(),
                    "private": is_private,
                    "source": "ui"
                }),
                ..Default::default()
            })
            .await;

        Ok(repo)
    }
    #[cfg(not(feature = "server"))]
    {
        let _ = input;
        unreachable!()
    }
}

/// Delete a repository (and all its files/revisions) from the UI.
#[post("/api/ui/repo-delete")]
pub async fn delete_repo_rpc(
    repo_type: String,
    ns: String,
    repo: String,
) -> Result<(), ServerFnError> {
    #[cfg(feature = "server")]
    {
        use std::str::FromStr;
        let ctx = get_ctx()?;
        let kind = RepoKind::from_str(&repo_type).unwrap_or(RepoKind::Model);
        let r = ctx
            .state
            .db
            .repos()
            .get_by_ns_name(&ns, kind, &repo)
            .await
            .map_err(|e| ServerFnError::new(e.to_string()))?
            .ok_or_else(|| ServerFnError::new(format!("repository not found: {ns}/{repo}")))?;
        let actor = current_actor_username(&ctx).await;
        let deleted = ctx
            .state
            .db
            .repos()
            .delete_repo(r.id)
            .await
            .map_err(|e| ServerFnError::new(e.to_string()))?;
        if !deleted {
            return Err(ServerFnError::new("repository delete failed"));
        }
        let _ = ctx
            .state
            .db
            .audit()
            .record(neohub_db::repos::audit::NewAuditEvent {
                action: "repo.delete".to_string(),
                project_name: Some(r.project_name.clone()),
                repo_name: Some(r.name.clone()),
                status_code: 200,
                detail: serde_json::json!({
                    "repo_type": kind.as_db_str(),
                    "actor": actor
                }),
                ..Default::default()
            })
            .await;
        Ok(())
    }
    #[cfg(not(feature = "server"))]
    {
        let _ = (repo_type, ns, repo);
        unreachable!()
    }
}

/// Strip an optional YAML front-matter block (`---` ... `---`) at the top of a
/// Hugging Face `README.md` model card, which otherwise renders as stray prose
/// and bullets in the Model Intro tab.
#[cfg(feature = "server")]
fn strip_front_matter(md: &str) -> &str {
    let s = md.strip_prefix('\u{feff}').unwrap_or(md);
    let Some(first_nl) = s.find('\n') else {
        return md;
    };
    if s[..first_nl].trim_end_matches('\r').trim() != "---" {
        return md;
    }
    let rest_start = first_nl + 1;
    let mut offset = rest_start;
    for line in s[rest_start..].split_inclusive('\n') {
        let trimmed = line.trim_end_matches('\n').trim_end_matches('\r').trim();
        if trimmed == "---" || trimmed == "..." {
            return &s[offset + line.len()..];
        }
        offset += line.len();
    }
    md
}

#[cfg(feature = "server")]
fn render_markdown_safe(md: &str) -> String {
    use pulldown_cmark::{html, Options, Parser};
    let md = strip_front_matter(md);
    let mut opts = Options::empty();
    opts.insert(Options::ENABLE_TABLES);
    opts.insert(Options::ENABLE_STRIKETHROUGH);
    let parser = Parser::new_ext(md, opts);
    let mut rendered = String::new();
    html::push_html(&mut rendered, parser);

    // Sanitize with ammonia. Rationale:
    // - The default builder keeps a strict tag whitelist (p/em/strong/code/pre/
    //   blockquote/ul/ol/li/a/img/h1-h6/table/thead/tbody/tr/th/td/br/hr/span, ...)
    //   and drops script/iframe/object/embed/form entirely.
    // - The default attribute whitelist contains no event handlers (onerror,
    //   onclick, ...) and no `style`, so CSS-based or JS-based payloads cannot
    //   survive sanitization.
    // - `url_schemes` is pinned explicitly to http/https/mailto so that
    //   `javascript:` / `data:` / `vbscript:` URLs are rejected.
    // - `link_rel` forces `rel="noopener noreferrer"` on every surviving anchor
    //   to prevent reverse-tabnabbing.
    let mut cleaner = ammonia::Builder::default();
    cleaner.url_schemes(["http", "https", "mailto"].into_iter().collect());
    cleaner.link_rel(Some("noopener noreferrer"));
    cleaner.clean(&rendered).to_string()
}

#[post("/api/ui/repo-pin")]
pub async fn toggle_repo_pin(repo_id: String, pinned: bool) -> Result<(), ServerFnError> {
    #[cfg(feature = "server")]
    {
        let ctx = get_ctx()?;
        let id = Uuid::parse_str(&repo_id).map_err(|e| ServerFnError::new(e.to_string()))?;
        ctx.state
            .db
            .repos()
            .set_pinned(id, pinned)
            .await
            .map_err(|e| ServerFnError::new(e.to_string()))
    }
    #[cfg(not(feature = "server"))]
    {
        unreachable!()
    }
}

#[get("/api/ui/sync-jobs")]
pub async fn fetch_sync_jobs() -> Result<Vec<SyncJob>, ServerFnError> {
    #[cfg(feature = "server")]
    {
        let ctx = get_ctx()?;
        ctx.state
            .db
            .sync_jobs()
            .list(100)
            .await
            .map_err(|e| ServerFnError::new(e.to_string()))
    }
    #[cfg(not(feature = "server"))]
    {
        unreachable!()
    }
}

#[post("/api/ui/prewarm")]
pub async fn trigger_prewarm(req: CreateSyncJobRequest) -> Result<SyncJob, ServerFnError> {
    #[cfg(feature = "server")]
    {
        let ctx = get_ctx()?;
        let payload = neohub_types::SyncJobPayload {
            namespace: Some(req.namespace),
            repo: Some(req.repo),
            repo_type: Some(req.repo_type),
            allow_patterns: req.allow_patterns,
            ignore_patterns: req.ignore_patterns,
            pin: req.pin,
            source_upstream: req.source_upstream,
            target_upstream: req.target_upstream,
            bundle_path: req.bundle_path,
            target_project: None,
            bandwidth_kbps: None,
            is_overwrite: None,
        };
        ctx.state
            .db
            .sync_jobs()
            .create(
                req.job_type,
                None,
                Some(&req.revision),
                &payload,
                req.priority,
            )
            .await
            .map_err(|e| ServerFnError::new(e.to_string()))
    }
    #[cfg(not(feature = "server"))]
    {
        unreachable!()
    }
}

#[post("/api/ui/sync-job-cancel")]
pub async fn cancel_sync_job(job_id: String) -> Result<bool, ServerFnError> {
    #[cfg(feature = "server")]
    {
        let ctx = get_ctx()?;
        let id = Uuid::parse_str(&job_id).map_err(|e| ServerFnError::new(e.to_string()))?;
        ctx.state
            .db
            .sync_jobs()
            .cancel(id)
            .await
            .map_err(|e| ServerFnError::new(e.to_string()))
    }
    #[cfg(not(feature = "server"))]
    {
        unreachable!()
    }
}

#[post("/api/ui/sync-job-retry")]
pub async fn retry_sync_job(job_id: String) -> Result<bool, ServerFnError> {
    #[cfg(feature = "server")]
    {
        let ctx = get_ctx()?;
        let id = Uuid::parse_str(&job_id).map_err(|e| ServerFnError::new(e.to_string()))?;
        ctx.state
            .db
            .sync_jobs()
            .retry(id)
            .await
            .map_err(|e| ServerFnError::new(e.to_string()))
    }
    #[cfg(not(feature = "server"))]
    {
        unreachable!()
    }
}

#[get("/api/ui/upstreams")]
pub async fn fetch_upstreams() -> Result<Vec<Upstream>, ServerFnError> {
    #[cfg(feature = "server")]
    {
        let ctx = get_ctx()?;
        ctx.state
            .db
            .upstreams()
            .list_all()
            .await
            .map_err(|e| ServerFnError::new(e.to_string()))
    }
    #[cfg(not(feature = "server"))]
    {
        unreachable!()
    }
}

#[post("/api/ui/upstreams")]
pub async fn save_upstream(input: CreateUpstreamInput) -> Result<Upstream, ServerFnError> {
    #[cfg(feature = "server")]
    {
        use std::str::FromStr;
        let ctx = get_ctx()?;
        let kind = neohub_types::UpstreamKind::from_str(&input.kind)
            .unwrap_or(neohub_types::UpstreamKind::HuggingFace);
        let encrypted_token = match input.auth_token.as_deref().filter(|s| !s.is_empty()) {
            Some(plain) => Some(
                ctx.state
                    .encrypt_upstream_token(plain)
                    .map_err(|e| ServerFnError::new(e.to_string()))?,
            ),
            None => None,
        };
        ctx.state
            .db
            .upstreams()
            .upsert(
                &input.name,
                kind,
                &input.endpoint_url,
                encrypted_token.as_deref(),
                input.priority,
                input.is_enabled,
                16,
            )
            .await
            .map_err(|e| ServerFnError::new(e.to_string()))
    }
    #[cfg(not(feature = "server"))]
    {
        unreachable!()
    }
}

#[post("/api/ui/upstream-probe")]
pub async fn probe_upstream(id: String) -> Result<UpstreamProbeResult, ServerFnError> {
    #[cfg(feature = "server")]
    {
        let ctx = get_ctx()?;
        let uid = Uuid::parse_str(&id).map_err(|e| ServerFnError::new(e.to_string()))?;
        let up = ctx
            .state
            .db
            .upstreams()
            .get_by_id(uid)
            .await
            .map_err(|e| ServerFnError::new(e.to_string()))?
            .ok_or_else(|| ServerFnError::new("upstream not found"))?;
        let start = std::time::Instant::now();
        let client = reqwest::Client::builder()
            .timeout(std::time::Duration::from_secs(5))
            .build()
            .map_err(|e| ServerFnError::new(e.to_string()))?;
        let res = client.get(&up.endpoint_url).send().await;
        let latency_ms = start.elapsed().as_millis() as u64;
        let (healthy, status_code, error) = match res {
            Ok(r) => (r.status().as_u16() < 500, Some(r.status().as_u16()), None),
            Err(e) => (false, None, Some(e.to_string())),
        };
        let health = if healthy {
            neohub_types::UpstreamHealth::Healthy
        } else {
            neohub_types::UpstreamHealth::Down
        };
        let _ = ctx.state.db.upstreams().set_health(uid, health).await;
        Ok(UpstreamProbeResult {
            name: up.name,
            endpoint_url: up.endpoint_url,
            healthy,
            latency_ms,
            status_code,
            error,
        })
    }
    #[cfg(not(feature = "server"))]
    {
        unreachable!()
    }
}

#[get("/api/ui/projects")]
pub async fn fetch_projects() -> Result<Vec<Project>, ServerFnError> {
    #[cfg(feature = "server")]
    {
        let ctx = get_ctx()?;
        ctx.state
            .db
            .projects()
            .list_all()
            .await
            .map_err(|e| ServerFnError::new(e.to_string()))
    }
    #[cfg(not(feature = "server"))]
    {
        unreachable!()
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AuditPageDto {
    pub items: Vec<AuditEvent>,
    pub total: i64,
    pub page: i64,
    pub page_size: i64,
}

#[cfg(any(feature = "server", test))]
pub(crate) fn normalize_audit_page(page: Option<i64>, page_size: Option<i64>) -> (i64, i64) {
    (
        page.unwrap_or(1).max(1),
        page_size.unwrap_or(50).clamp(1, 200),
    )
}

#[get("/api/ui/audit?action&project&page&page_size")]
pub async fn fetch_audit_events(
    action: Option<String>,
    project: Option<String>,
    page: Option<i64>,
    page_size: Option<i64>,
) -> Result<AuditPageDto, ServerFnError> {
    #[cfg(feature = "server")]
    {
        let ctx = get_ctx()?;
        let (page, page_size) = normalize_audit_page(page, page_size);
        let (items, total) = ctx
            .state
            .db
            .audit()
            .list_page(action.as_deref(), project.as_deref(), page, page_size)
            .await
            .map_err(|e| ServerFnError::new(e.to_string()))?;
        Ok(AuditPageDto {
            items,
            total,
            page,
            page_size,
        })
    }
    #[cfg(not(feature = "server"))]
    {
        let _ = (action, project, page, page_size);
        unreachable!()
    }
}

#[cfg(test)]
mod audit_page_tests {
    use super::normalize_audit_page;

    #[test]
    fn audit_page_defaults_and_clamps() {
        assert_eq!(normalize_audit_page(None, None), (1, 50));
        assert_eq!(normalize_audit_page(Some(0), Some(0)), (1, 1));
        assert_eq!(normalize_audit_page(Some(-3), Some(999)), (1, 200));
        assert_eq!(normalize_audit_page(Some(4), Some(100)), (4, 100));
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TokenSummaryDto {
    pub id: String,
    pub name: String,
    pub token_prefix: String,
    pub is_admin: bool,
    pub public_proxy_read: bool,
    pub created_at: String,
}

#[get("/api/ui/tokens")]
pub async fn fetch_tokens() -> Result<Vec<TokenSummaryDto>, ServerFnError> {
    #[cfg(feature = "server")]
    {
        let ctx = get_ctx()?;
        let tokens = ctx
            .state
            .db
            .auth()
            .list_tokens()
            .await
            .map_err(|e| ServerFnError::new(e.to_string()))?;
        Ok(tokens
            .into_iter()
            .map(|t| TokenSummaryDto {
                id: t.id.to_string(),
                name: t.name,
                token_prefix: t.token_prefix,
                is_admin: t.scopes.is_admin,
                public_proxy_read: t.scopes.public_proxy_read,
                created_at: neohub_types::format_ts_utc(t.created_at),
            })
            .collect())
    }
    #[cfg(not(feature = "server"))]
    {
        unreachable!()
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CreateProjectInput {
    pub name: String,
    pub display_name: String,
    pub visibility: String,
    pub kind: String,
    pub quota_gb: Option<u64>,
}

#[post("/api/ui/project-create")]
pub async fn create_project_rpc(input: CreateProjectInput) -> Result<Project, ServerFnError> {
    #[cfg(feature = "server")]
    {
        use std::str::FromStr;
        let ctx = get_ctx()?;
        let name = input.name.trim();
        if name.is_empty() {
            return Err(ServerFnError::new("namespace cannot be empty"));
        }
        let vis = neohub_types::ProjectVisibility::from_str(&input.visibility)
            .unwrap_or(neohub_types::ProjectVisibility::Private);
        let kind = neohub_types::ProjectKind::from_str(&input.kind)
            .unwrap_or(neohub_types::ProjectKind::Hosted);
        let quota_bytes = input
            .quota_gb
            .map(|g| (g as i64).saturating_mul(1024 * 1024 * 1024));
        let display = if input.display_name.trim().is_empty() {
            name
        } else {
            input.display_name.trim()
        };
        ctx.state
            .db
            .projects()
            .create_or_get(name, display, vis, kind, quota_bytes)
            .await
            .map_err(|e| ServerFnError::new(e.to_string()))
    }
    #[cfg(not(feature = "server"))]
    {
        unreachable!()
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CreateTokenInput {
    pub name: String,
    pub ttl_hours: Option<u64>,
    pub is_admin: bool,
    pub public_proxy_read: bool,
    pub projects_spec: String,
}

#[post("/api/ui/token-create")]
pub async fn create_token_rpc(
    input: CreateTokenInput,
) -> Result<neohub_types::IssueTokenResponse, ServerFnError> {
    #[cfg(feature = "server")]
    {
        let ctx = get_ctx()?;
        let name = input.name.trim();
        if name.is_empty() {
            return Err(ServerFnError::new("token name cannot be empty"));
        }
        let mut projects = std::collections::BTreeMap::new();
        for part in input.projects_spec.split(';') {
            let trimmed = part.trim();
            if trimmed.is_empty() {
                continue;
            }
            if let Some((ns, perms_s)) = trimmed.split_once(':') {
                let perms: Vec<String> = perms_s
                    .split(',')
                    .map(|p| p.trim().to_ascii_lowercase())
                    .filter(|p| !p.is_empty())
                    .collect();
                if !ns.trim().is_empty() && !perms.is_empty() {
                    projects.insert(ns.trim().to_string(), perms);
                }
            }
        }
        let scopes = if input.is_admin {
            neohub_types::TokenScopes::admin()
        } else {
            neohub_types::TokenScopes {
                is_admin: false,
                public_proxy_read: input.public_proxy_read,
                global: vec![],
                projects,
            }
        };
        let tag = if input.is_admin { "a" } else { "w" };
        let (plaintext, prefix, sha256) = neohub_hf_api::auth::generate_token(tag);
        let expires_at = input
            .ttl_hours
            .filter(|&h| h > 0)
            .map(|h| chrono::Utc::now() + chrono::Duration::hours(h as i64));
        let rec = ctx
            .state
            .db
            .auth()
            .create_token(None, name, &prefix, &sha256, &scopes, expires_at)
            .await
            .map_err(|e| ServerFnError::new(e.to_string()))?;
        let _ = ctx
            .state
            .db
            .audit()
            .record(neohub_db::repos::audit::NewAuditEvent {
                actor_token_prefix: Some(prefix.clone()),
                action: "token.issue".to_string(),
                status_code: 201,
                detail: serde_json::json!({ "name": rec.name, "is_admin": input.is_admin }),
                ..Default::default()
            })
            .await;
        Ok(neohub_types::IssueTokenResponse {
            id: rec.id,
            name: rec.name,
            token_prefix: rec.token_prefix,
            token: plaintext,
            expires_at: rec.expires_at,
            created_at: rec.created_at,
        })
    }
    #[cfg(not(feature = "server"))]
    {
        unreachable!()
    }
}

#[post("/api/ui/token-revoke")]
pub async fn revoke_token_rpc(token_id: String) -> Result<bool, ServerFnError> {
    #[cfg(feature = "server")]
    {
        let ctx = get_ctx()?;
        let id = Uuid::parse_str(&token_id).map_err(|e| ServerFnError::new(e.to_string()))?;
        let ok = ctx
            .state
            .db
            .auth()
            .delete_token(id)
            .await
            .map_err(|e| ServerFnError::new(e.to_string()))?;
        if ok {
            let _ = ctx
                .state
                .db
                .audit()
                .record(neohub_db::repos::audit::NewAuditEvent {
                    action: "token.revoke".to_string(),
                    status_code: 200,
                    detail: serde_json::json!({ "token_id": id }),
                    ..Default::default()
                })
                .await;
        }
        Ok(ok)
    }
    #[cfg(not(feature = "server"))]
    {
        unreachable!()
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct UserSummaryDto {
    pub id: String,
    pub username: String,
    pub email: Option<String>,
    pub is_sys_admin: bool,
    pub is_active: bool,
    pub created_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CreateUserInput {
    pub username: String,
    pub email: Option<String>,
    pub password: String,
    pub is_sys_admin: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UpdateUserInput {
    pub id: String,
    pub email: Option<String>,
    pub is_sys_admin: bool,
    pub is_active: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ChangePasswordInput {
    pub current_password: String,
    pub new_password: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ResetPasswordInput {
    pub id: String,
    pub new_password: String,
}

#[cfg(feature = "server")]
async fn current_actor_username(ctx: &UiContext) -> String {
    let headers = dioxus::fullstack::FullstackContext::current()
        .map(|fc| fc.parts_mut().headers.clone())
        .unwrap_or_default();
    crate::web_auth::verify_session_or_admin(&ctx.state, &headers)
        .await
        .map(|id| id.username)
        .unwrap_or_else(|| "admin".to_string())
}

#[get("/api/ui/users")]
pub async fn fetch_users() -> Result<Vec<UserSummaryDto>, ServerFnError> {
    #[cfg(feature = "server")]
    {
        let ctx = get_ctx()?;
        let users = ctx
            .state
            .db
            .auth()
            .list_users()
            .await
            .map_err(|e| ServerFnError::new(e.to_string()))?;
        Ok(users
            .into_iter()
            .map(|u| UserSummaryDto {
                id: u.id.to_string(),
                username: u.username,
                email: u.email,
                is_sys_admin: u.is_sys_admin,
                is_active: u.is_active,
                created_at: neohub_types::format_ts_utc(u.created_at),
            })
            .collect())
    }
    #[cfg(not(feature = "server"))]
    {
        unreachable!()
    }
}

#[post("/api/ui/user-create")]
pub async fn create_user_rpc(input: CreateUserInput) -> Result<UserSummaryDto, ServerFnError> {
    #[cfg(feature = "server")]
    {
        let ctx = get_ctx()?;
        let actor = current_actor_username(ctx).await;
        let u = crate::web_auth::create_managed_user(
            &ctx.state,
            &actor,
            &input.username,
            input.email.as_deref(),
            &input.password,
            input.is_sys_admin,
        )
        .await
        .map_err(ServerFnError::new)?;
        Ok(UserSummaryDto {
            id: u.id.to_string(),
            username: u.username,
            email: u.email,
            is_sys_admin: u.is_sys_admin,
            is_active: u.is_active,
            created_at: neohub_types::format_ts_utc(u.created_at),
        })
    }
    #[cfg(not(feature = "server"))]
    {
        unreachable!()
    }
}

#[post("/api/ui/user-update")]
pub async fn update_user_rpc(input: UpdateUserInput) -> Result<UserSummaryDto, ServerFnError> {
    #[cfg(feature = "server")]
    {
        let ctx = get_ctx()?;
        let actor = current_actor_username(ctx).await;
        let id = Uuid::parse_str(&input.id).map_err(|e| ServerFnError::new(e.to_string()))?;
        let u = crate::web_auth::update_managed_user(
            &ctx.state,
            &actor,
            id,
            input.email.as_deref(),
            input.is_sys_admin,
            input.is_active,
        )
        .await
        .map_err(ServerFnError::new)?;
        Ok(UserSummaryDto {
            id: u.id.to_string(),
            username: u.username,
            email: u.email,
            is_sys_admin: u.is_sys_admin,
            is_active: u.is_active,
            created_at: neohub_types::format_ts_utc(u.created_at),
        })
    }
    #[cfg(not(feature = "server"))]
    {
        unreachable!()
    }
}

#[post("/api/ui/account/password")]
pub async fn change_own_password_rpc(input: ChangePasswordInput) -> Result<(), ServerFnError> {
    #[cfg(feature = "server")]
    {
        let ctx = get_ctx()?;
        let actor = current_actor_username(ctx).await;
        crate::web_auth::change_own_password(
            &ctx.state,
            &actor,
            &input.current_password,
            &input.new_password,
        )
        .await
        .map_err(ServerFnError::new)
    }
    #[cfg(not(feature = "server"))]
    {
        unreachable!()
    }
}

/// ── Self-service profile (per-user scoped, no admin required) ──

#[cfg(feature = "server")]
fn compute_expires_at(days: Option<u64>) -> Option<chrono::DateTime<chrono::Utc>> {
    days.filter(|&d| d > 0)
        .map(|d| chrono::Utc::now() + chrono::Duration::days(d.min(3650) as i64))
}

#[cfg(feature = "server")]
async fn current_db_user_id(ctx: &UiContext) -> Result<(String, bool, Uuid), ServerFnError> {
    let headers = dioxus::fullstack::FullstackContext::current()
        .map(|fc| fc.parts_mut().headers.clone())
        .unwrap_or_default();
    let id = crate::web_auth::verify_session_or_admin(&ctx.state, &headers)
        .await
        .ok_or_else(|| ServerFnError::new("not authenticated"))?;
    let user = ctx
        .state
        .db
        .auth()
        .get_user_by_username(&id.username)
        .await
        .map_err(|e| ServerFnError::new(e.to_string()))?
        .ok_or_else(|| ServerFnError::new("profile requires a database user account"))?;
    Ok((id.username, id.is_admin, user.id))
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MyTokenDto {
    pub id: String,
    pub name: String,
    pub token_prefix: String,
    pub is_admin: bool,
    pub public_proxy_read: bool,
    pub expires_at: Option<String>,
    pub last_used_at: Option<String>,
    pub created_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CreateMyTokenInput {
    pub name: String,
    pub public_proxy_read: bool,
    /// Days until expiry; `None` or 0 = never expires.
    pub expires_days: Option<u64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MyEventDto {
    pub created_at: String,
    pub action: String,
    pub project_name: Option<String>,
    pub repo_name: Option<String>,
    pub status_code: i32,
    pub duration_ms: i64,
    pub bytes_transferred: i64,
}

#[get("/api/ui/my/tokens")]
pub async fn my_tokens() -> Result<Vec<MyTokenDto>, ServerFnError> {
    #[cfg(feature = "server")]
    {
        let ctx = get_ctx()?;
        let (_, _, user_id) = current_db_user_id(&ctx).await?;
        let tokens = ctx
            .state
            .db
            .auth()
            .list_tokens_for_user(user_id)
            .await
            .map_err(|e| ServerFnError::new(e.to_string()))?;
        Ok(tokens
            .into_iter()
            .map(|t| MyTokenDto {
                id: t.id.to_string(),
                name: t.name,
                token_prefix: t.token_prefix,
                is_admin: t.scopes.is_admin,
                public_proxy_read: t.scopes.public_proxy_read,
                expires_at: t.expires_at.map(neohub_types::format_ts_utc),
                last_used_at: t.last_used_at.map(neohub_types::format_ts_utc),
                created_at: neohub_types::format_ts_utc(t.created_at),
            })
            .collect())
    }
    #[cfg(not(feature = "server"))]
    {
        unreachable!()
    }
}

#[post("/api/ui/my/token-create")]
pub async fn create_my_token(
    input: CreateMyTokenInput,
) -> Result<neohub_types::IssueTokenResponse, ServerFnError> {
    #[cfg(feature = "server")]
    {
        let ctx = get_ctx()?;
        let (_, _, user_id) = current_db_user_id(&ctx).await?;
        let name = input.name.trim();
        if name.is_empty() {
            return Err(ServerFnError::new("token name cannot be empty"));
        }
        // Self-service tokens are never admin tokens and carry no project grants.
        let scopes = neohub_types::TokenScopes {
            is_admin: false,
            public_proxy_read: input.public_proxy_read,
            global: vec![],
            projects: std::collections::BTreeMap::new(),
        };
        let (plaintext, prefix, sha256) = neohub_hf_api::auth::generate_token("w");
        let expires_at = compute_expires_at(input.expires_days);
        let rec = ctx
            .state
            .db
            .auth()
            .create_token(Some(user_id), name, &prefix, &sha256, &scopes, expires_at)
            .await
            .map_err(|e| ServerFnError::new(e.to_string()))?;
        let _ = ctx
            .state
            .db
            .audit()
            .record(neohub_db::repos::audit::NewAuditEvent {
                actor_user_id: Some(user_id),
                actor_token_prefix: Some(prefix.clone()),
                action: "token.issue".to_string(),
                status_code: 201,
                detail: serde_json::json!({ "name": rec.name, "scope": "self" }),
                ..Default::default()
            })
            .await;
        Ok(neohub_types::IssueTokenResponse {
            id: rec.id,
            name: rec.name,
            token_prefix: rec.token_prefix,
            token: plaintext,
            expires_at: rec.expires_at,
            created_at: rec.created_at,
        })
    }
    #[cfg(not(feature = "server"))]
    {
        unreachable!()
    }
}

#[post("/api/ui/my/token-revoke")]
pub async fn revoke_my_token(token_id: String) -> Result<bool, ServerFnError> {
    #[cfg(feature = "server")]
    {
        let ctx = get_ctx()?;
        let (_, _, user_id) = current_db_user_id(&ctx).await?;
        let id = Uuid::parse_str(&token_id).map_err(|e| ServerFnError::new(e.to_string()))?;
        // Ownership check: users may only revoke their own tokens.
        let rec = ctx
            .state
            .db
            .auth()
            .get_token_by_id(id)
            .await
            .map_err(|e| ServerFnError::new(e.to_string()))?;
        if rec.is_none() || rec.as_ref().and_then(|t| t.user_id) != Some(user_id) {
            return Err(ServerFnError::new("token not found or not owned by you"));
        }
        let ok = ctx
            .state
            .db
            .auth()
            .delete_token(id)
            .await
            .map_err(|e| ServerFnError::new(e.to_string()))?;
        if ok {
            let _ = ctx
                .state
                .db
                .audit()
                .record(neohub_db::repos::audit::NewAuditEvent {
                    actor_user_id: Some(user_id),
                    action: "token.revoke".to_string(),
                    status_code: 200,
                    detail: serde_json::json!({ "token_id": id, "scope": "self" }),
                    ..Default::default()
                })
                .await;
        }
        Ok(ok)
    }
    #[cfg(not(feature = "server"))]
    {
        unreachable!()
    }
}

#[get("/api/ui/my/events")]
pub async fn my_recent_events() -> Result<Vec<MyEventDto>, ServerFnError> {
    #[cfg(feature = "server")]
    {
        let ctx = get_ctx()?;
        let (_, _, user_id) = current_db_user_id(&ctx).await?;
        // Limitation: AuditStore::list has no actor_user_id filter, so we scan
        // the most recent 500 events and filter client-side of the query.
        let all = ctx
            .state
            .db
            .audit()
            .list(None, None, 500)
            .await
            .map_err(|e| ServerFnError::new(e.to_string()))?;
        Ok(all
            .into_iter()
            .filter(|e| e.actor_user_id == Some(user_id))
            .take(20)
            .map(|e| MyEventDto {
                created_at: neohub_types::format_ts_utc(e.created_at),
                action: e.action,
                project_name: e.project_name,
                repo_name: e.repo_name,
                status_code: e.status_code,
                duration_ms: e.duration_ms,
                bytes_transferred: e.bytes_transferred,
            })
            .collect())
    }
    #[cfg(not(feature = "server"))]
    {
        unreachable!()
    }
}

#[post("/api/ui/user-reset-password")]
pub async fn reset_user_password_rpc(input: ResetPasswordInput) -> Result<String, ServerFnError> {
    #[cfg(feature = "server")]
    {
        let ctx = get_ctx()?;
        let actor = current_actor_username(ctx).await;
        let id = Uuid::parse_str(&input.id).map_err(|e| ServerFnError::new(e.to_string()))?;
        crate::web_auth::reset_user_password(&ctx.state, &actor, id, &input.new_password)
            .await
            .map_err(ServerFnError::new)
    }
    #[cfg(not(feature = "server"))]
    {
        unreachable!()
    }
}

#[post("/api/ui/user-delete")]
pub async fn delete_user_rpc(user_id: String) -> Result<String, ServerFnError> {
    #[cfg(feature = "server")]
    {
        let ctx = get_ctx()?;
        let actor = current_actor_username(ctx).await;
        let id = Uuid::parse_str(&user_id).map_err(|e| ServerFnError::new(e.to_string()))?;
        crate::web_auth::delete_managed_user(&ctx.state, &actor, id)
            .await
            .map_err(ServerFnError::new)
    }
    #[cfg(not(feature = "server"))]
    {
        unreachable!()
    }
}

#[cfg(all(test, feature = "server"))]
mod profile_helpers_tests {
    use super::compute_expires_at;

    #[test]
    fn expires_at_none_means_never() {
        assert!(compute_expires_at(None).is_none());
        assert!(compute_expires_at(Some(0)).is_none());
    }

    #[test]
    fn expires_at_respects_days() {
        let exp = compute_expires_at(Some(7)).expect("7 days must yield expiry");
        let secs = exp.timestamp() - chrono::Utc::now().timestamp();
        // 7 days = 604800s; allow scheduling jitter.
        assert!(secs > 600_000 && secs <= 605_000, "secs={secs}");
    }

    #[test]
    fn expires_at_caps_large_input() {
        let exp = compute_expires_at(Some(1_000_000)).expect("capped to 3650 days");
        let secs = exp.timestamp() - chrono::Utc::now().timestamp();
        assert!(secs <= 3650 * 86_400 + 5, "secs={secs}");
    }
}

#[cfg(all(test, feature = "server"))]
mod readme_sanitizer_tests {
    use super::render_markdown_safe;

    #[test]
    fn script_tag_is_removed() {
        let out = render_markdown_safe("before\n\n<script>alert(1)</script>\n\nafter");
        assert!(!out.contains("<script"), "output: {out}");
        assert!(!out.contains("alert(1)"), "output: {out}");
        assert!(
            out.contains("before") && out.contains("after"),
            "output: {out}"
        );
    }

    #[test]
    fn event_handler_attributes_are_stripped() {
        let out = render_markdown_safe("<img src=x onerror=alert(1)>");
        assert!(!out.contains("onerror"), "output: {out}");
        assert!(!out.contains("alert(1)"), "output: {out}");
        assert!(out.contains("<img"), "output: {out}");
        assert!(out.contains("src="), "output: {out}");
    }

    #[test]
    fn inline_event_attributes_are_stripped() {
        let out = render_markdown_safe("<p onclick=\"alert(1)\">hello</p>");
        assert!(!out.contains("onclick"), "output: {out}");
        assert!(out.contains("hello"), "output: {out}");
    }

    #[test]
    fn style_attribute_is_stripped() {
        let out = render_markdown_safe("<span style=\"color:red\">text</span>");
        assert!(!out.contains("style"), "output: {out}");
        assert!(out.contains("text"), "output: {out}");
    }

    #[test]
    fn iframe_is_removed() {
        let out = render_markdown_safe("a\n\n<iframe src=\"https://evil.example\"></iframe>\n\nb");
        assert!(!out.contains("<iframe"), "output: {out}");
        assert!(!out.contains("evil.example"), "output: {out}");
        assert!(out.contains("a") && out.contains("b"), "output: {out}");
    }

    #[test]
    fn dangerous_tags_are_removed() {
        let out = render_markdown_safe(
            "<object data=\"x\"></object><embed src=\"x\"><form action=\"x\"></form>",
        );
        assert!(!out.contains("<object"), "output: {out}");
        assert!(!out.contains("<embed"), "output: {out}");
        assert!(!out.contains("<form"), "output: {out}");
    }

    #[test]
    fn javascript_url_is_rejected() {
        let out = render_markdown_safe("[click](javascript:alert(1))");
        assert!(!out.to_lowercase().contains("javascript:"), "output: {out}");
        assert!(out.contains("click"), "output: {out}");
    }

    #[test]
    fn data_url_is_rejected() {
        let out = render_markdown_safe("[x](data:text/html;base64,PHNjcmlwdD4=)");
        assert!(!out.contains("data:"), "output: {out}");
    }

    #[test]
    fn normal_markdown_is_preserved() {
        let md = "# Title\n\n**bold** and *italic*\n\n```rust\nlet x = 1;\n```\n\n| a | b |\n|---|---|\n| 1 | 2 |\n";
        let out = render_markdown_safe(md);
        assert!(out.contains("<h1>Title</h1>"), "output: {out}");
        assert!(out.contains("<strong>bold</strong>"), "output: {out}");
        assert!(out.contains("<em>italic</em>"), "output: {out}");
        assert!(out.contains("<pre"), "output: {out}");
        assert!(out.contains("<code>"), "output: {out}");
        assert!(out.contains("<table>"), "output: {out}");
        assert!(out.contains("<thead>"), "output: {out}");
        assert!(out.contains("<tbody>"), "output: {out}");
        assert!(out.contains("<tr>"), "output: {out}");
    }

    #[test]
    fn links_and_images_are_preserved() {
        let out = render_markdown_safe(
            "[docs](https://example.com)\n\n![logo](https://example.com/logo.png)",
        );
        assert!(
            out.contains("<a href=\"https://example.com\""),
            "output: {out}"
        );
        assert!(
            out.contains("<img src=\"https://example.com/logo.png\""),
            "output: {out}"
        );
    }

    #[test]
    fn links_get_noopener_noreferrer() {
        let out = render_markdown_safe("[safe](https://example.com)");
        assert!(out.contains("rel=\"noopener noreferrer\""), "output: {out}");
    }

    #[test]
    fn yaml_front_matter_is_stripped_before_rendering() {
        let md = "---\nlicense: mit\npipeline_tag: text-generation\ntags:\n- a\n---\n# Hello\n\nBody text\n";
        let out = render_markdown_safe(md);
        assert!(out.contains("<h1>Hello</h1>"), "output: {out}");
        assert!(out.contains("Body text"), "output: {out}");
        assert!(!out.contains("pipeline_tag"), "front matter leaked: {out}");
        assert!(!out.contains("<hr"), "front matter rendered as hr: {out}");
    }

    #[test]
    fn unterminated_front_matter_is_left_intact() {
        let md = "---\nlicense: mit\n\n# Still here\n";
        let out = render_markdown_safe(md);
        assert!(out.contains("Still here"), "output: {out}");
    }
}

#[cfg(test)]
mod card_meta_tests {
    use super::{front_matter_block, parse_card_meta, parse_ui_repo_kind, validate_identifier};
    use neohub_types::RepoKind;

    #[test]
    fn parses_basic_front_matter_fields() {
        let md = "---\nlicense: mit\npipeline_tag: text-generation\nlibrary_name: transformers\ntags:\n- transformers\n- safetensors\n- \"deepseek_v41\"\nbase_model: org/base-model\n---\n# Card\n";
        let m = parse_card_meta(md);
        assert_eq!(m.license.as_deref(), Some("mit"));
        assert_eq!(m.pipeline_tag.as_deref(), Some("text-generation"));
        assert_eq!(m.library_name.as_deref(), Some("transformers"));
        assert_eq!(m.tags, vec!["transformers", "safetensors", "deepseek_v41"]);
        assert_eq!(m.base_model.as_deref(), Some("org/base-model"));
    }

    #[test]
    fn handles_crlf_bom_and_quoted_scalars() {
        let md = "\u{feff}---\r\nlicense: \"apache-2.0\"\r\npipeline_tag: 'image-text-to-text'\r\ntags:\r\n  - 'a'\r\n  - b\r\n---\r\nbody\r\n";
        let m = parse_card_meta(md);
        assert_eq!(m.license.as_deref(), Some("apache-2.0"));
        assert_eq!(m.pipeline_tag.as_deref(), Some("image-text-to-text"));
        assert_eq!(m.tags, vec!["a", "b"]);
        assert!(m.library_name.is_none());
        assert!(m.base_model.is_none());
    }

    #[test]
    fn handles_inline_flow_lists_and_list_base_model() {
        let md =
            "---\ntags: [foo, \"bar\", baz]\nbase_model:\n- first/model\n- second/model\n---\n";
        let m = parse_card_meta(md);
        assert_eq!(m.tags, vec!["foo", "bar", "baz"]);
        assert_eq!(m.base_model.as_deref(), Some("first/model"));
    }

    #[test]
    fn ignores_unknown_sections_and_nested_keys() {
        let md =
            "---\nlicense: mit\nconfig:\n  tags:\n    - nested-ignored\nlanguage:\n- en\n---\n";
        let m = parse_card_meta(md);
        assert_eq!(m.license.as_deref(), Some("mit"));
        assert!(m.tags.is_empty(), "nested tags leaked: {:?}", m.tags);
        assert!(!m.tags.contains(&"en".to_string()));
    }

    #[test]
    fn missing_or_unterminated_front_matter_yields_default() {
        let no_fm = "# Just a readme\n\nlicense: mit\n";
        assert!(front_matter_block(no_fm).is_none());
        let m = parse_card_meta(no_fm);
        assert_eq!(m, super::ModelCardMeta::default());

        let unterminated = "---\nlicense: mit\n# no closing fence\n";
        assert!(front_matter_block(unterminated).is_none());
        assert_eq!(
            parse_card_meta(unterminated),
            super::ModelCardMeta::default()
        );
    }

    #[test]
    fn validation_rules_for_namespace_and_repo_names() {
        for ok in ["a", "my-org", "Qwen2.5-7B", "a_b.c-d", "0abc"] {
            assert!(validate_identifier(ok).is_ok(), "expected ok: {ok}");
        }
        for bad in [
            "",
            "  ",
            "-lead",
            ".dot",
            "_under",
            "has space",
            "a..b",
            "a/b",
            "中文",
        ] {
            assert!(validate_identifier(bad).is_err(), "expected err: {bad}");
        }
    }

    #[test]
    fn parse_ui_repo_kind_maps_model_dataset_and_rejects_space() {
        assert_eq!(parse_ui_repo_kind("model").unwrap(), RepoKind::Model);
        assert_eq!(parse_ui_repo_kind("models").unwrap(), RepoKind::Model);
        assert_eq!(parse_ui_repo_kind("Dataset").unwrap(), RepoKind::Dataset);
        assert_eq!(parse_ui_repo_kind("datasets").unwrap(), RepoKind::Dataset);
        assert!(parse_ui_repo_kind("space").is_err());
        assert!(parse_ui_repo_kind("").is_err());
    }
}
