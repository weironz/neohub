use super::i18n::{t, use_lang};
use super::timer_sleep;
use super::Route;
use super::ApiClientExt;
use crate::rpc::{
    create_project_rpc, create_token_rpc, fetch_audit_events, fetch_projects, fetch_tokens,
    revoke_token_rpc, CreateProjectInput, CreateTokenInput,
};
use dioxus::prelude::*;
use neohub_types::{
    format_bytes, CreateRobotAccountResponse, IssueTokenRequest, RobotAccountSummary, TokenScopes,
};
use std::collections::BTreeMap;
use std::time::Duration;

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
                                    td { class: "mono",
                                        Link {
                                            to: Route::ProjectDetail { name: p.name.clone() },
                                            "{p.name}"
                                        }
                                    }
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

        RobotAccountsSection {}
    }
}

#[component]
pub fn AuditPage() -> Element {
    let lang = use_lang();
    let mut action_input = use_signal(String::new);
    let mut project_input = use_signal(String::new);
    let mut action_filter = use_signal(String::new);
    let mut project_filter = use_signal(String::new);
    let mut action_gen = use_signal(|| 0u64);
    let mut project_gen = use_signal(|| 0u64);
    let mut page = use_signal(|| 1i64);
    let mut page_size = use_signal(|| 50i64);

    // 300ms debounce with generation counters so stale delayed tasks are dropped.
    use_effect(move || {
        let val = action_input();
        let my_gen = *action_gen.peek() + 1;
        action_gen.set(my_gen);
        spawn(async move {
            timer_sleep(Duration::from_millis(300)).await;
            if action_gen() == my_gen && *action_filter.peek() != val {
                action_filter.set(val);
                page.set(1);
            }
        });
    });
    use_effect(move || {
        let val = project_input();
        let my_gen = *project_gen.peek() + 1;
        project_gen.set(my_gen);
        spawn(async move {
            timer_sleep(Duration::from_millis(300)).await;
            if project_gen() == my_gen && *project_filter.peek() != val {
                project_filter.set(val);
                page.set(1);
            }
        });
    });

    let mut events_res = use_resource(move || {
        let a = action_filter();
        let p = project_filter();
        let pg = page();
        let ps = page_size();
        async move {
            fetch_audit_events(
                (!a.trim().is_empty()).then_some(a),
                (!p.trim().is_empty()).then_some(p),
                Some(pg),
                Some(ps),
            )
            .await
        }
    });

    let (total, effective_ps) = match &*events_res.read_unchecked() {
        Some(Ok(dto)) => (dto.total.max(0), dto.page_size.max(1)),
        _ => (0, page_size().max(1)),
    };
    let pages = ((total + effective_ps - 1) / effective_ps).max(1);
    let cur_page = page();
    let can_prev = cur_page > 1 && events_res.read_unchecked().is_some();
    let can_next = cur_page * effective_ps < total && events_res.read_unchecked().is_some();

    rsx! {
        div { class: "row", style: "justify-content: space-between; margin-bottom: 16px; flex-wrap: wrap; gap: 10px;",
            div {
                h1 { class: "page-title", "{t(lang, \"审计日志\", \"Audit Logs\")}" }
                p { class: "page-sub", style: "margin-bottom:0;", "{t(lang, \"仓库访问、LFS 上传、账号与权限变更及拒绝记录\", \"Repository access, LFS pushes, account/RBAC changes, and denied attempts\")}" }
            }
            div { class: "row", style: "flex-wrap: wrap; gap: 8px;",
                input {
                    class: "input",
                    "aria-label": t(lang, "按动作前缀过滤审计日志", "Filter audit logs by action prefix"),
                    placeholder: t(lang, "动作前缀（如 repo.pull）", "Action prefix (e.g. repo.pull)"),
                    value: "{action_input}",
                    oninput: move |e| action_input.set(e.value()),
                }
                input {
                    class: "input",
                    "aria-label": t(lang, "按项目或仓库过滤审计日志", "Filter audit logs by project or repo"),
                    placeholder: t(lang, "项目/仓库前缀", "Project/repo prefix"),
                    value: "{project_input}",
                    oninput: move |e| project_input.set(e.value()),
                }
                select {
                    class: "input",
                    style: "width: auto;",
                    "aria-label": t(lang, "每页条数", "Rows per page"),
                    value: "{page_size}",
                    onchange: move |e| {
                        if let Ok(v) = e.value().parse::<i64>() {
                            page_size.set(v);
                            page.set(1);
                        }
                    },
                    option { value: "20", "20" }
                    option { value: "50", "50" }
                    option { value: "100", "100" }
                }
                button {
                    class: "btn btn-sm",
                    onclick: move |_| events_res.restart(),
                    "{t(lang, \"刷新\", \"Refresh\")}"
                }
            }
        }
        div { class: "card", role: "status",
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
                Some(Ok(dto)) if dto.items.is_empty() => rsx! { div { class: "kpi-meta", "{t(lang, \"暂无审计记录。\", \"No audit events recorded yet.\")}" } },
                Some(Ok(dto)) => rsx! {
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
                            for ev in dto.items.iter() {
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
        div { class: "row", style: "justify-content: space-between; margin-top: 12px; flex-wrap: wrap; gap: 8px;",
            div { class: "kpi-meta",
                "{t(lang, \"第 \", \"Page \")}{cur_page}{t(lang, \" / \", \" of \")}{pages}{t(lang, \" 页 · 共 \", \" · \")}{total}{t(lang, \" 条\", \" total\")}"
            }
            div { class: "row", style: "gap: 8px;",
                button {
                    class: "btn btn-sm",
                    disabled: !can_prev,
                    onclick: move |_| page.set((page() - 1).max(1)),
                    "{t(lang, \"上一页\", \"Prev\")}"
                }
                button {
                    class: "btn btn-sm",
                    disabled: !can_next,
                    onclick: move |_| page.set(page() + 1),
                    "{t(lang, \"下一页\", \"Next\")}"
                }
            }
        }
    }
}

// ── Robot Accounts (CI / automation machine identities) ──
//
// The governance page authenticates with the signed session cookie, so robot
// management talks to the admin REST endpoints (`/api/v1/admin/robots*`)
// directly via `dioxus_fullstack::reqwest` instead of the rpc.rs server fns.
// On the server (SSR) render pass the fetch is skipped (`cfg!(target_arch =
// "wasm32")` guard): the skeleton renders and the client hydrates + fetches.

/// Parse the project-permission spec used by the token forms:
/// `ns1:read,write;ns2:read` -> BTreeMap. Mirrors rpc.rs `create_token_rpc`.
fn parse_projects_spec(spec: &str) -> BTreeMap<String, Vec<String>> {
    let mut projects = BTreeMap::new();
    for part in spec.split(';') {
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
    projects
}

async fn robots_rest<T: serde::de::DeserializeOwned>(
    req: dioxus_fullstack::reqwest::RequestBuilder,
) -> Result<T, String> {
    let resp = req.send().await.map_err(|e| e.to_string())?;
    let status = resp.status();
    let text = resp.text().await.map_err(|e| e.to_string())?;
    if !status.is_success() {
        return Err(format!("HTTP {status}: {text}"));
    }
    serde_json::from_str(&text).map_err(|e| e.to_string())
}

async fn rest_no_content(req: dioxus_fullstack::reqwest::RequestBuilder) -> Result<bool, String> {
    let resp = req.send().await.map_err(|e| e.to_string())?;
    let status = resp.status();
    if !status.is_success() {
        let text = resp.text().await.unwrap_or_default();
        return Err(format!("HTTP {status}: {text}"));
    }
    Ok(status == StatusCode::OK)
}

#[component]
pub fn RobotAccountsSection() -> Element {
    let lang = use_lang();
    let mut robots: Signal<Option<Result<Vec<RobotAccountSummary>, String>>> = use_signal(|| None);
    let mut refresh = use_signal(|| 0u32);
    let mut name = use_signal(String::new);
    let mut description = use_signal(String::new);
    let mut public_read = use_signal(|| true);
    let mut projects_spec = use_signal(String::new);
    let mut submitting = use_signal(|| false);
    let mut issued_secret = use_signal(String::new);
    let mut status_msg = use_signal(String::new);
    let mut status_is_err = use_signal(|| false);
    let mut confirm_delete = use_signal(|| Option::<String>::None);

    // Client-only load: on the server render pass this spawns a no-op so SSR
    // HTML shows the loading skeleton; the client fetches after hydration.
    use_effect(move || {
        let _ = refresh();
        spawn(async move {
            if !cfg!(target_arch = "wasm32") {
                return;
            }
            let client = dioxus_fullstack::reqwest::Client::new();
            let res: Result<Vec<RobotAccountSummary>, String> =
                robots_rest(client.api_get("/api/v1/admin/robots")).await;
            robots.set(Some(res));
        });
    });

    // A pending delete confirmation is invalidated by any list refresh.
    use_effect(move || {
        let _ = refresh();
        confirm_delete.set(None);
    });

    // Long helper copy kept out of the rsx formatted segment (parser-safe).
    let robot_sub: String = t(
        lang,
        "面向 CI/自动化的机器身份：无密码登录，仅通过 nh_r_* 作用域令牌访问；项目权限格式 ns:read,write，分号分隔多个项目。",
        "Machine identities for CI/automation: no password login, scoped nh_r_* tokens only; project perms use ns:read,write, semicolon-separated.",
    )
    .to_string();

    rsx! {
        div { class: "card", style: "margin-bottom: 16px;",
            h3 { style: "margin-top:0;", "{t(lang, \"机器人账号\", \"Robot Accounts\")}" }
            p { class: "kpi-meta", style: "margin:0 0 12px;", "{robot_sub}" }
            div { class: "row", style: "flex-wrap: wrap; gap: 10px;",
                input {
                    class: "input",
                    "aria-label": t(lang, "机器人名称", "Robot name"),
                    placeholder: t(lang, "名称（如 ci-deploy-bot）", "Name (e.g. ci-deploy-bot)"),
                    value: "{name}",
                    oninput: move |e| name.set(e.value()),
                }
                input {
                    class: "input",
                    style: "width: 220px;",
                    "aria-label": t(lang, "描述", "Description"),
                    placeholder: t(lang, "描述（可选）", "Description (opt)"),
                    value: "{description}",
                    oninput: move |e| description.set(e.value()),
                }
                input {
                    class: "input",
                    style: "width: 260px;",
                    "aria-label": t(lang, "项目权限", "Project permissions"),
                    placeholder: t(lang, "项目权限（如 tenant-acme:read,write）", "Projects (e.g. tenant-acme:read,write)"),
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
                button {
                    class: "btn btn-primary",
                    disabled: name().trim().is_empty() || submitting(),
                    onclick: move |_| {
                        let n = name().trim().to_string();
                        if n.is_empty() || submitting() {
                            return;
                        }
                        submitting.set(true);
                        let desc = description().trim().to_string();
                        let pr = public_read();
                        let spec = projects_spec();
                        spawn(async move {
                            let scopes = TokenScopes {
                                is_admin: false,
                                public_proxy_read: pr,
                                global: vec![],
                                projects: parse_projects_spec(&spec),
                            };
                            let client = dioxus_fullstack::reqwest::Client::new();
                            let body = serde_json::json!({
                                "name": n,
                                "description": if desc.is_empty() { None } else { Some(desc) },
                                "scopes": scopes,
                            });
                            let res: Result<CreateRobotAccountResponse, String> =
                                robots_rest(client.api_post("/api/v1/admin/robots").json(&body)).await;
                            match res {
                                Ok(resp) => {
                                    if let Some(tok) = resp.token {
                                        issued_secret.set(tok.token);
                                    }
                                    status_is_err.set(false);
                                    status_msg.set(format!(
                                        "{}: '{}' ({})",
                                        t(lang, "已创建机器人", "Created robot"),
                                        resp.robot.name,
                                        t(lang, "明文令牌仅展示一次，请立即复制保存", "copy secret now — shown once")
                                    ));
                                    name.set(String::new());
                                    description.set(String::new());
                                    projects_spec.set(String::new());
                                    refresh += 1;
                                }
                                Err(e) => {
                                    status_is_err.set(true);
                                    status_msg.set(format!("{}: {e}", t(lang, "错误", "Error")));
                                }
                            }
                            submitting.set(false);
                        });
                    },
                    if submitting() {
                        "{t(lang, \"创建中...\", \"Creating...\")}"
                    } else {
                        "{t(lang, \"创建机器人\", \"Create Robot\")}"
                    }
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
                div {
                    class: if status_is_err() { "badge badge-err" } else { "kpi-meta" },
                    role: "status",
                    style: "margin-top: 8px;",
                    "{status_msg}"
                }
            }
        }

        div { class: "card",
            match &*robots.read_unchecked() {
                None => rsx! {
                    div { class: "skeleton",
                        div { class: "skeleton-line", style: "width: 45%;" }
                        div { class: "skeleton-line", style: "width: 60%;" }
                        div { class: "skeleton-line", style: "width: 35%;" }
                    }
                },
                Some(Err(e)) => rsx! { div { class: "badge badge-err", "{t(lang, \"错误\", \"Error\")}: {e}" } },
                Some(Ok(list)) if list.is_empty() => rsx! {
                    div { class: "kpi-meta", "{t(lang, \"暂无机器人账号。\", \"No robot accounts yet.\")}" }
                },
                Some(Ok(list)) => rsx! {
                    div { class: "table-wrap",
                    table {
                        thead {
                            tr {
                                th { "{t(lang, \"名称\", \"Name\")}" }
                                th { "{t(lang, \"描述\", \"Description\")}" }
                                th { "{t(lang, \"创建时间\", \"Created\")}" }
                                th { "{t(lang, \"令牌数\", \"Tokens\")}" }
                                th { "{t(lang, \"操作\", \"Actions\")}" }
                            }
                        }
                        tbody {
                            for r in list.iter() {
                                {
                                    let rid = r.id.to_string();
                                    let rname = r.name.clone();
                                    let rid_issue = rid.clone();
                                    let rid_del = rid.clone();
                                    let created = r.created_at.format("%Y-%m-%d %H:%M:%S").to_string();
                                    rsx! {
                                        tr {
                                            td { class: "mono", "{r.name}" }
                                            td { "{r.description.as_deref().unwrap_or(\"-\")}" }
                                            td { class: "mono", "{created}" }
                                            td { "{r.token_count}" }
                                            td { class: "row", style: "gap: 6px;",
                                                button {
                                                    class: "btn btn-sm",
                                                    onclick: move |_| {
                                                        let id = rid_issue.clone();
                                                        let tok_name = format!("{}-tok", rname.clone());
                                                        spawn(async move {
                                                            let client = dioxus_fullstack::reqwest::Client::new();
                                                            let body = serde_json::json!(IssueTokenRequest {
                                                                name: tok_name,
                                                                ttl_seconds: None,
                                                                scopes: TokenScopes {
                                                                    is_admin: false,
                                                                    public_proxy_read: true,
                                                                    global: vec![],
                                                                    projects: BTreeMap::new(),
                                                                },
                                                                user_id: None,
                                                            });
                                                            let res: Result<neohub_types::IssueTokenResponse, String> =
                                                                robots_rest(
                                                                    client.api_post(format!("/api/v1/admin/robots/{id}/tokens")).json(&body),
                                                                )
                                                                .await;
                                                            match res {
                                                                Ok(tok) => {
                                                                    issued_secret.set(tok.token);
                                                                    status_is_err.set(false);
                                                                    status_msg.set(format!(
                                                                        "{}: '{}' ({})",
                                                                        t(lang, "已签发令牌", "Issued"),
                                                                        tok.name,
                                                                        t(lang, "明文仅展示一次，请立即复制保存", "copy secret now — shown once")
                                                                    ));
                                                                }
                                                                Err(e) => {
                                                                    status_is_err.set(true);
                                                                    status_msg.set(format!("{}: {e}", t(lang, "错误", "Error")));
                                                                }
                                                            }
                                                            refresh += 1;
                                                        });
                                                    },
                                                    "{t(lang, \"签发令牌\", \"Issue Token\")}"
                                                }
                                                if confirm_delete() == Some(rid.clone()) {
                                                    button {
                                                        class: "btn btn-sm btn-danger",
                                                        onclick: move |_| {
                                                            confirm_delete.set(None);
                                                            let id = rid_del.clone();
                                                            spawn(async move {
                                                                let client = dioxus_fullstack::reqwest::Client::new();
                                                                match rest_no_content(client.api_delete(format!("/api/v1/admin/robots/{id}"))).await {
                                                                    Ok(true) => {
                                                                        status_is_err.set(false);
                                                                        status_msg.set(t(lang, "机器人已删除（其令牌已级联吊销）", "Robot deleted (its tokens were revoked).").to_string());
                                                                    }
                                                                    Ok(false) => {
                                                                        status_is_err.set(true);
                                                                        status_msg.set(t(lang, "机器人不存在", "Robot not found.").to_string());
                                                                    }
                                                                    Err(e) => {
                                                                        status_is_err.set(true);
                                                                        status_msg.set(format!("{}: {e}", t(lang, "错误", "Error")));
                                                                    }
                                                                }
                                                                refresh += 1;
                                                            });
                                                        },
                                                        "{t(lang, \"确认删除?\", \"Confirm delete?\")}"
                                                    }
                                                } else {
                                                    button {
                                                        class: "btn btn-sm btn-danger",
                                                        onclick: move |_| {
                                                            confirm_delete.set(Some(rid.clone()));
                                                            let mut cc = confirm_delete;
                                                            let id = rid.clone();
                                                            spawn(async move {
                                                                timer_sleep(Duration::from_secs(4)).await;
                                                                if cc() == Some(id) {
                                                                    cc.set(None);
                                                                }
                                                            });
                                                        },
                                                        "{t(lang, \"删除\", \"Delete\")}"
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
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_projects_spec_handles_empty_and_noise() {
        assert!(parse_projects_spec("").is_empty());
        assert!(parse_projects_spec("  ;  ").is_empty());
        assert!(parse_projects_spec("no-colon-here").is_empty());
    }

    #[test]
    fn parse_projects_spec_parses_ns_and_perms() {
        let m = parse_projects_spec(" tenant-acme:Read,write ; team-b:admin ");
        assert_eq!(
            m.get("tenant-acme").map(|v| v.as_slice()),
            Some(&["read".to_string(), "write".to_string()][..])
        );
        assert_eq!(
            m.get("team-b").map(|v| v.as_slice()),
            Some(&["admin".to_string()][..])
        );
        assert_eq!(m.len(), 2);
    }

    #[test]
    fn parse_projects_spec_drops_empty_names_or_perms() {
        assert!(parse_projects_spec("ns:").is_empty());
        assert!(parse_projects_spec(":read").is_empty());
    }
}
