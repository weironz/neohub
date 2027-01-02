#![allow(unreachable_code)]

pub mod account;
pub mod create_model;
pub mod dashboard;
pub mod governance;
pub mod i18n;
pub mod layout;
pub mod login;
pub mod profile;
pub mod project_detail;
pub mod repo_detail;
pub mod repos;
pub mod sync_jobs;
pub mod sync_policies;
pub mod upstreams;
pub mod use_model;

use crate::rpc::{fetch_auth_session, AuthSessionDto};
use dioxus::prelude::*;
use i18n::{t, Lang, LangState, ThemeMode, ThemeState};
use layout::Shell;

#[derive(Clone, Copy)]
pub struct AuthState(pub Signal<Option<AuthSessionDto>>);

#[derive(Clone, Routable, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub enum Route {
    #[layout(Shell)]
    #[route("/")]
    Dashboard {},
    #[route("/-/models")]
    Models {},
    #[route("/-/datasets")]
    Datasets {},
    #[route("/-/repos/:repo_type/:ns/:repo")]
    RepoDetail {
        repo_type: String,
        ns: String,
        repo: String,
    },
    #[route("/-/sync-jobs")]
    SyncJobs {},
    #[route("/-/upstreams")]
    Upstreams {},
    #[route("/-/projects")]
    Projects {},
    #[route("/-/projects/:name")]
    ProjectDetail {
        name: String,
    },
    #[route("/-/create-model")]
    CreateModel {},
    #[route("/-/sync-policies")]
    SyncPolicies {},
    #[route("/-/tokens")]
    Tokens {},
    #[route("/-/audit")]
    Audit {},
    #[route("/-/account")]
    Account {},
    #[route("/-/profile")]
    Profile {},
}

const FAVICON_DATA_URI: &str = "data:image/svg+xml,%3Csvg xmlns='http://www.w3.org/2000/svg' viewBox='0 0 32 32'%3E%3Crect width='32' height='32' rx='8' fill='%234f46e5'/%3E%3Ctext x='16' y='22' text-anchor='middle' font-size='18' font-family='sans-serif' font-weight='bold' fill='white'%3EN%3C/text%3E%3C/svg%3E";

const THEME_BOOT_SCRIPT: &str = r#"
(function(){
  try {
    var th = localStorage.getItem('neohub_theme') || 'light';
    document.documentElement.setAttribute('data-theme', th);
    var lg = localStorage.getItem('neohub_lang') || 'zh';
    document.documentElement.setAttribute('lang', lg);
  } catch (e) {}
})();
"#;

/// Absolute origin of the current browser tab (e.g. `http://host:18090`).
///
/// The wasm `reqwest` client parses every request URL with `url::Url`, which
/// rejects relative paths with a bare `builder error` (and sends nothing).
/// Browser-side REST calls therefore build absolute URLs via `api_url`.
pub(crate) fn api_base() -> String {
    #[cfg(target_arch = "wasm32")]
    {
        if let Some(win) = web_sys::window() {
            let loc = win.location();
            if let Ok(origin) = loc.origin() {
                if !origin.is_empty() && origin != "null" {
                    return origin;
                }
            }
            return format!(
                "{}{}",
                loc.protocol().unwrap_or_default(),
                loc.host().unwrap_or_default()
            );
        }
    }
    String::new()
}

/// Prepend the tab origin to a same-origin API path. Native/server builds
/// (where effects short-circuit) keep the path as-is.
pub(crate) fn api_url(path: &str) -> String {
    if path.starts_with("http://") || path.starts_with("https://") {
        return path.to_string();
    }
    format!("{}{}", api_base(), path)
}

/// `reqwest::Client` extension returning a builder with the origin already
/// attached, so call sites only pass the `/api/...` path.
pub(crate) trait ApiClientExt {
    fn api_get(&self, path: impl AsRef<str>) -> dioxus_fullstack::reqwest::RequestBuilder;
    fn api_post(&self, path: impl AsRef<str>) -> dioxus_fullstack::reqwest::RequestBuilder;
    fn api_put(&self, path: impl AsRef<str>) -> dioxus_fullstack::reqwest::RequestBuilder;
    fn api_delete(&self, path: impl AsRef<str>) -> dioxus_fullstack::reqwest::RequestBuilder;
}

