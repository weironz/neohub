use crate::rpc::{
    create_project_rpc, create_token_rpc, fetch_audit_events, fetch_projects, fetch_tokens,
    revoke_token_rpc, CreateProjectInput, CreateTokenInput,
};
use dioxus::prelude::*;
use neohub_types::format_bytes;

#[component]
pub fn ProjectsPage() -> Element {
    let mut projects_res = use_resource(fetch_projects);
    let mut name = use_signal(String::new);
    let mut visibility = use_signal(|| "private".to_string());
    let mut kind = use_signal(|| "hosted".to_string());
    let mut quota_gb = use_signal(String::new);
    let mut status_msg = use_signal(String::new);

    rsx! {
        h1 { class: "page-title", "Projects & RBAC" }
        p { class: "page-sub", "Multi-tenant namespaces, visibility policies, and storage quotas" }

        div { class: "card", style: "margin-bottom: 16px;",
            h3 { style: "margin-top:0;", "Create Project" }
            div { class: "row", style: "flex-wrap: wrap; gap: 10px;",
                input {
                    class: "input",
                    placeholder: "Namespace (e.g. tenant-acme)",
                    value: "{name}",
                    oninput: move |e| name.set(e.value()),
                }
                select {
                    class: "input",
                    value: "{visibility}",
                    onchange: move |e| visibility.set(e.value()),
                    option { value: "private", "Private" }
                    option { value: "public", "Public" }
                }
                select {
                    class: "input",
                    value: "{kind}",
                    onchange: move |e| kind.set(e.value()),
                    option { value: "hosted", "Hosted" }
                    option { value: "proxy", "Proxy" }
                }
                input {
                    class: "input",
                    style: "width: 140px;",
                    placeholder: "Quota GiB (opt)",
                    value: "{quota_gb}",
                    oninput: move |e| quota_gb.set(e.value()),
                }
                button {
                    class: "btn btn-primary",
                    onclick: move |_| {
                        let ns = name();
                        let vis = visibility();
                        let k = kind();
                        let q = quota_gb().trim().parse::<u64>().ok();
                        spawn(async move {
                            let input = CreateProjectInput {
                                name: ns.clone(),
                                display_name: ns,
                                visibility: vis,
                                kind: k,
                                quota_gb: q,
                            };
                            match create_project_rpc(input).await {
                                Ok(p) => {
                                    status_msg.set(format!("Created project '{}'", p.name));
                                    name.set(String::new());
                                    projects_res.restart();
                                }
                                Err(e) => status_msg.set(format!("Error: {e}")),
                            }
                        });
                    },
                    "Create"
                }
            }
            if !status_msg().is_empty() {
                div { class: "kpi-meta", style: "margin-top: 8px;", "{status_msg}" }
            }
        }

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
    let mut tokens_res = use_resource(fetch_tokens);
    let mut name = use_signal(String::new);
    let mut ttl_hours = use_signal(|| "24".to_string());
    let mut is_admin = use_signal(|| false);
    let mut public_read = use_signal(|| true);
    let mut projects_spec = use_signal(String::new);
    let mut issued_secret = use_signal(String::new);
    let mut status_msg = use_signal(String::new);

    rsx! {
        h1 { class: "page-title", "Access Tokens" }
        p { class: "page-sub", "SHA-256 hashed nh_* scoped tokens for workloads and CI pipelines" }

        div { class: "card", style: "margin-bottom: 16px;",
            h3 { style: "margin-top:0;", "Issue Scoped Token" }
            div { class: "row", style: "flex-wrap: wrap; gap: 10px;",
                input {
                    class: "input",
                    placeholder: "Token name (e.g. pod-inst-acme)",
                    value: "{name}",
                    oninput: move |e| name.set(e.value()),
                }
                input {
                    class: "input",
                    style: "width: 120px;",
                    placeholder: "TTL hours",
                    value: "{ttl_hours}",
                    oninput: move |e| ttl_hours.set(e.value()),
                }
                input {
                    class: "input",
                    style: "width: 240px;",
                    placeholder: "Projects (e.g. tenant-acme:read,write)",
                    value: "{projects_spec}",
                    oninput: move |e| projects_spec.set(e.value()),
                }
                label { class: "row", style: "gap: 6px; font-size: 13px;",
                    input {
                        r#type: "checkbox",
                        checked: public_read(),
                        onchange: move |e| public_read.set(e.checked()),
                    }
                    "Public Read"
                }
                label { class: "row", style: "gap: 6px; font-size: 13px;",
                    input {
                        r#type: "checkbox",
                        checked: is_admin(),
                        onchange: move |e| is_admin.set(e.checked()),
                    }
                    "Admin"
                }
                button {
                    class: "btn btn-primary",
                    onclick: move |_| {
                        let n = name();
                        let ttl = ttl_hours().trim().parse::<u64>().ok();
                        let adm = is_admin();
                        let pr = public_read();
                        let spec = projects_spec();
                        spawn(async move {
                            match create_token_rpc(CreateTokenInput {
                                name: n,
                                ttl_hours: ttl,
                                is_admin: adm,
                                public_proxy_read: pr,
                                projects_spec: spec,
                            }).await {
                                Ok(resp) => {
                                    issued_secret.set(resp.token);
                                    status_msg.set(format!("Issued '{}' (copy secret now — shown once)", resp.name));
                                    name.set(String::new());
                                    tokens_res.restart();
                                }
                                Err(e) => status_msg.set(format!("Error: {e}")),
                            }
                        });
                    },
                    "Issue Token"
                }
            }
            if !issued_secret().is_empty() {
                div {
                    class: "card mono",
                    style: "margin-top: 12px; background: rgba(99,102,241,0.12); border: 1px solid #6366f1; padding: 10px; word-break: break-all;",
                    "{issued_secret}"
                }
            }
            if !status_msg().is_empty() {
                div { class: "kpi-meta", style: "margin-top: 8px;", "{status_msg}" }
            }
        }

        div { class: "card",
            match &*tokens_res.read_unchecked() {
                None => rsx! { div { "Loading tokens..." } },
                Some(Err(e)) => rsx! { div { class: "badge badge-err", "Error: {e}" } },
                Some(Ok(list)) if list.is_empty() => rsx! { div { class: "kpi-meta", "No scoped tokens issued yet." } },
                Some(Ok(list)) => rsx! {
                    table {
                        thead {
                            tr { th { "Name" } th { "Prefix" } th { "Scope" } th { "Created" } th { "Action" } }
                        }
                        tbody {
                            for t in list.iter() {
                                {
                                    let tid = t.id.clone();
                                    rsx! {
                                        tr {
                                            td { "{t.name}" }
                                            td { class: "mono", "{t.token_prefix}..." }
                                            td {
                                                if t.is_admin { span { class: "badge badge-err", "Admin" } }
                                                if t.public_proxy_read { span { class: "badge badge-ok", "Public Read" } }
                                            }
                                            td { class: "mono", "{t.created_at}" }
                                            td {
                                                button {
                                                    class: "btn",
                                                    onclick: move |_| {
                                                        let id = tid.clone();
                                                        spawn(async move {
                                                            let _ = revoke_token_rpc(id).await;
                                                            tokens_res.restart();
                                                        });
                                                    },
                                                    "Revoke"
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
