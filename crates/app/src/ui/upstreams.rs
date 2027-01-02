//! Registry (upstream) management page aligned with MatrixHub "仓库管理".
//!
//! Talks to the same-origin admin REST API (`/api/v1/admin/registries*`) with
//! the admin session cookie, mirroring the pattern used by
//! `profile.rs` / `governance.rs::RobotAccountsSection`.

use super::i18n::{t, use_lang};
use super::ApiClientExt;
use dioxus::prelude::*;

/// Row returned by `GET /api/v1/admin/registries` (never contains the token).
#[derive(Debug, Clone, PartialEq, serde::Deserialize)]
struct RegistryItem {
    id: String,
    name: String,
    description: Option<String>,
    kind: String,
    endpoint_url: String,
    username: Option<String>,
    has_token: bool,
    insecure: bool,
    priority: i32,
    is_enabled: bool,
    health_status: String,
    concurrency_limit: i32,
    created_at: String,
}

#[derive(Debug, Clone, PartialEq, serde::Deserialize)]
struct PingResult {
    healthy: bool,
    latency_ms: u64,
    message: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
enum ModalState {
    None,
    Create,
    Edit(String),
}

fn kind_label(kind: &str) -> String {
    match kind.to_ascii_lowercase().as_str() {
        "huggingface" => "Hugging Face".to_string(),
        "modelscope" => "ModelScope".to_string(),
        "neohub" => "NeoHub".to_string(),
        other => other.to_string(),
    }
}

fn health_badge_class(health: &str) -> &'static str {
    match health {
        "healthy" => "badge badge-ok",
        "degraded" => "badge badge-warn",
        "down" => "badge badge-err",
        _ => "badge",
    }
}

/// Truncate an RFC3339 timestamp to `YYYY-MM-DD HH:MM` (string-only, avoids
/// browser timezone surprises).
fn format_created_at(s: &str) -> String {
    let head: String = s.chars().take(16).collect();
    head.replace('T', " ")
}

fn extract_error(text: &str) -> String {
    serde_json::from_str::<serde_json::Value>(text)
        .ok()
        .and_then(|v| {
            v.get("error")
                .and_then(|e| e.as_str())
                .map(|s| s.to_string())
        })
        .unwrap_or_else(|| text.trim().to_string())
}

async fn registry_rest<T: serde::de::DeserializeOwned>(
    req: dioxus_fullstack::reqwest::RequestBuilder,
) -> Result<T, String> {
    let resp = req.send().await.map_err(|e| e.to_string())?;
    let status = resp.status();
    let text = resp.text().await.map_err(|e| e.to_string())?;
    if !status.is_success() {
        return Err(extract_error(&text));
    }
    serde_json::from_str(&text).map_err(|e| e.to_string())
}

