use crate::rpc::{fetch_audit_events, fetch_projects, fetch_tokens};
use dioxus::prelude::*;
use neohub_types::format_bytes;

#[component]
pub fn ProjectsPage() -> Element {
    let projects_res = use_resource(fetch_projects);
    rsx! {
        h1 { class: "page-title", "Projects & RBAC" }
        p { class: "page-sub", "Multi-tenant namespaces, visibility policies, and storage quotas" }
        div { class: "card",
            match &*projects_res.read_unchecked() {
                None => rsx! { div { "Loading projects..." } },
                Some(Err(e)) => rsx! { div { class: "badge badge-err", "Error: {e}" } },
                Some(Ok(list)) if list.is_empty() => rsx! { div { class: "kpi-meta", "No projects yet." } },
                Some(Ok(list)) => rsx! {
                    table {
                        thead {
                            tr { th { "Namespace" } th { "Kind" } th { "Visibility" } th { "Quota" } }
                        }
                        tbody {
                            for p in list.iter() {
                                tr {
                                    td { class: "mono", "{p.name}" }
                                    td { span { class: "badge", "{p.kind.as_str()}" } }
                                    td { span { class: "badge badge-accent", "{p.visibility.as_str()}" } }
                                    td { "{p.quota_limit_bytes.map(|q| format_bytes(q.max(0) as u64)).unwrap_or_else(|| \"Unlimited\".into())}" }
                                }
                            }
                        }
                    }
                }
            }
        }
    }
}

#[component]
pub fn TokensPage() -> Element {
    let tokens_res = use_resource(fetch_tokens);
    rsx! {
        h1 { class: "page-title", "Access Tokens" }
        p { class: "page-sub", "SHA-256 hashed nh_* scoped tokens for workloads and CI pipelines" }
        div { class: "card",
            match &*tokens_res.read_unchecked() {
                None => rsx! { div { "Loading tokens..." } },
                Some(Err(e)) => rsx! { div { class: "badge badge-err", "Error: {e}" } },
                Some(Ok(list)) if list.is_empty() => rsx! { div { class: "kpi-meta", "No scoped tokens issued yet." } },
                Some(Ok(list)) => rsx! {
                    table {
                        thead {
                            tr { th { "Name" } th { "Prefix" } th { "Scope" } th { "Created" } }
                        }
                        tbody {
                            for t in list.iter() {
                                tr {
                                    td { "{t.name}" }
                                    td { class: "mono", "{t.token_prefix}..." }
                                    td {
                                        if t.is_admin { span { class: "badge badge-err", "Admin" } }
                                        if t.public_proxy_read { span { class: "badge badge-ok", "Public Read" } }
                                    }
                                    td { class: "mono", "{t.created_at}" }
                                }
                            }
                        }
                    }
                }
            }
        }
    }
}

#[component]
pub fn AuditPage() -> Element {
    let mut filter = use_signal(String::new);
    let events_res = use_resource(move || {
        let f = filter();
        async move { fetch_audit_events((!f.is_empty()).then_some(f)).await }
    });
    rsx! {
        div { class: "row", style: "justify-content: space-between; margin-bottom: 16px;",
            div {
                h1 { class: "page-title", "Audit Logs" }
                p { class: "page-sub", style: "margin-bottom:0;", "Repository access, LFS pushes, RBAC changes, and denied attempts" }
            }
            input {
                class: "input",
                placeholder: "Filter action (e.g. repo.pull)",
                value: "{filter}",
                oninput: move |e| filter.set(e.value()),
            }
        }
        div { class: "card",
            match &*events_res.read_unchecked() {
                None => rsx! { div { "Loading audit logs..." } },
                Some(Err(e)) => rsx! { div { class: "badge badge-err", "Error: {e}" } },
                Some(Ok(list)) if list.is_empty() => rsx! { div { class: "kpi-meta", "No audit events recorded yet." } },
                Some(Ok(list)) => rsx! {
                    table {
                        thead {
                            tr { th { "Time" } th { "Action" } th { "Repo" } th { "Status" } th { "Bytes" } th { "Token" } }
                        }
                        tbody {
                            for ev in list.iter() {
                                {
                                    let ts = ev.created_at.format("%Y-%m-%d %H:%M:%S").to_string();
                                    let repo_lbl = format!(
                                        "{}/{}",
                                        ev.project_name.as_deref().unwrap_or("-"),
                                        ev.repo_name.as_deref().unwrap_or("-")
                                    );
                                    let tok_lbl = ev.actor_token_prefix.as_deref().unwrap_or("anon").to_string();
                                    let bytes_lbl = format_bytes(ev.bytes_transferred.max(0) as u64);
                                    rsx! {
                                        tr {
                                            td { class: "mono", "{ts}" }
                                            td { span { class: "badge", "{ev.action}" } }
                                            td { class: "mono", "{repo_lbl}" }
                                            td { "{ev.status_code}" }
                                            td { "{bytes_lbl}" }
                                            td { class: "mono", "{tok_lbl}" }
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
    }
}