impl ApiClientExt for dioxus_fullstack::reqwest::Client {
    fn api_get(&self, path: impl AsRef<str>) -> dioxus_fullstack::reqwest::RequestBuilder {
        self.get(api_url(path.as_ref()))
    }
    fn api_post(&self, path: impl AsRef<str>) -> dioxus_fullstack::reqwest::RequestBuilder {
        self.post(api_url(path.as_ref()))
    }
    fn api_put(&self, path: impl AsRef<str>) -> dioxus_fullstack::reqwest::RequestBuilder {
        self.put(api_url(path.as_ref()))
    }
    fn api_delete(&self, path: impl AsRef<str>) -> dioxus_fullstack::reqwest::RequestBuilder {
        self.delete(api_url(path.as_ref()))
    }
}

/// Cross-platform async sleep for UI polling / debounce loops.
///
/// Native `server` builds use tokio's timer; web/wasm client builds (`web`
/// feature, tokio disabled) use gloo timers backed by browser `setTimeout`.
pub(crate) async fn timer_sleep(d: std::time::Duration) {
    #[cfg(feature = "server")]
    {
        tokio::time::sleep(d).await;
    }
    #[cfg(all(target_arch = "wasm32", not(feature = "server")))]
    {
        gloo_timers::future::TimeoutFuture::new(d.as_millis() as u32).await;
    }
}

#[component]
pub fn App() -> Element {
    let mut auth_sig: Signal<Option<AuthSessionDto>> = use_signal(|| None);
    let mut lang_sig: Signal<Lang> = use_signal(|| Lang::Zh);
    let mut theme_sig: Signal<ThemeMode> = use_signal(|| ThemeMode::Light);

    use_context_provider(|| AuthState(auth_sig));
    use_context_provider(|| LangState(lang_sig));
    use_context_provider(|| ThemeState(theme_sig));

    use_effect(move || {
        spawn(async move {
            if let Ok(val) = document::eval(
                "return (localStorage.getItem('neohub_theme') || 'light') + '|' + (localStorage.getItem('neohub_lang') || 'zh');",
            )
            .await
            {
                if let Some(s) = val.as_str() {
                    let mut parts = s.split('|');
                    if let Some(th) = parts.next().and_then(ThemeMode::from_str_opt) {
                        theme_sig.set(th);
                        i18n::apply_theme(th);
                    }
                    if let Some(lg) = parts.next().and_then(Lang::from_str_opt) {
                        lang_sig.set(lg);
                        i18n::apply_lang(lg);
                    }
                }
            }
        });
        spawn(async move {
            let sess = fetch_auth_session().await.unwrap_or(AuthSessionDto {
                authenticated: false,
                username: None,
                is_admin: false,
            });
            auth_sig.set(Some(sess));
        });
    });

    let current = auth_sig();
    let lang = lang_sig();
    rsx! {
        document::Title { "{t(lang, \"NeoHub — AI 模型与数据集分发中心\", \"NeoHub — AI Model & Dataset Hub\")}" }
        document::Link {
            rel: "icon",
            r#type: "image/svg+xml",
            href: FAVICON_DATA_URI,
        }
        document::Script { "{THEME_BOOT_SCRIPT}" }
        document::Style { "{APP_CSS}" }
        match current {
            None => rsx! {
                div { class: "login-wrap",
                    div { class: "login-card", style: "text-align: center;",
                        div { class: "brand", style: "padding: 0 0 8px;",
                            "Neo"
                            span { "Hub" }
                        }
                        div { class: "kpi-meta", "{t(lang, \"正在检查会话状态...\", \"Checking session...\")}" }
                    }
                }
            },
            Some(sess) if !sess.authenticated => rsx! {
                login::LoginPage {
                    on_logged_in: move |s| auth_sig.set(Some(s)),
                }
            },
            Some(_) => rsx! {
                Router::<Route> {}
            },
        }
    }
}

#[component]
fn Dashboard() -> Element {
    rsx! { dashboard::DashboardPage {} }
}

#[component]
fn Models() -> Element {
    rsx! { repos::ReposPage { kind: "model".to_string() } }
}

#[component]
fn Datasets() -> Element {
    rsx! { repos::ReposPage { kind: "dataset".to_string() } }
}

#[component]
fn RepoDetail(repo_type: String, ns: String, repo: String) -> Element {
    rsx! { repo_detail::RepoDetailPage { repo_type, ns, repo } }
}