#[component]
pub fn UpstreamsPage() -> Element {
    let lang = use_lang();

    let mut list: Signal<Option<Result<Vec<RegistryItem>, String>>> = use_signal(|| None);
    let mut refresh = use_signal(|| 0u32);
    let mut search = use_signal(String::new);
    let mut notice = use_signal(|| Option::<(bool, String)>::None);

    // ---- create / edit modal ----
    let mut modal = use_signal(|| ModalState::None);
    let mut delete_target = use_signal(|| Option::<(String, String)>::None);
    let mut f_kind = use_signal(|| "huggingface".to_string());
    let mut f_name = use_signal(String::new);
    let mut f_desc = use_signal(String::new);
    let mut f_endpoint = use_signal(|| "https://huggingface.co".to_string());
    let mut f_username = use_signal(String::new);
    let mut f_token = use_signal(String::new);
    let mut f_show_token = use_signal(|| false);
    let mut f_verify_cert = use_signal(|| true);
    let mut f_priority = use_signal(|| "100".to_string());
    let mut f_enabled = use_signal(|| true);
    let mut f_concurrency = use_signal(|| 16i32);

    let mut busy = use_signal(|| false);
    let mut ping_busy = use_signal(|| false);
    let mut ping_msg = use_signal(String::new);
    let mut ping_ok = use_signal(|| false);
    let mut form_err = use_signal(String::new);

    // Client-only load: SSR renders the skeleton, then the browser hydrates
    // and fetches with the admin session cookie.
    use_effect(move || {
        let _ = refresh();
        spawn(async move {
            if !cfg!(target_arch = "wasm32") {
                return;
            }
            let client = dioxus_fullstack::reqwest::Client::new();
            let res: Result<Vec<RegistryItem>, String> =
                registry_rest(client.api_get("/api/v1/admin/registries")).await;
            list.set(Some(res));
        });
    });

    let search_term = search().trim().to_ascii_lowercase();
    let modal_state = modal();
    let is_edit_modal = matches!(modal_state, ModalState::Edit(_));
    let modal_title = if is_edit_modal {
        t(lang, "编辑目标仓库", "Edit Registry")
    } else {
        t(lang, "创建目标仓库", "Create Registry")
    };
    let endpoint_placeholder = match f_kind().as_str() {
        "neohub" => "http://<neohub-host>:18080",
        "modelscope" => "https://modelscope.cn",
        _ => "https://huggingface.co",
    };
    let modal_edit_id: Option<String> = match &modal_state {
        ModalState::Edit(id) => Some(id.clone()),
        _ => None,
    };
    let edit_id_ping = modal_edit_id.clone();
    let edit_id_save = modal_edit_id;

    rsx! {
        h1 { class: "page-title", "{t(lang, \"仓库管理\", \"Registries\")}" }
        p { class: "page-sub",
            "{t(lang, \"管理上游平台与镜像源注册表，支持 Hugging Face、ModelScope 和兄弟 NeoHub，内置连通性测试与凭据管理。\", \"Manage upstream platform and mirror registries across Hugging Face, ModelScope and peer NeoHub, with built-in connectivity tests and credential management.\")}"
        }

        // ---- toolbar ----
        div { class: "row", style: "margin-bottom: 14px; flex-wrap: wrap; gap: 10px;",
            input {
                class: "input",
                style: "flex: 1; min-width: 220px; max-width: 360px;",
                "aria-label": t(lang, "请输入仓库名称搜索", "Search registries by name"),
                placeholder: t(lang, "请输入仓库名称搜索", "Search registries by name"),
                value: "{search}",
                oninput: move |e| search.set(e.value()),
            }
            div { style: "flex: 1;" }
            button {
                class: "btn",
                r#type: "button",
                onclick: move |_| refresh += 1,
                "{t(lang, \"刷新\", \"Refresh\")}"
            }
            button {
                class: "btn btn-primary",
                r#type: "button",
                onclick: move |_| {
                    f_kind.set("huggingface".to_string());
                    f_name.set(String::new());
                    f_desc.set(String::new());
                    f_endpoint.set("https://huggingface.co".to_string());
                    f_username.set(String::new());
                    f_token.set(String::new());
                    f_show_token.set(false);
                    f_verify_cert.set(true);
                    f_priority.set("100".to_string());
                    f_enabled.set(true);
                    f_concurrency.set(16);
                    form_err.set(String::new());
                    ping_msg.set(String::new());
                    ping_ok.set(false);
                    modal.set(ModalState::Create);
                },
                "{t(lang, \"创建目标仓库\", \"Create Registry\")}"
            }
        }

        if let Some((is_err, msg)) = notice() {
            div {
                class: if is_err { "badge badge-err" } else { "badge badge-ok" },
                role: "status",
                style: "display: inline-block; margin-bottom: 12px; white-space: normal;",
                "{msg}"
            }
        }

        // ---- registry table ----
        div { class: "card",
            match &*list.read_unchecked() {
                None => rsx! {
                    div { class: "skeleton",
                        div { class: "skeleton-line", style: "width: 45%;" }
                        div { class: "skeleton-line", style: "width: 65%;" }
                        div { class: "skeleton-line", style: "width: 35%;" }
                        div { class: "skeleton-line", style: "width: 55%;" }
                    }
                },
                Some(Err(e)) => rsx! {
                    div { class: "badge badge-err", role: "status", "{t(lang, \"错误\", \"Error\")}: {e}" }
                },
                Some(Ok(items)) => {
                    let filtered: Vec<&RegistryItem> = items
                        .iter()
                        .filter(|it| {
                            search_term.is_empty()
                                || it.name.to_ascii_lowercase().contains(&search_term)
                        })
                        .collect();
                    if items.is_empty() {
                        rsx! {
                            div { class: "kpi-meta",
                                "{t(lang, \"暂无目标仓库，点击「创建目标仓库」开始。\", \"No registries yet. Click \\\"Create Registry\\\" to add one.\")}"
                            }
                        }
                    } else if filtered.is_empty() {
                        rsx! {
                            div { class: "kpi-meta",
                                "{t(lang, \"未找到匹配的仓库。\", \"No registries match your search.\")}"
                            }
                        }
                    } else {
                        rsx! {
                            div { class: "table-wrap",
                                table {
                                    thead {
                                        tr {
                                            th { "{t(lang, \"目标仓库\", \"Registry\")}" }
                                            th { "{t(lang, \"状态\", \"Status\")}" }
                                            th { "{t(lang, \"目标URL\", \"URL\")}" }
                                            th { "{t(lang, \"提供者\", \"Provider\")}" }
                                            th { "{t(lang, \"验证远程证书\", \"Verify TLS\")}" }
                                            th { "{t(lang, \"认证\", \"Auth\")}" }
                                            th { "{t(lang, \"创建时间\", \"Created\")}" }
                                            th { "{t(lang, \"操作\", \"Actions\")}" }
                                        }
                                    }
                                    tbody {
                                        for it in filtered.iter() {
                                            {
                                                let item = (*it).clone();
                                                let hcls = health_badge_class(&item.health_status);
                                                let health_text = match item.health_status.as_str() {
                                                    "healthy" => t(lang, "健康", "Healthy").to_string(),
                                                    "degraded" => t(lang, "降级", "Degraded").to_string(),
                                                    "down" => t(lang, "不可用", "Down").to_string(),
                                                    other => other.to_string(),
                                                };
                                                let created_txt = format_created_at(&item.created_at);
                                                let has_username = item
                                                    .username
                                                    .as_deref()
                                                    .is_some_and(|u| !u.is_empty());
                                                let has_credential = item.has_token || has_username;
                                                let edit_item = item.clone();
                                                let del_id = item.id.clone();
                                                let del_name = item.name.clone();
                                                rsx! {
                                                    tr {
                                                        td {
                                                            div { style: "font-weight: 600;", "{item.name}" }
                                                            if let Some(desc) = item.description.as_deref().filter(|d| !d.trim().is_empty()) {
                                                                div { class: "kpi-meta", "{desc}" }
                                                            }
                                                        }
                                                        td {
                                                            span { class: "{hcls}", "{health_text}" }
                                                            if !item.is_enabled {
                                                                span { class: "badge badge-warn", "{t(lang, \"已禁用\", \"Disabled\")}" }
                                                            }
                                                        }
                                                        td { class: "mono", style: "max-width: 280px; word-break: break-all;", "{item.endpoint_url}" }
                                                        td {
                                                            span { class: "badge badge-accent", "{kind_label(&item.kind)}" }
                                                        }
                                                        td {
                                                            if item.insecure {
                                                                span { class: "badge badge-warn", "{t(lang, \"未验证\", \"Unverified\")}" }
                                                            } else {
                                                                span { class: "badge badge-ok", "{t(lang, \"已验证\", \"Verified\")}" }
                                                            }
                                                        }
                                                        td {
                                                            if has_credential {
                                                                span { class: "badge", "basic" }
                                                                if let Some(un) = item.username.as_deref().filter(|u| !u.is_empty()) {
                                                                    span { class: "mono", "{un}" }
                                                                }
                                                            } else {
                                                                span { class: "kpi-meta", "-" }
                                                            }
                                                        }
                                                        td { class: "mono", "{created_txt}" }
                                                        td {
                                                            div { class: "cell-actions",
                                                                button {
                                                                    class: "link-btn",
                                                                    r#type: "button",
                                                                    onclick: move |_| {
                                                                        f_kind.set(edit_item.kind.clone());
                                                                        f_name.set(edit_item.name.clone());
                                                                        f_desc.set(edit_item.description.clone().unwrap_or_default());
                                                                        f_endpoint.set(edit_item.endpoint_url.clone());
                                                                        f_username.set(edit_item.username.clone().unwrap_or_default());
                                                                        f_token.set(String::new());
                                                                        f_show_token.set(false);
                                                                        f_verify_cert.set(!edit_item.insecure);
                                                                        f_priority.set(edit_item.priority.to_string());
                                                                        f_enabled.set(edit_item.is_enabled);
                                                                        f_concurrency.set(edit_item.concurrency_limit);
                                                                        form_err.set(String::new());
                                                                        ping_msg.set(String::new());
                                                                        ping_ok.set(false);
                                                                        modal.set(ModalState::Edit(edit_item.id.clone()));
                                                                    },
                                                                    "{t(lang, \"编辑\", \"Edit\")}"
                                                                }
                                                                button {
                                                                    class: "link-btn danger",
                                                                    r#type: "button",
                                                                    onclick: move |_| {
                                                                        delete_target.set(Some((del_id.clone(), del_name.clone())));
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

        // ---- create / edit drawer ----
        if modal_state != ModalState::None {
            div {
                class: "drawer-backdrop",
                onclick: move |_| modal.set(ModalState::None),
            }
            div {
                class: "drawer-panel",
                role: "dialog",
                "aria-modal": "true",
                div { class: "drawer-head",
                    h3 { style: "margin: 0;", "{modal_title}" }
                    button {
                        class: "link-btn",
                        r#type: "button",
                        "aria-label": t(lang, "关闭", "Close"),
                        onclick: move |_| modal.set(ModalState::None),
                        "×"
                    }
                }
                div { class: "stack",
                    div {
                        label { class: "field-label", r#for: "reg-kind", "{t(lang, \"提供者\", \"Provider\")}" }
                        select {
                            id: "reg-kind",
                            class: "input",
                            style: "width: 100%;",
                            value: "{f_kind}",
                            onchange: move |e| f_kind.set(e.value()),
                            option { value: "huggingface", "Hugging Face" }
                            option { value: "modelscope", "ModelScope" }
                            option { value: "neohub", "NeoHub" }
                        }
                    }
                    div {
                        label { class: "field-label", r#for: "reg-name",
                            "{t(lang, \"仓库名称\", \"Registry Name\")}"
                            span { class: "char-count", "{f_name().chars().count()}/50" }
                        }
                        input {
                            id: "reg-name",
                            class: "input",
                            style: "width: 100%;",
                            maxlength: "50",
                            placeholder: t(lang, "请输入仓库名称", "Enter registry name"),
                            value: "{f_name}",
                            oninput: move |e| f_name.set(e.value()),
                        }
                    }
                    div {
                        label { class: "field-label", r#for: "reg-desc",
                            "{t(lang, \"描述\", \"Description\")}"
                            span { class: "char-count", "{f_desc().chars().count()}/50" }
                        }
                        input {
                            id: "reg-desc",
                            class: "input",
                            style: "width: 100%;",
                            maxlength: "50",
                            placeholder: t(lang, "可选描述", "Optional description"),
                            value: "{f_desc}",
                            oninput: move |e| f_desc.set(e.value()),
                        }
                    }
                    div {
                        label { class: "field-label", r#for: "reg-endpoint", "{t(lang, \"仓库基础地址\", \"Base URL\")}" }
                        input {
                            id: "reg-endpoint",
                            class: "input",
                            style: "width: 100%;",
                            placeholder: endpoint_placeholder,
                            value: "{f_endpoint}",
                            oninput: move |e| f_endpoint.set(e.value()),
                        }
                        div { class: "role-hint", style: "margin-top: 4px;",
                            "{t(lang, \"请输入上游平台或镜像服务的基础地址\", \"Enter the base URL of the upstream platform or mirror service\")}"
                        }
                    }
                    div {
                        label { class: "field-label", r#for: "reg-username", "{t(lang, \"用户名\", \"Username\")}" }
                        input {
                            id: "reg-username",
                            class: "input",
                            style: "width: 100%;",
                            placeholder: t(lang, "用户名（可选）", "Username (optional)"),
                            value: "{f_username}",
                            oninput: move |e| f_username.set(e.value()),
                        }
                        div { class: "role-hint", style: "margin-top: 4px;",
                            "{t(lang, \"若拉取私有模型，请输入目标仓库的用户名和访问密钥，支持机器人账号\", \"For private models, enter the target registry username and access key; bot accounts are supported\")}"
                        }
                    }
                    div {
                        label { class: "field-label", r#for: "reg-token", "{t(lang, \"访问密钥\", \"Access Key\")}" }
                        div { class: "row", style: "flex-wrap: nowrap;",
                            input {
                                id: "reg-token",
                                class: "input",
                                style: "flex: 1;",
                                r#type: if f_show_token() { "text" } else { "password" },
                                placeholder: if is_edit_modal {
                                    t(lang, "留空表示不修改", "Leave blank to keep unchanged")
                                } else {
                                    t(lang, "请输入访问密钥（可选）", "Enter access key (optional)")
                                },
                                value: "{f_token}",
                                oninput: move |e| f_token.set(e.value()),
                            }
                            button {
                                class: "btn btn-sm",
                                r#type: "button",
                                onclick: move |_| f_show_token.set(!f_show_token()),
                                if f_show_token() {
                                    "{t(lang, \"隐藏\", \"Hide\")}"
                                } else {
                                    "{t(lang, \"显示\", \"Show\")}"
                                }
                            }
                        }
                    }
                    div {
                        label { class: "check-row", style: "margin: 4px 0 0;",
                            input {
                                r#type: "checkbox",
                                checked: f_verify_cert(),
                                onchange: move |e| f_verify_cert.set(e.checked()),
                            }
                            span { "{t(lang, \"验证远程证书\", \"Verify remote certificate\")}" }
                        }
                        div { class: "role-hint",
                            "{t(lang, \"如果远程实例使用自签或非信任证书，不要勾选此项\", \"Uncheck this if the remote instance uses a self-signed or untrusted certificate\")}"
                        }
                    }
                    div { class: "row", style: "align-items: flex-end; gap: 16px;",
                        div { style: "flex: 1;",
                            label { class: "field-label", r#for: "reg-priority", "{t(lang, \"优先级\", \"Priority\")}" }
                            input {
                                id: "reg-priority",
                                class: "input",
                                style: "width: 100%;",
                                r#type: "number",
                                value: "{f_priority}",
                                oninput: move |e| f_priority.set(e.value()),
                            }
                        }
                        div { style: "padding-bottom: 6px;",
                            label { class: "check-row", style: "margin: 0;",
                                input {
                                    r#type: "checkbox",
                                    checked: f_enabled(),
                                    onchange: move |e| f_enabled.set(e.checked()),
                                }
                                span { "{t(lang, \"启用\", \"Enabled\")}" }
                            }
                        }
                    }
                }

                if !form_err().is_empty() {
                    div {
                        class: "badge badge-err",
                        role: "alert",
                        style: "display: block; margin-top: 12px; white-space: normal;",
                        "{form_err}"
                    }
                }

                div { class: "modal-actions",
                    if ping_busy() {
                        span { class: "kpi-meta", style: "margin-right: auto;",
                            span { class: "spinner" }
                            " {t(lang, \"正在测试连接...\", \"Testing connection...\")}"
                        }
                    } else if !ping_msg().is_empty() {
                        span {
                            class: if ping_ok() { "badge badge-ok" } else { "badge badge-err" },
                            role: "status",
                            style: "margin-right: auto; white-space: normal;",
                            "{ping_msg}"
                        }
                    }
                    button {
                        class: "btn",
                        r#type: "button",
                        onclick: move |_| modal.set(ModalState::None),
                        "{t(lang, \"取消\", \"Cancel\")}"
                    }
                    button {
                        class: "btn",
                        r#type: "button",
                        disabled: ping_busy() || busy(),
                        onclick: move |_| {
                            if ping_busy() || busy() {
                                return;
                            }
                            let endpoint = f_endpoint().trim().trim_end_matches('/').to_string();
                            if endpoint.is_empty() {
                                form_err.set(t(lang, "请输入仓库基础地址", "Base URL is required").to_string());
                                return;
                            }
                            let lower = endpoint.to_ascii_lowercase();
                            if !(lower.starts_with("http://") || lower.starts_with("https://")) {
                                form_err.set(t(lang, "基础地址必须以 http:// 或 https:// 开头", "Base URL must start with http:// or https://").to_string());
                                return;
                            }
                            form_err.set(String::new());
                            ping_msg.set(String::new());
                            ping_busy.set(true);
                            let kind_v = f_kind();
                            let username_v = f_username().trim().to_string();
                            let token_v = f_token().trim().to_string();
                            let insecure_v = !f_verify_cert();
                            let edit_id: Option<String> = edit_id_ping.clone();
                            spawn(async move {
                                if !cfg!(target_arch = "wasm32") {
                                    ping_busy.set(false);
                                    return;
                                }
                                let username_opt: Option<String> =
                                    (!username_v.is_empty()).then_some(username_v);
                                let token_opt: Option<String> =
                                    (!token_v.is_empty()).then_some(token_v);
                                let client = dioxus_fullstack::reqwest::Client::new();
                                let body = serde_json::json!({
                                    "id": edit_id,
                                    "kind": kind_v,
                                    "endpoint_url": endpoint,
                                    "username": username_opt,
                                    "token": token_opt,
                                    "insecure": insecure_v,
                                });
                                let res: Result<PingResult, String> = registry_rest(
                                    client.api_post("/api/v1/admin/registries/ping").json(&body),
                                )
                                .await;
                                match res {
                                    Ok(p) => {
                                        if p.healthy {
                                            ping_ok.set(true);
                                            ping_msg.set(format!(
                                                "{} · {} ms",
                                                t(lang, "连接成功", "Connection succeeded"),
                                                p.latency_ms
                                            ));
                                        } else {
                                            ping_ok.set(false);
                                            let reason = p
                                                .message
                                                .unwrap_or_else(|| t(lang, "连接失败", "Connection failed").to_string());
                                            ping_msg.set(format!(
                                                "{}: {}",
                                                t(lang, "连接失败", "Connection failed"),
                                                reason
                                            ));
                                        }
                                    }
                                    Err(e) => {
                                        ping_ok.set(false);
                                        ping_msg.set(format!("{}: {e}", t(lang, "连接失败", "Connection failed")));
                                    }
                                }
                                ping_busy.set(false);
                            });
                        },
                        "{t(lang, \"测试连接\", \"Test Connection\")}"
                    }
                    button {
                        class: "btn btn-primary",
                        r#type: "button",
                        disabled: busy() || ping_busy(),
                        onclick: move |_| {
                            if busy() || ping_busy() {
                                return;
                            }
                            let name = f_name().trim().to_string();
                            let desc = f_desc().trim().to_string();
                            let endpoint = f_endpoint().trim().trim_end_matches('/').to_string();
                            let username = f_username().trim().to_string();
                            let token = f_token().trim().to_string();
                            if name.is_empty() {
                                form_err.set(t(lang, "请输入仓库名称", "Registry name is required").to_string());
                                return;
                            }
                            if name.chars().count() > 50 {
                                form_err.set(t(lang, "仓库名称不能超过 50 个字符", "Registry name must be at most 50 characters").to_string());
                                return;
                            }
                            if desc.chars().count() > 50 {
                                form_err.set(t(lang, "描述不能超过 50 个字符", "Description must be at most 50 characters").to_string());
                                return;
                            }
                            if endpoint.is_empty() {
                                form_err.set(t(lang, "请输入仓库基础地址", "Base URL is required").to_string());
                                return;
                            }
                            let lower = endpoint.to_ascii_lowercase();
                            if !(lower.starts_with("http://") || lower.starts_with("https://")) {
                                form_err.set(t(lang, "基础地址必须以 http:// 或 https:// 开头", "Base URL must start with http:// or https://").to_string());
                                return;
                            }
                            let priority: i32 = f_priority().trim().parse().unwrap_or(100);
                            let kind_v = f_kind();
                            let insecure_v = !f_verify_cert();
                            let enabled_v = f_enabled();
                            let concurrency_v = f_concurrency();
                            let desc_opt: Option<String> = (!desc.is_empty()).then_some(desc);
                            let username_opt: Option<String> = (!username.is_empty()).then_some(username);
                            let token_opt: Option<String> = (!token.is_empty()).then_some(token);
                            let edit_id: Option<String> = edit_id_save.clone();
                            form_err.set(String::new());
                            busy.set(true);
                            spawn(async move {
                                if !cfg!(target_arch = "wasm32") {
                                    busy.set(false);
                                    return;
                                }
                                let client = dioxus_fullstack::reqwest::Client::new();
                                let body = serde_json::json!({
                                    "name": name,
                                    "description": desc_opt,
                                    "kind": kind_v,
                                    "endpoint_url": endpoint,
                                    "username": username_opt,
                                    "token": token_opt,
                                    "insecure": insecure_v,
                                    "priority": priority,
                                    "is_enabled": enabled_v,
                                    "concurrency_limit": concurrency_v,
                                });
                                let res: Result<RegistryItem, String> = match &edit_id {
                                    Some(id) => {
                                        registry_rest(
                                            client.api_put(format!("/api/v1/admin/registries/{id}")).json(&body),
                                        )
                                        .await
                                    }
                                    None => {
                                        registry_rest(
                                            client.api_post("/api/v1/admin/registries").json(&body),
                                        )
                                        .await
                                    }
                                };
                                busy.set(false);
                                match res {
                                    Ok(saved) => {
                                        let msg = if edit_id.is_some() {
                                            t(lang, "已更新目标仓库", "Registry updated")
                                        } else {
                                            t(lang, "已创建目标仓库", "Registry created")
                                        };
                                        modal.set(ModalState::None);
                                        notice.set(Some((false, format!("{msg}: {}", saved.name))));
                                        refresh += 1;
                                    }
                                    Err(e) => {
                                        form_err.set(e);
                                    }
                                }
                            });
                        },
                        if busy() {
                            "{t(lang, \"保存中...\", \"Saving...\")}"
                        } else {
                            "{t(lang, \"确定\", \"Confirm\")}"
                        }
                    }
                }
            }
        }

        // ---- delete confirmation drawer ----
        if let Some((del_id, del_name)) = delete_target() {
            div {
                class: "drawer-backdrop",
                onclick: move |_| delete_target.set(None),
            }
            div {
                class: "drawer-panel",
                style: "max-width: 440px;",
                role: "dialog",
                "aria-modal": "true",
                div { class: "drawer-head",
                    h3 { style: "margin: 0;", "{t(lang, \"删除目标仓库\", \"Delete Registry\")}" }
                    button {
                        class: "link-btn",
                        r#type: "button",
                        "aria-label": t(lang, "关闭", "Close"),
                        onclick: move |_| delete_target.set(None),
                        "×"
                    }
                }
                p {
                    "{t(lang, \"确定要删除目标仓库 \", \"Are you sure you want to delete registry \")}{del_name}{t(lang, \" 吗？\", \"?\")}"
                }
                div { class: "modal-actions",
                    button {
                        class: "btn",
                        r#type: "button",
                        onclick: move |_| delete_target.set(None),
                        "{t(lang, \"取消\", \"Cancel\")}"
                    }
                    button {
                        class: "btn btn-danger",
                        r#type: "button",
                        disabled: busy(),
                        onclick: move |_| {
                            if busy() {
                                return;
                            }
                            busy.set(true);
                            let id = del_id.clone();
                            spawn(async move {
                                if !cfg!(target_arch = "wasm32") {
                                    busy.set(false);
                                    return;
                                }
                                let client = dioxus_fullstack::reqwest::Client::new();
                                let res: Result<serde_json::Value, String> = registry_rest(
                                    client.api_delete(format!("/api/v1/admin/registries/{id}")),
                                )
                                .await;
                                busy.set(false);
                                delete_target.set(None);
                                match res {
                                    Ok(_) => {
                                        notice.set(Some((
                                            false,
                                            t(lang, "目标仓库已删除", "Registry deleted").to_string(),
                                        )));
                                        refresh += 1;
                                    }
                                    Err(e) => {
                                        notice.set(Some((
                                            true,
                                            format!("{}: {e}", t(lang, "删除失败", "Delete failed")),
                                        )));
                                    }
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_created_timestamp_and_kind_labels() {
        assert_eq!(
            format_created_at("2027-01-02T03:04:05.123456Z"),
            "2027-01-02 03:04"
        );
        assert_eq!(format_created_at(""), "");
        assert_eq!(kind_label("huggingface"), "Hugging Face");
        assert_eq!(kind_label("modelscope"), "ModelScope");
        assert_eq!(kind_label("neohub"), "NeoHub");
        assert_eq!(kind_label("other"), "other");
    }

    #[test]
    fn health_badge_classes_and_error_extraction() {
        assert_eq!(health_badge_class("healthy"), "badge badge-ok");
        assert_eq!(health_badge_class("degraded"), "badge badge-warn");
        assert_eq!(health_badge_class("down"), "badge badge-err");
        assert_eq!(health_badge_class("unknown"), "badge");
        assert_eq!(
            extract_error("{\"error\":\"bad request: nope\"}"),
            "bad request: nope"
        );
        assert_eq!(extract_error("  plain text  "), "plain text");
    }
}
