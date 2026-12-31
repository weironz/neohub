#![allow(unreachable_code)]

pub mod dashboard;
pub mod governance;
pub mod layout;
pub mod login;
pub mod repo_detail;
pub mod repos;
pub mod sync_jobs;
pub mod upstreams;

use crate::rpc::{fetch_auth_session, AuthSessionDto};
use dioxus::prelude::*;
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
    #[route("/-/tokens")]
    Tokens {},
    #[route("/-/audit")]
    Audit {},
}

const FAVICON_DATA_URI: &str = "data:image/svg+xml,%3Csvg xmlns='http://www.w3.org/2000/svg' viewBox='0 0 32 32'%3E%3Crect width='32' height='32' rx='8' fill='%236366f1'/%3E%3Ctext x='16' y='22' text-anchor='middle' font-size='18' font-family='sans-serif' font-weight='bold' fill='white'%3EN%3C/text%3E%3C/svg%3E";

#[component]
pub fn App() -> Element {
    let mut auth_sig: Signal<Option<AuthSessionDto>> = use_signal(|| None);
    use_context_provider(|| AuthState(auth_sig));

    use_effect(move || {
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
    rsx! {
        document::Title { "NeoHub — AI Model & Dataset Hub" }
        document::Link {
            rel: "icon",
            r#type: "image/svg+xml",
            href: FAVICON_DATA_URI,
        }
        document::Style { "{APP_CSS}" }
        match current {
            None => rsx! {
                div { class: "login-wrap",
                    div { class: "login-card", style: "text-align: center;",
                        div { class: "brand", style: "padding: 0 0 8px;",
                            "Neo"
                            span { "Hub" }
                        }
                        div { class: "kpi-meta", "Checking session..." }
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
fn Tokens() -> Element {
    rsx! { governance::TokensPage {} }
}

#[component]
fn Audit() -> Element {
    rsx! { governance::AuditPage {} }
}

const APP_CSS: &str = r#"
:root {
  --bg: #0b1020;
  --surface: #121a2e;
  --surface-2: #19233d;
  --border: #253252;
  --text: #e6ecf8;
  --muted: #93a3c7;
  --accent: #6366f1;
  --accent-2: #38bdf8;
  --ok: #22c55e;
  --warn: #f59e0b;
  --err: #ef4444;
  --radius: 10px;
}
* { box-sizing: border-box; }
html, body {
  margin: 0; padding: 0;
  background: var(--bg); color: var(--text);
  font-family: -apple-system, BlinkMacSystemFont, "Segoe UI", Roboto, "Inter", sans-serif;
  line-height: 1.5;
}
a { color: var(--accent-2); text-decoration: none; }
a:hover { text-decoration: underline; }
.shell { display: flex; min-height: 100vh; }
.sidebar {
  width: 240px; flex-shrink: 0;
  background: var(--surface); border-right: 1px solid var(--border);
  padding: 20px 14px; display: flex; flex-direction: column; gap: 6px;
}
.brand { font-size: 1.25rem; font-weight: 700; padding: 4px 10px 16px; color: #fff; letter-spacing: -0.02em; }
.brand span { color: var(--accent-2); }
.nav-section { font-size: 0.72rem; text-transform: uppercase; letter-spacing: 0.08em; color: var(--muted); padding: 14px 10px 4px; }
.nav-link {
  display: block; padding: 9px 12px; border-radius: 8px;
  color: var(--text); font-size: 0.92rem; text-decoration: none;
}
.nav-link:hover { background: var(--surface-2); text-decoration: none; }
.content { flex: 1; padding: 28px 32px; max-width: 1280px; }
.page-title { font-size: 1.6rem; font-weight: 700; margin: 0 0 6px; }
.page-sub { color: var(--muted); font-size: 0.92rem; margin: 0 0 22px; }
.grid-4 { display: grid; grid-template-columns: repeat(auto-fit, minmax(220px, 1fr)); gap: 16px; margin-bottom: 22px; }
.grid-3 { display: grid; grid-template-columns: repeat(auto-fill, minmax(300px, 1fr)); gap: 16px; }
.card {
  background: var(--surface); border: 1px solid var(--border);
  border-radius: var(--radius); padding: 18px 20px; margin-bottom: 16px;
}
.kpi-label { color: var(--muted); font-size: 0.82rem; margin-bottom: 6px; }
.kpi-value { font-size: 1.75rem; font-weight: 700; color: #fff; }
.kpi-meta { color: var(--muted); font-size: 0.8rem; margin-top: 4px; }
.badge {
  display: inline-block; padding: 2px 8px; border-radius: 999px;
  font-size: 0.75rem; font-weight: 600; margin-right: 6px;
  background: var(--surface-2); color: var(--text); border: 1px solid var(--border);
}
.badge-ok { background: rgba(34,197,94,.16); color: #4ade80; border-color: rgba(34,197,94,.35); }
.badge-warn { background: rgba(245,158,11,.16); color: #fbbf24; border-color: rgba(245,158,11,.35); }
.badge-err { background: rgba(239,68,68,.16); color: #f87171; border-color: rgba(239,68,68,.35); }
.badge-accent { background: rgba(99,102,241,.2); color: #a5b4fc; border-color: rgba(99,102,241,.4); }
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
.btn:hover { filter: brightness(1.12); }
.btn-primary { background: var(--accent); border-color: var(--accent); color: #fff; }
.btn-danger { background: rgba(239,68,68,.2); border-color: rgba(239,68,68,.5); color: #fca5a5; }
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
  min-height: 100vh; display: flex; align-items: center; justify-content: center;
  padding: 24px; background: radial-gradient(circle at top, #17213d 0%, var(--bg) 60%);
}
.login-card {
  width: 100%; max-width: 400px; background: var(--surface);
  border: 1px solid var(--border); border-radius: 14px; padding: 28px;
  box-shadow: 0 20px 50px rgba(0, 0, 0, 0.45);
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
.tab-btn.active { background: var(--surface-2); color: #fff; }
.field { margin-bottom: 14px; }
.sidebar-footer {
  margin-top: auto; padding-top: 14px; border-top: 1px solid var(--border);
}
"#;