#[component]
fn SyncJobs() -> Element {
    rsx! { sync_jobs::SyncJobsPage {} }
}

#[component]
fn Upstreams() -> Element {
    rsx! { upstreams::UpstreamsPage {} }
}

#[component]
fn Projects() -> Element {
    rsx! { governance::ProjectsPage {} }
}

#[component]
fn ProjectDetail(name: String) -> Element {
    rsx! { project_detail::ProjectDetailPage { name } }
}

#[component]
fn CreateModel() -> Element {
    rsx! { create_model::CreateModelPage {} }
}

#[component]
fn SyncPolicies() -> Element {
    rsx! { sync_policies::SyncPoliciesPage {} }
}

#[component]
fn Tokens() -> Element {
    rsx! { governance::TokensPage {} }
}

#[component]
fn Audit() -> Element {
    rsx! { governance::AuditPage {} }
}

#[component]
fn Account() -> Element {
    rsx! { account::AccountPage {} }
}

#[component]
fn Profile() -> Element {
    rsx! { profile::ProfilePage {} }
}

const APP_CSS: &str = r#"
:root {
  color-scheme: light;
  --bg: #f8fafc;
  --surface: #ffffff;
  --surface-2: #f1f5f9;
  --border: #e2e8f0;
  --text: #0f172a;
  --heading: #0f172a;
  --muted: #475569;
  --accent: #4f46e5;
  --accent-2: #0284c7;
  --ok: #16a34a;
  --warn: #d97706;
  --err: #dc2626;
  --ok-bg: rgba(22, 163, 74, 0.12);
  --ok-fg: #15803d;
  --ok-bd: rgba(22, 163, 74, 0.30);
  --warn-bg: rgba(217, 119, 6, 0.12);
  --warn-fg: #b45309;
  --warn-bd: rgba(217, 119, 6, 0.30);
  --err-bg: rgba(220, 38, 38, 0.10);
  --err-fg: #b91c1c;
  --err-bd: rgba(220, 38, 38, 0.30);
  --accent-bg: rgba(79, 70, 229, 0.10);
  --accent-fg: #4338ca;
  --accent-bd: rgba(79, 70, 229, 0.28);
  --login-bg: radial-gradient(circle at top, #e0e7ff 0%, #f8fafc 60%);
  --shadow: 0 12px 32px rgba(15, 23, 42, 0.08);
  --radius: 10px;
}

:root[data-theme="dark"] {
  color-scheme: dark;
  --bg: #0b1020;
  --surface: #121a2e;
  --surface-2: #19233d;
  --border: #253252;
  --text: #e6ecf8;
  --heading: #ffffff;
  --muted: #93a3c7;
  --accent: #6366f1;
  --accent-2: #38bdf8;
  --ok: #22c55e;
  --warn: #f59e0b;
  --err: #ef4444;
  --ok-bg: rgba(34, 197, 94, 0.16);
  --ok-fg: #4ade80;
  --ok-bd: rgba(34, 197, 94, 0.35);
  --warn-bg: rgba(245, 158, 11, 0.16);
  --warn-fg: #fbbf24;
  --warn-bd: rgba(245, 158, 11, 0.35);
  --err-bg: rgba(239, 68, 68, 0.16);
  --err-fg: #f87171;
  --err-bd: rgba(239, 68, 68, 0.35);
  --accent-bg: rgba(99, 102, 241, 0.20);
  --accent-fg: #a5b4fc;
  --accent-bd: rgba(99, 102, 241, 0.40);
  --login-bg: radial-gradient(circle at top, #17213d 0%, #0b1020 60%);
  --shadow: 0 20px 50px rgba(0, 0, 0, 0.45);
}

@media (prefers-color-scheme: dark) {
  :root[data-theme="system"] {
    color-scheme: dark;
    --bg: #0b1020;
    --surface: #121a2e;
    --surface-2: #19233d;
    --border: #253252;
    --text: #e6ecf8;
    --heading: #ffffff;
    --muted: #93a3c7;
    --accent: #6366f1;
    --accent-2: #38bdf8;
    --ok: #22c55e;
    --warn: #f59e0b;
    --err: #ef4444;
    --ok-bg: rgba(34, 197, 94, 0.16);
    --ok-fg: #4ade80;
    --ok-bd: rgba(34, 197, 94, 0.35);
    --warn-bg: rgba(245, 158, 11, 0.16);
    --warn-fg: #fbbf24;
    --warn-bd: rgba(245, 158, 11, 0.35);
    --err-bg: rgba(239, 68, 68, 0.16);
    --err-fg: #f87171;
    --err-bd: rgba(239, 68, 68, 0.35);
    --accent-bg: rgba(99, 102, 241, 0.20);
    --accent-fg: #a5b4fc;
    --accent-bd: rgba(99, 102, 241, 0.40);
    --login-bg: radial-gradient(circle at top, #17213d 0%, #0b1020 60%);
    --shadow: 0 20px 50px rgba(0, 0, 0, 0.45);
  }
}

* { box-sizing: border-box; }
html, body {
  margin: 0; padding: 0;
  background: var(--bg); color: var(--text);
  font-family: -apple-system, BlinkMacSystemFont, "Segoe UI", Roboto, "PingFang SC", "Hiragino Sans GB", "Microsoft YaHei", "Inter", sans-serif;
  line-height: 1.5;
  transition: background-color .18s ease, color .18s ease;
}
a { color: var(--accent-2); text-decoration: none; }
a:hover { text-decoration: underline; }
.shell { display: flex; min-height: 100vh; }
.sidebar {
  width: 248px; flex-shrink: 0;
  background: var(--surface); border-right: 1px solid var(--border);
  padding: 20px 14px; display: flex; flex-direction: column; gap: 4px;
}
.brand { font-size: 1.25rem; font-weight: 700; padding: 4px 10px 16px; color: var(--heading); letter-spacing: -0.02em; }
.brand span { color: var(--accent-2); }
.nav-section { font-size: 0.72rem; text-transform: uppercase; letter-spacing: 0.08em; color: var(--muted); padding: 14px 10px 4px; }
.nav-link {
  display: block; padding: 9px 12px; border-radius: 8px;
  color: var(--text); font-size: 0.92rem; text-decoration: none;
}
.nav-link:hover { background: var(--surface-2); text-decoration: none; }
.content { flex: 1; padding: 28px 32px; max-width: 1280px; }
.page-title { font-size: 1.6rem; font-weight: 700; margin: 0 0 6px; color: var(--heading); }
.page-sub { color: var(--muted); font-size: 0.92rem; margin: 0 0 22px; }
.grid-4 { display: grid; grid-template-columns: repeat(auto-fit, minmax(220px, 1fr)); gap: 16px; margin-bottom: 22px; }
.grid-3 { display: grid; grid-template-columns: repeat(auto-fill, minmax(300px, 1fr)); gap: 16px; }
.card {
  background: var(--surface); border: 1px solid var(--border);
  border-radius: var(--radius); padding: 18px 20px; margin-bottom: 16px;
}
.kpi-label { display: block; color: var(--muted); font-size: 0.82rem; margin-bottom: 6px; }
.kpi-value { font-size: 1.75rem; font-weight: 700; color: var(--heading); }
.kpi-meta { color: var(--muted); font-size: 0.8rem; margin-top: 4px; }
.badge {
  display: inline-block; padding: 2px 8px; border-radius: 999px;
  font-size: 0.75rem; font-weight: 600; margin-right: 6px;
  background: var(--surface-2); color: var(--text); border: 1px solid var(--border);
}
.badge-ok { background: var(--ok-bg); color: var(--ok-fg); border-color: var(--ok-bd); }
.badge-warn { background: var(--warn-bg); color: var(--warn-fg); border-color: var(--warn-bd); }
.badge-err { background: var(--err-bg); color: var(--err-fg); border-color: var(--err-bd); }
.badge-accent { background: var(--accent-bg); color: var(--accent-fg); border-color: var(--accent-bd); }
.bar-wrap { position: relative; height: 18px; border-radius: 999px; background: var(--surface-2); overflow: hidden; border: 1px solid var(--border); margin: 10px 0; }
.bar-fill { height: 100%; background: linear-gradient(90deg, var(--accent), var(--accent-2)); transition: width .3s; }
.bar-mark { position: absolute; top: 0; bottom: 0; width: 2px; background: var(--warn); opacity: .9; }
.bar-mark.high { background: var(--err); }
table { width: 100%; border-collapse: collapse; font-size: 0.9rem; }
th, td { text-align: left; padding: 10px 12px; border-bottom: 1px solid var(--border); }
th { color: var(--muted); font-weight: 600; font-size: 0.78rem; text-transform: uppercase; letter-spacing: 0.04em; }
.btn {
  display: inline-block; padding: 8px 14px; border-radius: 8px;
  border: 1px solid var(--border); background: var(--surface-2); color: var(--text);
  cursor: pointer; font-size: 0.88rem; font-weight: 600;
}
.btn:hover { filter: brightness(0.96); }
:root[data-theme="dark"] .btn:hover { filter: brightness(1.12); }
.btn:disabled { opacity: 0.6; cursor: not-allowed; }
.btn-sm { padding: 5px 10px; font-size: 0.8rem; }
.btn-primary { background: var(--accent); border-color: var(--accent); color: #ffffff; }
.btn-danger { background: var(--err-bg); border-color: var(--err-bd); color: var(--err-fg); }
.input, select {
  background: var(--bg); color: var(--text); border: 1px solid var(--border);
  border-radius: 8px; padding: 8px 12px; font-size: 0.9rem;
}
.row { display: flex; gap: 10px; align-items: center; flex-wrap: wrap; }
.form-grid { display: grid; grid-template-columns: repeat(auto-fit, minmax(200px, 1fr)); gap: 12px; }
.md-body { line-height: 1.65; }
.md-body pre { background: var(--bg); padding: 12px; border-radius: 8px; overflow-x: auto; border: 1px solid var(--border); }
.md-body code { background: var(--surface-2); padding: 1px 5px; border-radius: 4px; font-size: 0.88em; }
.mono { font-family: ui-monospace, SFMono-Regular, Menlo, monospace; font-size: 0.84em; }
.login-wrap {
  position: relative;
  min-height: 100vh; display: flex; align-items: center; justify-content: center;
  padding: 24px; background: var(--login-bg);
}
.login-topbar {
  position: absolute; top: 18px; right: 22px;
}
.login-card {
  width: 100%; max-width: 420px; background: var(--surface);
  border: 1px solid var(--border); border-radius: 14px; padding: 28px;
  box-shadow: var(--shadow);
}
.tab-row {
  display: grid; grid-template-columns: 1fr 1fr; gap: 6px;
  background: var(--bg); padding: 4px; border-radius: 10px;
  border: 1px solid var(--border); margin-bottom: 18px;
}
.tab-btn {
  border: none; background: transparent; color: var(--muted);
  padding: 8px 10px; border-radius: 7px; cursor: pointer;
  font-size: 0.86rem; font-weight: 600;
}
.tab-btn.active { background: var(--surface-2); color: var(--heading); box-shadow: 0 1px 2px rgba(0,0,0,0.06); }
.field { margin-bottom: 14px; }
.sidebar-footer {
  margin-top: auto; padding-top: 14px; border-top: 1px solid var(--border);
  display: flex; flex-direction: column; gap: 10px;
}
.prefs-bar {
  display: flex; gap: 8px; align-items: center; flex-wrap: wrap;
}
.prefs-bar-compact {
  justify-content: space-between; gap: 6px;
}
.seg-group {
  display: inline-flex; gap: 2px; background: var(--bg);
  border: 1px solid var(--border); border-radius: 8px; padding: 2px;
}
.seg-btn {
  border: none; background: transparent; color: var(--muted);
  padding: 4px 8px; border-radius: 6px; cursor: pointer;
  font-size: 0.76rem; font-weight: 600;
}
.seg-btn:hover { color: var(--text); }
.seg-btn.active {
  background: var(--surface); color: var(--heading);
  box-shadow: 0 1px 2px rgba(15, 23, 42, 0.08);
}

/* === v0.0.5 UI pass === */

/* --- table scroll: horizontal + capped vertical scroll with sticky header --- */
.table-wrap { overflow: auto; max-height: 68vh; }
.table-wrap thead th {
  position: sticky; top: 0; z-index: 1;
  background: var(--surface);
  box-shadow: inset 0 -1px 0 var(--border);
}
.table-wrap td.mono { word-break: break-all; }

/* --- skeleton placeholders --- */
.skeleton-line {
  display: block; height: 14px; border-radius: 6px;
  background: var(--surface-2);
  animation: skeleton-breathe 1.4s ease-in-out infinite;
}
.skeleton-line + .skeleton-line { margin-top: 10px; }
.skeleton {
  display: block; border-radius: var(--radius);
  background: var(--surface-2);
  animation: skeleton-breathe 1.4s ease-in-out infinite;
}
@keyframes skeleton-breathe {
  0%, 100% { opacity: 1; }
  50% { opacity: 0.45; }
}

/* --- inline busy spinner --- */
.spinner {
  display: inline-block; width: 14px; height: 14px;
  border: 2px solid var(--border); border-top-color: var(--accent);
  border-radius: 50%; vertical-align: -2px;
  animation: spinner-rotate .7s linear infinite;
}
@keyframes spinner-rotate { to { transform: rotate(360deg); } }

@media (prefers-reduced-motion: reduce) {
  .skeleton, .skeleton-line { animation: none; }
  .spinner { animation: none; }
}

/* --- active nav highlight (theme-aware via accent tokens) --- */
.nav-link.active {
  background: var(--accent-bg); color: var(--accent-fg);
  font-weight: 600;
  box-shadow: inset 3px 0 0 var(--accent);
}

/* --- keyboard focus visibility --- */
:focus-visible {
  outline: 2px solid var(--accent);
  outline-offset: 2px;
}

/* --- #16 dark shadow fix: keep light unchanged, lift active chips in dark --- */
:root[data-theme="dark"] .tab-btn.active,
:root[data-theme="dark"] .seg-btn.active {
  box-shadow: 0 1px 3px rgba(0, 0, 0, 0.55);
}
@media (prefers-color-scheme: dark) {
  :root[data-theme="system"] .tab-btn.active,
  :root[data-theme="system"] .seg-btn.active {
    box-shadow: 0 1px 3px rgba(0, 0, 0, 0.55);
  }
}

/* === settings menu + quick prefs === */
.content-header {
  display: flex; align-items: center; justify-content: flex-end;
  margin-bottom: 8px;
}
.content-header-spacer { flex: 1; }
.quick-prefs { display: flex; gap: 6px; }
.icon-btn {
  border: 1px solid var(--border); background: var(--surface);
  color: var(--muted); width: 32px; height: 32px;
  border-radius: 8px; cursor: pointer; font-size: 0.82rem; font-weight: 600;
  display: inline-flex; align-items: center; justify-content: center;
}
.icon-btn:hover { color: var(--heading); background: var(--surface-2); }
.settings-wrap { position: relative; }
.gear-btn {
  border: 1px solid var(--border); background: var(--surface);
  color: var(--muted); border-radius: 8px; cursor: pointer;
  padding: 6px 10px; font-size: 0.8rem; font-weight: 600;
  display: inline-flex; align-items: center; gap: 6px;
}
.gear-btn:hover { color: var(--heading); background: var(--surface-2); }
.gear-btn[aria-expanded="true"] {
  color: var(--heading); border-color: var(--accent);
  box-shadow: inset 3px 0 0 var(--accent);
}
.gear-icon { font-size: 0.95rem; line-height: 1; }
.pop-backdrop {
  position: fixed; inset: 0; z-index: 50;
  background: transparent; border: none; cursor: default; padding: 0;
}
.settings-pop {
  position: absolute; bottom: calc(100% + 8px); left: 0; z-index: 60;
  min-width: 210px; padding: 12px;
  background: var(--surface); border: 1px solid var(--border);
  border-radius: var(--radius);
  box-shadow: 0 8px 24px rgba(15, 23, 42, 0.16);
  display: flex; flex-direction: column; gap: 12px;
}
.settings-group { display: flex; flex-direction: column; gap: 6px; }
.settings-group-label {
  font-size: 0.7rem; font-weight: 700; text-transform: uppercase;
  letter-spacing: 0.05em; color: var(--muted);
}
:root[data-theme="dark"] .settings-pop {
  box-shadow: 0 8px 24px rgba(0, 0, 0, 0.6);
}
@media (prefers-color-scheme: dark) {
  :root[data-theme="system"] .settings-pop {
    box-shadow: 0 8px 24px rgba(0, 0, 0, 0.6);
  }
}
@media (max-width: 960px) {
  .settings-pop {
    bottom: auto; top: calc(100% + 8px); left: auto; right: 0;
  }
}

/* --- #10 responsive: <=960px sidebar becomes horizontal top bar --- */
@media (max-width: 960px) {
  .shell { flex-direction: column; }
  .sidebar {
    width: auto;
    flex-direction: row; align-items: center;
    overflow-x: auto; padding: 8px 14px; gap: 2px;
    border-right: none; border-bottom: 1px solid var(--border);
  }
  .nav-section { display: none; }
  .brand { font-size: 1.05rem; padding: 0 10px 0 0; white-space: nowrap; }
  .nav-link { white-space: nowrap; }
  .sidebar-footer {
    margin-top: 0; margin-left: auto; padding-top: 0; border-top: none;
    flex-direction: row; align-items: center; gap: 8px;
    padding-left: 10px;
  }
  .sidebar-footer .kpi-meta { display: none; }
  .sidebar-footer button { width: auto !important; white-space: nowrap; }
  .content { padding: 16px; max-width: none; }
}

/* --- #10 responsive: <=600px compact content --- */
@media (max-width: 600px) {
  .content { padding: 12px; }
  .page-title { font-size: 1.3rem; }
  .form-grid { grid-template-columns: 1fr; }
}

/* === M5 UI: use-model drawer + file-tree breadcrumbs + job detail === */

/* --- use-model drawer --- */
.drawer-backdrop {
  position: fixed; inset: 0; z-index: 80;
  background: rgba(0, 0, 0, 0.45); border: none; cursor: default; padding: 0;
}
.drawer-panel {
  position: fixed; top: 50%; left: 50%; transform: translate(-50%, -50%);
  z-index: 90; width: calc(100vw - 32px); max-width: 640px; max-height: 80vh;
  overflow-y: auto; padding: 18px;
  background: var(--surface); border: 1px solid var(--border);
  border-radius: var(--radius); box-shadow: 0 16px 48px rgba(15, 23, 42, 0.24);
}
.drawer-head {
  display: flex; align-items: center; justify-content: space-between;
  margin-bottom: 10px;
}
.drawer-tabs { display: grid; grid-template-columns: repeat(3, 1fr); gap: 4px; margin-bottom: 12px; }
.snippet-block { margin-bottom: 12px; }
.snippet-head {
  display: flex; align-items: center; justify-content: space-between;
  margin-bottom: 4px;
}
.snippet-title { font-weight: 600; font-size: 0.85rem; color: var(--heading); }
.snippet-code {
  margin: 0; padding: 10px; overflow-x: auto;
  background: var(--surface-2); border-radius: 8px;
  font-family: var(--font-mono, ui-monospace, monospace); font-size: 0.82rem;
  white-space: pre;
}
:root[data-theme="dark"] .drawer-panel {
  box-shadow: 0 16px 48px rgba(0, 0, 0, 0.65);
}
@media (prefers-color-scheme: dark) {
  :root[data-theme="system"] .drawer-panel {
    box-shadow: 0 16px 48px rgba(0, 0, 0, 0.65);
  }
}

/* --- repo file-tree breadcrumbs --- */
.crumb-bar {
  display: flex; align-items: center; gap: 8px;
  margin-bottom: 8px; flex-wrap: wrap;
}
.crumbs { display: inline-flex; align-items: center; gap: 2px; flex-wrap: wrap; }
.crumb-btn {
  border: none; background: transparent; cursor: pointer;
  color: var(--accent-2); padding: 2px 4px; border-radius: 6px;
  font-size: 0.8rem; font-weight: 600;
}
.crumb-btn:hover { background: var(--surface-2); }
.crumb-sep { color: var(--muted); font-size: 0.8rem; }
.crumb-spacer { flex: 1; }
.dir-btn {
  border: none; background: transparent; cursor: pointer;
  color: var(--accent-2); font-weight: 600; padding: 0; font-size: inherit;
}
.dir-btn:hover { text-decoration: underline; }

/* --- sync job detail row --- */
.detail-row > td { background: var(--surface-2); }
.detail-cell { padding: 12px 14px; }
.detail-section-title {
  font-size: 0.72rem; font-weight: 700; text-transform: uppercase;
  letter-spacing: 0.05em; color: var(--muted); margin: 10px 0 4px;
}
.detail-section-title:first-child { margin-top: 0; }
.detail-grid { display: grid; grid-template-columns: max-content 1fr auto; gap: 4px 12px; }
.detail-grid-meta { grid-template-columns: max-content 1fr; }
.detail-label { color: var(--muted); font-size: 12px; }
.detail-value { font-size: 12px; color: var(--heading); }
.detail-rel { color: var(--muted); text-align: right; font-size: 12px; }
.detail-full {
  font-family: var(--font-mono, ui-monospace, monospace); word-break: break-all;
  white-space: pre-wrap; max-height: 160px; overflow: auto;
  background: var(--surface); padding: 8px; border-radius: var(--radius);
}
.detail-events { display: grid; gap: 4px; }
.detail-event {
  display: grid; grid-template-columns: 90px 1fr 40px 90px 70px auto;
  gap: 8px; font-size: 12px; align-items: center;
}
.detail-event-ts { color: var(--muted); }

/* === Model detail: meta line + MatrixHub-style underline tabs === */
.detail-meta {
  display: flex; flex-wrap: wrap; gap: 4px 18px;
  color: var(--muted); font-size: 0.84rem; margin: 8px 0 14px;
}
.detail-meta b { color: var(--text); font-weight: 600; }
.detail-tabs {
  display: flex; align-items: center; gap: 2px;
  border-bottom: 1px solid var(--border); margin: 0 0 16px;
  overflow-x: auto;
}
.detail-tab {
  appearance: none; border: none; background: transparent; cursor: pointer;
  padding: 9px 14px; margin-bottom: -1px;
  color: var(--muted); font-size: 0.92rem; font-weight: 600;
  border-bottom: 2px solid transparent; white-space: nowrap;
  border-radius: 6px 6px 0 0;
}
.detail-tab:hover { color: var(--text); }
.detail-tab:focus-visible { outline: 2px solid var(--accent); outline-offset: -2px; }
.detail-tab.active { color: var(--heading); border-bottom-color: var(--accent); }
.detail-empty { color: var(--muted); font-size: 0.9rem; padding: 8px 0; }

/* === Shared alignment UI utilities (user menu, tags, modals, forms) === */
.user-menu-wrap { position: relative; display: inline-flex; align-items: center; }
.user-chip {
  display: inline-flex; align-items: center; gap: 8px;
  border: 1px solid transparent; background: transparent; color: var(--text);
  padding: 4px 8px; border-radius: 999px; cursor: pointer; font-size: 0.86rem; font-weight: 600;
}
.user-chip:hover { background: var(--surface-2); }
.avatar {
  width: 26px; height: 26px; border-radius: 50%; display: inline-flex;
  align-items: center; justify-content: center;
  background: var(--surface-2); color: var(--heading); font-size: 0.78rem; font-weight: 700;
  border: 1px solid var(--border); text-transform: uppercase;
}
.user-pop {
  position: absolute; right: 0; top: calc(100% + 8px); min-width: 188px;
  background: var(--surface); border: 1px solid var(--border); border-radius: 10px;
  box-shadow: var(--shadow); padding: 6px; z-index: 96;
  display: flex; flex-direction: column; gap: 2px;
}
.user-pop-item {
  display: flex; align-items: center; gap: 8px; width: 100%;
  padding: 8px 10px; border-radius: 6px; border: none; background: transparent;
  color: var(--text); text-align: left; cursor: pointer; font-size: 0.88rem;
  text-decoration: none;
}
.user-pop-item:hover { background: var(--surface-2); text-decoration: none; }
.tag-row { display: flex; flex-wrap: wrap; gap: 6px; margin: 6px 0 2px; }
.warn-box {
  background: var(--warn-bg); color: var(--warn-fg); border: 1px solid var(--warn-bd);
  border-radius: 8px; padding: 10px 12px; font-size: 0.88rem; margin: 10px 0;
}
.field-label { display: block; font-size: 0.84rem; font-weight: 600; color: var(--text); margin: 12px 0 6px; }
.char-count { color: var(--muted); font-size: 0.75rem; font-weight: 400; float: right; }
.modal-actions { display: flex; justify-content: flex-end; align-items: center; gap: 8px; margin-top: 16px; flex-wrap: wrap; }
.check-row { display: flex; align-items: center; gap: 8px; font-size: 0.88rem; margin: 8px 0; }
.stack { display: flex; flex-direction: column; gap: 12px; }
.role-hint { color: var(--muted); font-size: 0.8rem; }
.cell-actions { display: inline-flex; gap: 8px; align-items: center; flex-wrap: wrap; }
.link-btn {
  border: none; background: transparent; color: var(--accent-2); cursor: pointer;
  font-size: 0.82rem; font-weight: 600; padding: 0; text-decoration: none;
}
.link-btn:hover { text-decoration: underline; }
.link-btn.danger { color: var(--err-fg); }
"#;
