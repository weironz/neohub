use super::i18n::{t, use_lang};
use crate::rpc::{
    create_project_rpc, create_token_rpc, fetch_audit_events, fetch_projects, fetch_tokens,
    revoke_token_rpc, CreateProjectInput, CreateTokenInput,
};
use dioxus::prelude::*;
use neohub_types::format_bytes;

#[component]
pub fn ProjectsPage() -> Element {
    let lang = use_lang();
    let mut projects_res = use_resource(fetch_projects);
    let mut name = use_signal(String::new);
    let mut visibility = use_signal(|| "private".to_string());
    let mut kind = use_signal(|| "hosted".to_string());
    let mut quota_gb = use_signal(String::new);
    let mut status_msg = use_signal(String::new);

    rsx! {
        h1 { class: "page-title", "{t(lang, \"项目与配额 (RBAC)\", \"Projects & RBAC\")}" }
        p { class: "page-sub", "{t(lang, \"多租户命名空间、可见性策略与存储容量配额\", \"Multi-tenant namespaces, visibility policies, and storage quotas\")}" }

        div { class: "card", style: "margin-bottom: 16px;",
            h3 { style: "margin-top:0;", "{t(lang, \"创建项目\", \"Create Project\")}" }
            div { class: "row", style: "flex-wrap: wrap; gap: 10px;",
                input {
                    class: "input",
                    "aria-label": t(lang, "项目命名空间", "Project namespace"),
                    placeholder: t(lang, "命名空间（如 tenant-acme）", "Namespace (e.g. tenant-acme)"),
                    value: "{name}",
                    oninput: move |e| name.set(e.value()),
                }
                select {
                    class: "input",
                    "aria-label": t(lang, "可见性", "Visibility"),
                    value: "{visibility}",
                    onchange: move |e| visibility.set(e.value()),
                    option { value: "private", "{t(lang, \"私有\", \"Private\")}" }
                    option { value: "public", "{t(lang, \"公开\", \"Public\")}" }
                }
                select {
                    class: "input",
                    "aria-label": t(lang, "项目类型", "Project kind"),
                    value: "{kind}",
                    onchange: move |e| kind.set(e.value()),
                    option { value: "hosted", "{t(lang, \"私有托管\", \"Hosted\")}" }
                    option { value: "proxy", "{t(lang, \"代理缓存\", \"Proxy\")}" }
                }
                input {
                    class: "input",
                    style: "width: 150px;",
                    "aria-label": t(lang, "存储配额（GiB，可选）", "Storage quota (GiB, optional)"),
                    placeholder: t(lang, "配额 GiB（可选）", "Quota GiB (opt)"),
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
                                    status_msg.set(format!("{}: {}", t(lang, "已创建项目", "Created project"), p.name));
                                    name.set(String::new());
                                    projects_res.restart();
                                }
                                Err(e) => status_msg.set(format!("{}: {e}", t(lang, "错误", "Error"))),
                            }
                        });
                    },
                    "{t(lang, \"创建\", \"Create\")}"
                }
            }
            if !status_msg().is_empty() {
                div { class: "kpi-meta", role: "status", style: "margin-top: 8px;", "{status_msg}" }
            }
        }

        div { class: "card",
            match &*projects_res.read_unchecked() {
                None => rsx! {
                    div { class: "skeleton",
                        div { class: "skeleton-line", style: "width: 40%;" }
                        div { class: "skeleton-line", style: "width: 70%;" }
                        div { class: "skeleton-line", style: "width: 55%;" }
                    }
                },
                Some(Err(e)) => rsx! { div { class: "badge badge-err", "{t(lang, \"错误\", \"Error\")}: {e}" } },
                Some(Ok(list)) if list.is_empty() => rsx! { div { class: "kpi-meta", "{t(lang, \"暂无项目。\", \"No projects yet.\")}" } },
                Some(Ok(list)) => rsx! {
                    div { class: "table-wrap",
                    table {
                        thead {
                            tr {
                                th { "{t(lang, \"命名空间\", \"Namespace\")}" }
                                th { "{t(lang, \"类型\", \"Kind\")}" }
                                th { "{t(lang, \"可见性\", \"Visibility\")}" }
                                th { "{t(lang, \"配额\", \"Quota\")}" }
                            }
                        }
                        tbody {
                            for p in list.iter() {
                                tr {
                                    td { class: "mono", "{p.name}" }
                                    td { span { class: "badge", "{p.kind.as_str()}" } }
                                    td { span { class: "badge badge-accent", "{p.visibility.as_str()}" } }
                                    td {
                                        "{p.quota_limit_bytes.map(|q| format_bytes(q.max(0) as u64)).unwrap_or_else(|| t(lang, \"无限制\", \"Unlimited\").into())}"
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
pub fn TokensPage() -> Element {
    let lang = use_lang();
    let mut tokens_res = use_resource(fetch_tokens);
    let mut name = use_signal(String::new);
    let mut ttl_hours = use_signal(|| "24".to_string());
    let mut is_admin = use_signal(|| false);
    let mut public_read = use_signal(|| true);
    let mut projects_spec = use_signal(String::new);
    let mut issued_secret = use_signal(String::new);
    let mut status_msg = use_signal(String::new);

    rsx! {
        h1 { class: "page-title", "{t(lang, \"访问令牌\", \"Access Tokens\")}" }
        p { class: "page-sub", "{t(lang, \"用于推理节点、CLI 与 CI 流水线的 SHA-256 哈希作用域令牌 (nh_*)\", \"SHA-256 hashed nh_* scoped tokens for workloads and CI pipelines\")}" }

        div { class: "card", style: "margin-bottom: 16px;",
            h3 { style: "margin-top:0;", "{t(lang, \"签发作用域令牌\", \"Issue Scoped Token\")}" }
            div { class: "row", style: "flex-wrap: wrap; gap: 10px;",
                input {
                    class: "input",
                    "aria-label": t(lang, "令牌名称", "Token name"),
                    placeholder: t(lang, "令牌名称（如 pod-inst-acme）", "Token name (e.g. pod-inst-acme)"),
                    value: "{name}",
                    oninput: move |e| name.set(e.value()),
                }
                input {
                    class: "input",
                    style: "width: 120px;",
                    "aria-label": t(lang, "有效期（小时）", "TTL in hours"),
                    placeholder: t(lang, "有效期（小时）", "TTL hours"),
                    value: "{ttl_hours}",
                    oninput: move |e| ttl_hours.set(e.value()),
                }
                input {
                    class: "input",
                    style: "width: 260px;",
                    "aria-label": t(lang, "项目权限", "Project permissions"),
                    placeholder: t(lang, "项目权限（如 team:read,write）", "Projects (e.g. tenant-acme:read,write)"),
                    value: "{projects_spec}",
                    oninput: move |e| projects_spec.set(e.value()),
                }
                label { class: "row", style: "gap: 6px; font-size: 13px;",
                    input {
                        r#type: "checkbox",
                        checked: public_read(),
                        onchange: move |e| public_read.set(e.checked()),
                    }
                    "{t(lang, \"公开代理只读\", \"Public Read\")}"
                }
                label { class: "row", style: "gap: 6px; font-size: 13px;",
                    input {
                        r#type: "checkbox",
                        checked: is_admin(),
                        onchange: move |e| is_admin.set(e.checked()),
                    }
                    "{t(lang, \"管理员\", \"Admin\")}"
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
                                    status_msg.set(format!(
                                        "{}: '{}' ({})",
                                        t(lang, "已签发令牌", "Issued"),
                                        resp.name,
                                        t(lang, "明文仅展示一次，请立即复制保存", "copy secret now — shown once")
                                    ));
                                    name.set(String::new());
                                    tokens_res.restart();
                                }
                                Err(e) => status_msg.set(format!("{}: {e}", t(lang, "错误", "Error"))),
                            }
                        });
                    },
                    "{t(lang, \"签发令牌\", \"Issue Token\")}"
                }
            }
            if !issued_secret().is_empty() {
                div {
                    class: "card mono",
                    role: "status",
                    style: "margin-top: 12px; background: var(--accent-bg); border: 1px solid var(--accent); padding: 10px; word-break: break-all; color: var(--heading);",
                    "{issued_secret}"
                }
            }
            if !status_msg().is_empty() {
                div { class: "kpi-meta", role: "status", style: "margin-top: 8px;", "{status_msg}" }
            }
        }

        div { class: "card",
            match &*tokens_res.read_unchecked() {
                None => rsx! {
                    div { class: "skeleton",
                        div { class: "skeleton-line", style: "width: 55%;" }
                        div { class: "skeleton-line", style: "width: 40%;" }
                        div { class: "skeleton-line", style: "width: 70%;" }
                        div { class: "skeleton-line", style: "width: 50%;" }
                    }
                },
                Some(Err(e)) => rsx! { div { class: "badge badge-err", "{t(lang, \"错误\", \"Error\")}: {e}" } },
                Some(Ok(list)) if list.is_empty() => rsx! { div { class: "kpi-meta", "{t(lang, \"尚未签发任何令牌。\", \"No scoped tokens issued yet.\")}" } },
                Some(Ok(list)) => rsx! {
                    div { class: "table-wrap",
                    table {
                        thead {
                            tr {
                                th { "{t(lang, \"名称\", \"Name\")}" }
                                th { "{t(lang, \"前缀\", \"Prefix\")}" }
                                th { "{t(lang, \"权限范围\", \"Scope\")}" }
                                th { "{t(lang, \"创建时间\", \"Created\")}" }
                                th { "{t(lang, \"操作\", \"Action\")}" }
                            }
                        }
                        tbody {
                            for t_rec in list.iter() {
                                {
                                    let tid = t_rec.id.clone();
                                    rsx! {
                                        tr {
                                            td { "{t_rec.name}" }
                                            td { class: "mono", "{t_rec.token_prefix}..." }
                                            td {
                                                if t_rec.is_admin { span { class: "badge badge-err", "{t(lang, \"管理员\", \"Admin\")}" } }
                                                if t_rec.public_proxy_read { span { class: "badge badge-ok", "{t(lang, \"公开只读\", \"Public Read\")}" } }
                                            }
                                            td { class: "mono", "{&t_rec.created_at[..19.min(t_rec.created_at.len())]}" }
                                            td {
                                                button {
                                                    class: "btn btn-sm btn-danger",
                                                    onclick: move |_| {
                                                        let id = tid.clone();
                                                        spawn(async move {
                                                            let _ = revoke_token_rpc(id).await;
                                                            tokens_res.restart();
                                                        });
                                                    },
                                                    "{t(lang, \"吊销\", \"Revoke\")}"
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
}

#[component]
pub fn AuditPage() -> Element {
    let lang = use_lang();
    let mut filter = use_signal(String::new);
    let events_res = use_resource(move || {
        let f = filter();
        async move { fetch_audit_events((!f.is_empty()).then_some(f)).await }
    });
    rsx! {
        div { class: "row", style: "justify-content: space-between; margin-bottom: 16px;",
            div {
                h1 { class: "page-title", "{t(lang, \"审计日志\", \"Audit Logs\")}" }
                p { class: "page-sub", style: "margin-bottom:0;", "{t(lang, \"仓库访问、LFS 上传、账号与权限变更及拒绝记录\", \"Repository access, LFS pushes, account/RBAC changes, and denied attempts\")}" }
            }
            input {
                class: "input",
                "aria-label": t(lang, "按动作过滤审计日志", "Filter audit logs by action"),
                placeholder: t(lang, "按动作过滤（如 repo.pull）", "Filter action (e.g. repo.pull)"),
                value: "{filter}",
                oninput: move |e| filter.set(e.value()),
            }
        }
        div { class: "card",
            match &*events_res.read_unchecked() {
                None => rsx! {
                    div { class: "skeleton",
                        div { class: "skeleton-line", style: "width: 45%;" }
                        div { class: "skeleton-line", style: "width: 65%;" }
                        div { class: "skeleton-line", style: "width: 35%;" }
                        div { class: "skeleton-line", style: "width: 55%;" }
                    }
                },
                Some(Err(e)) => rsx! { div { class: "badge badge-err", "{t(lang, \"错误\", \"Error\")}: {e}" } },
                Some(Ok(list)) if list.is_empty() => rsx! { div { class: "kpi-meta", "{t(lang, \"暂无审计记录。\", \"No audit events recorded yet.\")}" } },
                Some(Ok(list)) => rsx! {
                    div { class: "table-wrap",
                    table {
                        thead {
                            tr {
                                th { "{t(lang, \"时间\", \"Time\")}" }
                                th { "{t(lang, \"动作\", \"Action\")}" }
                                th { "{t(lang, \"仓库\", \"Repo\")}" }
                                th { "{t(lang, \"状态码\", \"Status\")}" }
                                th { "{t(lang, \"传输量\", \"Bytes\")}" }
                                th { "{t(lang, \"令牌\", \"Token\")}" }
                            }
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
}
