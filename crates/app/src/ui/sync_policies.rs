//! Remote sync policies page (declarative Pull/Push rules).
//!
//! Data is loaded client-side from the admin REST API:
//! - `GET /api/v1/admin/sync-policies`
//! - `GET /api/v1/admin/registries` (best-effort registry dropdowns)

use super::i18n::{t, use_lang, Lang};
use super::ApiClientExt;
use dioxus::prelude::*;
use serde::de::DeserializeOwned;

// ─────────────────────────── DTOs ───────────────────────────

fn default_bandwidth() -> i64 {
    -1
}

#[derive(Debug, Clone, PartialEq, serde::Deserialize, serde::Serialize, Default)]
struct SyncPolicyItem {
    #[serde(default)]
    id: String,
    #[serde(default)]
    name: String,
    #[serde(default)]
    description: Option<String>,
    #[serde(default)]
    policy_type: String,
    #[serde(default)]
    trigger_type: String,
    #[serde(default)]
    cron_expr: Option<String>,
    #[serde(default)]
    source_registry_id: Option<String>,
    #[serde(default)]
    source_registry_name: Option<String>,
    #[serde(default)]
    target_project_name: Option<String>,
    #[serde(default)]
    target_registry_id: Option<String>,
    #[serde(default)]
    target_registry_name: Option<String>,
    #[serde(default)]
    resource_name: Option<String>,
    #[serde(default)]
    resource_types: Vec<String>,
    #[serde(default = "default_bandwidth")]
    bandwidth_kbps: i64,
    #[serde(default)]
    is_overwrite: bool,
    #[serde(default)]
    is_disabled: bool,
    #[serde(default)]
    last_run_at: Option<String>,
    #[serde(default)]
    last_status: Option<String>,
    #[serde(default)]
    last_message: Option<String>,
}

#[derive(Debug, Clone, PartialEq, serde::Deserialize, Default)]
struct RegistryItem {
    #[serde(default)]
    id: String,
    #[serde(default)]
    name: String,
    #[serde(default)]
    kind: String,
}

#[allow(dead_code)]
#[derive(Debug, Clone, serde::Deserialize, Default)]
struct RunPolicyResponse {
    #[serde(default)]
    enqueued: usize,
    #[serde(default)]
    jobs: Vec<String>,
    #[serde(default)]
    message: String,
    #[serde(default)]
    status: Option<String>,
}

// ─────────────────────────── form state ───────────────────────────

#[derive(Debug, Clone, PartialEq)]
struct PolicyForm {
    name: String,
    description: String,
    policy_type: String,
    source_registry_id: String,
    target_registry_id: String,
    target_project_name: String,
    resource_name: String,
    rt_model: bool,
    rt_dataset: bool,
    trigger_type: String,
    cron_expr: String,
    bandwidth_kbps: String,
    is_overwrite: bool,
}

impl Default for PolicyForm {
    fn default() -> Self {
        Self {
            name: String::new(),
            description: String::new(),
            policy_type: "pull".to_string(),
            source_registry_id: String::new(),
            target_registry_id: String::new(),
            target_project_name: String::new(),
            resource_name: String::new(),
            rt_model: true,
            rt_dataset: true,
            trigger_type: "manual".to_string(),
            cron_expr: String::new(),
            bandwidth_kbps: "-1".to_string(),
            is_overwrite: false,
        }
    }
}

impl PolicyForm {
    fn from_item(p: &SyncPolicyItem) -> Self {
        let has_model = p.resource_types.iter().any(|x| x == "model");
        let has_dataset = p.resource_types.iter().any(|x| x == "dataset");
        Self {
            name: p.name.clone(),
            description: p.description.clone().unwrap_or_default(),
            policy_type: if p.policy_type == "push" {
                "push".to_string()
            } else {
                "pull".to_string()
            },
            source_registry_id: p.source_registry_id.clone().unwrap_or_default(),
            target_registry_id: p.target_registry_id.clone().unwrap_or_default(),
            target_project_name: p.target_project_name.clone().unwrap_or_default(),
            resource_name: p.resource_name.clone().unwrap_or_default(),
            // If neither flag is present (unexpected), default to both so the user
            // is not forced to re-pick; otherwise reflect the stored subset.
            rt_model: has_model || !has_dataset,
            rt_dataset: has_dataset || !has_model,
            trigger_type: if p.trigger_type == "scheduled" {
                "scheduled".to_string()
            } else {
                "manual".to_string()
            },
            cron_expr: p.cron_expr.clone().unwrap_or_default(),
            bandwidth_kbps: p.bandwidth_kbps.to_string(),
            is_overwrite: p.is_overwrite,
        }
    }
}

/// Client-side 5-field cron validation (mirrors the server-side validator).
fn is_valid_cron_client(expr: &str) -> bool {
    const RANGES: [(u32, u32); 5] = [(0, 59), (0, 23), (1, 31), (1, 12), (0, 7)];
    let fields: Vec<&str> = expr.split_whitespace().collect();
    if fields.len() != 5 {
        return false;
    }
    for (i, field) in fields.iter().enumerate() {
        let (min, max) = RANGES[i];
        if field.is_empty() {
            return false;
        }
        for part in field.split(',') {
            if part.is_empty() {
                return false;
            }
            let base = match part.split_once('/') {
                Some((b, s)) => match s.parse::<u32>() {
                    Ok(v) if v > 0 => b,
                    _ => return false,
                },
                None => part,
            };
            if base == "*" {
                continue;
            }
            if let Some((a, b)) = base.split_once('-') {
                let a = match a.parse::<u32>() {
                    Ok(v) => v,
                    Err(_) => return false,
                };
                let b = match b.parse::<u32>() {
                    Ok(v) => v,
                    Err(_) => return false,
                };
                if a < min || b > max || a > b {
                    return false;
                }
            } else {
                let v = match base.parse::<u32>() {
                    Ok(v) => v,
                    Err(_) => return false,
                };
                if v < min || v > max {
                    return false;
                }
            }
        }
    }
    true
}

/// Validate the modal form and build the JSON request body for create/update.
fn validate_and_build(f: &PolicyForm, lang: Lang) -> Result<serde_json::Value, String> {
    let name = f.name.trim();
    if name.is_empty() {
        return Err(t(lang, "请填写名称", "Name is required").to_string());
    }
    if name.chars().count() > 64 {
        return Err(t(
            lang,
            "名称不能超过 64 个字符",
            "Name must be at most 64 characters",
        )
        .to_string());
    }

    let mut types: Vec<&str> = Vec::new();
    if f.rt_model {
        types.push("model");
    }
    if f.rt_dataset {
        types.push("dataset");
    }
    if types.is_empty() {
        return Err(t(
            lang,
            "请至少选择一种资源类型",
            "Select at least one resource type",
        )
        .to_string());
    }

    let is_push = f.policy_type == "push";
    if is_push {
        if f.target_registry_id.trim().is_empty() {
            return Err(t(lang, "请选择目标仓库", "Select a target registry").to_string());
        }
    } else if f.source_registry_id.trim().is_empty() {
        return Err(t(lang, "请选择源仓库", "Select a source registry").to_string());
    }
    if f.target_project_name.trim().is_empty() {
        return Err(t(
            lang,
            "请填写目标项目名称",
            "Target project name is required",
        )
        .to_string());
    }

    let bandwidth: i64 = match f.bandwidth_kbps.trim() {
        "" => -1,
        s => match s.parse::<i64>() {
            Ok(v) if v >= -1 => v,
            _ => {
                return Err(t(
                    lang,
                    "带宽限制必须是大于等于 -1 的整数",
                    "Bandwidth limit must be an integer >= -1",
                )
                .to_string())
            }
        },
    };

    let is_scheduled = f.trigger_type == "scheduled";
    let cron = f.cron_expr.trim().to_string();
    if is_scheduled && !is_valid_cron_client(&cron) {
        return Err(t(
            lang,
            "请填写合法的五段式 Cron 表达式",
            "Enter a valid 5-field cron expression",
        )
        .to_string());
    }

    let description = f.description.trim();
    let resource_name = f.resource_name.trim();
    let resource_name_val = if resource_name.is_empty() || resource_name == "*" {
        serde_json::Value::Null
    } else {
        serde_json::json!(resource_name)
    };

    let mut body = serde_json::json!({
        "name": name,
        "description": if description.is_empty() { serde_json::Value::Null } else { serde_json::json!(description) },
        "policy_type": if is_push { "push" } else { "pull" },
        "trigger_type": if is_scheduled { "scheduled" } else { "manual" },
        "cron_expr": if is_scheduled { serde_json::json!(cron) } else { serde_json::Value::Null },
        "target_project_name": f.target_project_name.trim(),
        "resource_name": resource_name_val,
        "resource_types": types,
        "bandwidth_kbps": bandwidth,
        "is_overwrite": f.is_overwrite,
    });
    if let Some(obj) = body.as_object_mut() {
        if is_push {
            obj.insert(
                "target_registry_id".to_string(),
                serde_json::json!(f.target_registry_id.trim()),
            );
            obj.insert("source_registry_id".to_string(), serde_json::Value::Null);
        } else {
            obj.insert(
                "source_registry_id".to_string(),
                serde_json::json!(f.source_registry_id.trim()),
            );
            obj.insert("target_registry_id".to_string(), serde_json::Value::Null);
        }
    }
    Ok(body)
}

fn extract_api_error(status: u16, text: &str) -> String {
    serde_json::from_str::<serde_json::Value>(text)
        .ok()
        .and_then(|v| {
            v.get("error")
                .and_then(|e| e.as_str())
                .map(|s| s.to_string())
        })
        .unwrap_or_else(|| format!("HTTP {status}: {text}"))
}

async fn rest_json<T: DeserializeOwned>(
    req: dioxus_fullstack::reqwest::RequestBuilder,
) -> Result<T, String> {
    let resp = req.send().await.map_err(|e| e.to_string())?;
    let status = resp.status();
    let text = resp.text().await.map_err(|e| e.to_string())?;
    if !status.is_success() {
        return Err(extract_api_error(status.as_u16(), &text));
    }
    serde_json::from_str(&text).map_err(|e| e.to_string())
}

fn format_ts_short(ts: &str) -> String {
    ts.chars().take(19).collect::<String>().replace('T', " ")
}

// ─────────────────────────── page ───────────────────────────

#[component]
pub fn SyncPoliciesPage() -> Element {
    let lang = use_lang();
    let mut policies: Signal<Option<Result<Vec<SyncPolicyItem>, String>>> = use_signal(|| None);
    let mut registries: Signal<Vec<RegistryItem>> = use_signal(Vec::new);
    let mut refresh = use_signal(|| 0u32);
    let mut search = use_signal(String::new);
    let mut notice_msg = use_signal(String::new);
    let mut notice_err = use_signal(|| false);

    let mut modal_open = use_signal(|| false);
    let mut editing_id: Signal<Option<String>> = use_signal(|| None);
    let mut form = use_signal(PolicyForm::default);
    let mut form_err = use_signal(String::new);
    let mut submitting = use_signal(|| false);
    let mut confirm_delete: Signal<Option<(String, String)>> = use_signal(|| None);

    // Fetch policies + registries whenever `refresh` changes.
    use_effect(move || {
        let _ = refresh();
        spawn(async move {
            if !cfg!(target_arch = "wasm32") {
                return;
            }
            let client = dioxus_fullstack::reqwest::Client::new();
            let fetched =
                rest_json::<Vec<SyncPolicyItem>>(client.api_get("/api/v1/admin/sync-policies"))
                    .await;
            policies.set(Some(fetched));
            if let Ok(mut regs) =
                rest_json::<Vec<RegistryItem>>(client.api_get("/api/v1/admin/registries")).await
            {
                regs.sort_by(|a, b| a.name.cmp(&b.name));
                registries.set(regs);
            }
        });
    });

    let mut submit_modal = move || {
        if submitting() {
            return;
        }
        let f = form();
        let editing = editing_id();
        match validate_and_build(&f, lang) {
            Ok(payload) => {
                form_err.set(String::new());
                submitting.set(true);
                spawn(async move {
                    if !cfg!(target_arch = "wasm32") {
                        submitting.set(false);
                        return;
                    }
                    let client = dioxus_fullstack::reqwest::Client::new();
                    let res = match editing.as_deref() {
                        Some(id) => {
                            rest_json::<SyncPolicyItem>(
                                client
                                    .api_put(format!("/api/v1/admin/sync-policies/{id}"))
                                    .json(&payload),
                            )
                            .await
                        }
                        None => {
                            rest_json::<SyncPolicyItem>(
                                client
                                    .api_post("/api/v1/admin/sync-policies")
                                    .json(&payload),
                            )
                            .await
                        }
                    };
                    match res {
                        Ok(saved) => {
                            modal_open.set(false);
                            notice_err.set(false);
                            notice_msg.set(if editing.is_some() {
                                format!(
                                    "{}: {}",
                                    t(lang, "已更新同步规则", "Sync policy updated"),
                                    saved.name
                                )
                            } else {
                                format!(
                                    "{}: {}",
                                    t(lang, "已创建同步规则", "Sync policy created"),
                                    saved.name
                                )
                            });
                            refresh.set(refresh() + 1);
                        }
                        Err(e) => form_err.set(e),
                    }
                    submitting.set(false);
                });
            }
            Err(msg) => form_err.set(msg),
        }
    };

    let search_q = search().trim().to_ascii_lowercase();

    rsx! {
        h1 { class: "page-title", "{t(lang, \"远程同步\", \"Remote Sync\")}" }
        p { class: "page-sub",
            "{t(lang, \"声明式 Pull/Push 同步规则：资源过滤、目标项目、手动/定时触发与带宽设置\", \"Declarative Pull/Push sync rules — resource filters, target project, manual/scheduled triggers and bandwidth settings\")}"
        }

        div { class: "row", style: "justify-content: space-between; align-items: center; flex-wrap: wrap; gap: 10px; margin-bottom: 12px;",
            input {
                class: "input",
                style: "min-width: 240px;",
                r#type: "search",
                "aria-label": t(lang, "搜索同步规则", "Search sync policies"),
                placeholder: t(lang, "请输入名称搜索", "Search by name"),
                value: "{search}",
                oninput: move |e| search.set(e.value()),
            }
            div { class: "row", style: "gap: 8px;",
                button {
                    r#type: "button",
                    class: "btn",
                    onclick: move |_| refresh.set(refresh() + 1),
                    "{t(lang, \"刷新\", \"Refresh\")}"
                }
                button {
                    r#type: "button",
                    class: "btn btn-primary",
                    onclick: move |_| {
                        form.set(PolicyForm::default());
                        editing_id.set(None);
                        form_err.set(String::new());
                        modal_open.set(true);
                    },
                    "{t(lang, \"创建同步规则\", \"Create Sync Policy\")}"
                }
            }
        }

        if !notice_msg().is_empty() {
            div {
                class: if notice_err() { "warn-box" } else { "badge badge-ok" },
                role: "status",
                style: "display: inline-block; margin-bottom: 12px;",
                "{notice_msg}"
            }
        }

        div { class: "card",
            match &*policies.read_unchecked() {
                None => rsx! {
                    div { class: "skeleton",
                        div { class: "skeleton-line", style: "width: 48%;" }
                        div { class: "skeleton-line", style: "width: 72%;" }
                        div { class: "skeleton-line", style: "width: 56%;" }
                    }
                },
                Some(Err(e)) => rsx! {
                    div { class: "badge badge-err", role: "status", "{t(lang, \"错误\", \"Error\")}: {e}" }
                },
                Some(Ok(list)) => {
                    let filtered: Vec<SyncPolicyItem> = list
                        .iter()
                        .filter(|p| search_q.is_empty() || p.name.to_ascii_lowercase().contains(&search_q))
                        .cloned()
                        .collect();
                    rsx! {
                        div { class: "table-wrap",
                            table {
                                thead {
                                    tr {
                                        th { "{t(lang, \"名称\", \"Name\")}" }
                                        th { "{t(lang, \"状态\", \"Status\")}" }
                                        th { "{t(lang, \"源仓库\", \"Source Registry\")}" }
                                        th { "{t(lang, \"同步模式\", \"Sync Mode\")}" }
                                        th { "{t(lang, \"目标仓库：项目名称\", \"Target Registry / Project\")}" }
                                        th { "{t(lang, \"触发模式\", \"Trigger\")}" }
                                        th { "{t(lang, \"带宽\", \"Bandwidth\")}" }
                                        th { "{t(lang, \"操作\", \"Actions\")}" }
                                    }
                                }
                                tbody {
                                    if filtered.is_empty() {
                                        tr {
                                            td { colspan: "8", class: "kpi-meta", style: "text-align: center; padding: 18px 8px;",
                                                "{t(lang, \"暂无同步规则数据\", \"No sync policies yet\")}"
                                            }
                                        }
                                    } else {
                                        for p in filtered.into_iter() {
                                            {
                                                let pid = p.id.clone();
                                                let pname = p.name.clone();
                                                let edit_item = p.clone();
                                                let is_disabled = p.is_disabled;

                                                let status_cls = if p.is_disabled { "badge" } else { "badge badge-ok" };
                                                let status_text = if p.is_disabled {
                                                    t(lang, "禁用", "Disabled")
                                                } else {
                                                    t(lang, "启用", "Enabled")
                                                };
                                                let is_push = p.policy_type == "push";
                                                let source_text = if is_push {
                                                    t(lang, "本机", "Local").to_string()
                                                } else {
                                                    p.source_registry_name
                                                        .clone()
                                                        .unwrap_or_else(|| t(lang, "未知仓库", "Unknown registry").to_string())
                                                };
                                                let mode_cls = if is_push { "badge" } else { "badge badge-accent" };
                                                let mode_text = if is_push { "Push" } else { "Pull" };
                                                let target_text = if is_push {
                                                    format!(
                                                        "{} / {}",
                                                        p.target_registry_name
                                                            .clone()
                                                            .unwrap_or_else(|| t(lang, "未知仓库", "Unknown registry").to_string()),
                                                        p.target_project_name.clone().unwrap_or_default()
                                                    )
                                                } else {
                                                    p.target_project_name
                                                        .clone()
                                                        .unwrap_or_else(|| "-".to_string())
                                                };
                                                let trigger_text = if p.trigger_type == "scheduled" {
                                                    t(lang, "定时", "Scheduled")
                                                } else {
                                                    t(lang, "手动", "Manual")
                                                };
                                                let cron_text = p.cron_expr.clone();
                                                let bw_text = if p.bandwidth_kbps < 0 {
                                                    t(lang, "无限制", "Unlimited").to_string()
                                                } else {
                                                    format!("{} Kbps", p.bandwidth_kbps)
                                                };
                                                let last_run_text = p.last_run_at.as_deref().map(|ts| {
                                                    let status = p.last_status.clone().unwrap_or_default();
                                                    if status.is_empty() {
                                                        format_ts_short(ts)
                                                    } else {
                                                        format!("{} · {}", format_ts_short(ts), status)
                                                    }
                                                });

                                                let run_id = pid.clone();
                                                let toggle_id = pid.clone();
                                                let delete_id = pid.clone();
                                                let delete_name = pname.clone();
                                                let toggle_next_disabled = !p.is_disabled;

                                                rsx! {
                                                    tr {
                                                        td {
                                                            div { style: "font-weight: 600; color: var(--heading);", "{pname}" }
                                                            if let Some(desc) = p.description.clone().filter(|d| !d.is_empty()) {
                                                                div { class: "kpi-meta", style: "font-size: 0.78rem;", "{desc}" }
                                                            }
                                                            if let Some(run) = last_run_text {
                                                                div { class: "kpi-meta", style: "font-size: 0.74rem;", "{t(lang, \"最近运行\", \"Last run\")}: {run}" }
                                                            }
                                                        }
                                                        td { span { class: "{status_cls}", "{status_text}" } }
                                                        td { "{source_text}" }
                                                        td { span { class: "{mode_cls}", "{mode_text}" } }
                                                        td { "{target_text}" }
                                                        td {
                                                            div { "{trigger_text}" }
                                                            if let Some(cron) = cron_text {
                                                                div { class: "mono kpi-meta", style: "font-size: 0.74rem;", "{cron}" }
                                                            }
                                                        }
                                                        td { "{bw_text}" }
                                                        td {
                                                            div { class: "cell-actions",
                                                                button {
                                                                    r#type: "button",
                                                                    class: "link-btn",
                                                                    onclick: move |_| {
                                                                        form.set(PolicyForm::from_item(&edit_item));
                                                                        editing_id.set(Some(edit_item.id.clone()));
                                                                        form_err.set(String::new());
                                                                        modal_open.set(true);
                                                                    },
                                                                    "{t(lang, \"编辑\", \"Edit\")}"
                                                                }
                                                                button {
                                                                    r#type: "button",
                                                                    class: "link-btn",
                                                                    onclick: move |_| {
                                                                        let id = run_id.clone();
                                                                        spawn(async move {
                                                                            if !cfg!(target_arch = "wasm32") {
                                                                                return;
                                                                            }
                                                                            let client = dioxus_fullstack::reqwest::Client::new();
                                                                            match rest_json::<RunPolicyResponse>(
                                                                                client.api_post(format!("/api/v1/admin/sync-policies/{id}/run")),
                                                                            )
                                                                            .await
                                                                            {
                                                                                Ok(r) => {
                                                                                    notice_err.set(false);
                                                                                    notice_msg.set(format!(
                                                                                        "{}: {} · {}",
                                                                                        t(lang, "同步已触发", "Sync triggered"),
                                                                                        r.enqueued,
                                                                                        r.message
                                                                                    ));
                                                                                }
                                                                                Err(e) => {
                                                                                    notice_err.set(true);
                                                                                    notice_msg.set(format!(
                                                                                        "{}: {e}",
                                                                                        t(lang, "同步失败", "Sync failed")
                                                                                    ));
                                                                                }
                                                                            }
                                                                            refresh.set(refresh() + 1);
                                                                        });
                                                                    },
                                                                    "{t(lang, \"同步\", \"Sync\")}"
                                                                }
                                                                button {
                                                                    r#type: "button",
                                                                    class: "link-btn",
                                                                    onclick: move |_| {
                                                                        let id = toggle_id.clone();
                                                                        spawn(async move {
                                                                            if !cfg!(target_arch = "wasm32") {
                                                                                return;
                                                                            }
                                                                            let client = dioxus_fullstack::reqwest::Client::new();
                                                                            let body = serde_json::json!({ "is_disabled": toggle_next_disabled });
                                                                            match rest_json::<SyncPolicyItem>(
                                                                                client
                                                                                    .api_put(format!("/api/v1/admin/sync-policies/{id}/switch"))
                                                                                    .json(&body),
                                                                            )
                                                                            .await
                                                                            {
                                                                                Ok(_) => {
                                                                                    notice_err.set(false);
                                                                                    notice_msg.set(if toggle_next_disabled {
                                                                                        t(lang, "已禁用同步规则", "Sync policy disabled").to_string()
                                                                                    } else {
                                                                                        t(lang, "已启用同步规则", "Sync policy enabled").to_string()
                                                                                    });
                                                                                }
                                                                                Err(e) => {
                                                                                    notice_err.set(true);
                                                                                    notice_msg.set(format!(
                                                                                        "{}: {e}",
                                                                                        t(lang, "操作失败", "Operation failed")
                                                                                    ));
                                                                                }
                                                                            }
                                                                            refresh.set(refresh() + 1);
                                                                        });
                                                                    },
                                                                    if is_disabled {
                                                                        "{t(lang, \"启用\", \"Enable\")}"
                                                                    } else {
                                                                        "{t(lang, \"禁用\", \"Disable\")}"
                                                                    }
                                                                }
                                                                button {
                                                                    r#type: "button",
                                                                    class: "link-btn danger",
                                                                    onclick: move |_| {
                                                                        confirm_delete.set(Some((delete_id.clone(), delete_name.clone())));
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
                },
            }
        }

        // ── create / edit drawer ──
        if modal_open() {
            {
                let f = form();
                let regs = registries();
                let is_push = f.policy_type == "push";
                let is_scheduled = f.trigger_type == "scheduled";
                let desc_len = f.description.chars().count();
                let title = if editing_id().is_some() {
                    t(lang, "编辑同步规则", "Edit Sync Policy")
                } else {
                    t(lang, "创建同步规则", "Create Sync Policy")
                };
                rsx! {
                    button {
                        class: "drawer-backdrop",
                        "aria-label": t(lang, "关闭对话框", "Close dialog"),
                        onclick: move |_| modal_open.set(false),
                    }
                    div {
                        class: "drawer-panel",
                        role: "dialog",
                        aria_modal: "true",
                        aria_label: title,
                        div { class: "drawer-head",
                            h3 { style: "margin: 0;", "{title}" }
                            button {
                                r#type: "button",
                                class: "icon-btn",
                                "aria-label": t(lang, "关闭", "Close"),
                                onclick: move |_| modal_open.set(false),
                                "✕"
                            }
                        }

                        div {
                            label { class: "field-label", r#for: "sp-name",
                                "{t(lang, \"名称\", \"Name\")} *"
                            }
                            input {
                                id: "sp-name",
                                class: "input",
                                style: "width: 100%;",
                                maxlength: "64",
                                placeholder: t(lang, "例如：my-sync-rule", "e.g. my-sync-rule"),
                                value: "{f.name}",
                                oninput: move |e| {
                                    let mut v = form();
                                    v.name = e.value();
                                    form.set(v);
                                },
                            }
                        }

                        div {
                            label { class: "field-label", r#for: "sp-desc",
                                "{t(lang, \"描述\", \"Description\")}"
                                span { class: "char-count", "{desc_len}/50" }
                            }
                            textarea {
                                id: "sp-desc",
                                class: "input",
                                style: "width: 100%;",
                                rows: "2",
                                maxlength: "50",
                                value: "{f.description}",
                                oninput: move |e| {
                                    let mut v = form();
                                    v.description = e.value();
                                    form.set(v);
                                },
                            }
                        }

                        div {
                            label { class: "field-label",
                                "{t(lang, \"同步规则\", \"Sync Rule\")} *"
                            }
                            div { class: "row", style: "gap: 16px;",
                                label { class: "check-row", style: "margin: 0;",
                                    input {
                                        r#type: "radio",
                                        name: "sp-policy-type",
                                        value: "pull",
                                        checked: !is_push,
                                        onchange: move |_| {
                                            let mut v = form();
                                            v.policy_type = "pull".to_string();
                                            form.set(v);
                                        },
                                    }
                                    "Pull"
                                }
                                label { class: "check-row", style: "margin: 0;",
                                    input {
                                        r#type: "radio",
                                        name: "sp-policy-type",
                                        value: "push",
                                        checked: is_push,
                                        onchange: move |_| {
                                            let mut v = form();
                                            v.policy_type = "push".to_string();
                                            form.set(v);
                                        },
                                    }
                                    "Push"
                                }
                            }
                            p { class: "role-hint", style: "margin: 4px 0 0;",
                                if is_push {
                                    "{t(lang, \"把资源由本地推送到远端仓库。\", \"Push resources from local to the remote registry.\")}"
                                } else {
                                    "{t(lang, \"把资源由远端仓库拉到本地。\", \"Pull resources from the remote registry to local.\")}"
                                }
                            }
                        }

                        if is_push {
                            div {
                                label { class: "field-label", r#for: "sp-target-registry",
                                    "{t(lang, \"目标仓库\", \"Target Registry\")} *"
                                }
                                select {
                                    id: "sp-target-registry",
                                    class: "input",
                                    style: "width: 100%;",
                                    value: "{f.target_registry_id}",
                                    onchange: move |e| {
                                        let mut v = form();
                                        v.target_registry_id = e.value();
                                        form.set(v);
                                    },
                                    option { value: "", "{t(lang, \"请选择目标仓库\", \"Select target registry\")}" }
                                    for r in regs.iter() {
                                        option { value: "{r.id}", "{r.name}" }
                                    }
                                }
                                p { class: "role-hint", style: "margin: 4px 0 0;",
                                    "{t(lang, \"需先在仓库管理中创建目标仓库。\", \"Create the target registry in registry management first.\")}"
                                }
                            }
                        } else {
                            div {
                                label { class: "field-label", r#for: "sp-source-registry",
                                    "{t(lang, \"源仓库\", \"Source Registry\")} *"
                                }
                                select {
                                    id: "sp-source-registry",
                                    class: "input",
                                    style: "width: 100%;",
                                    value: "{f.source_registry_id}",
                                    onchange: move |e| {
                                        let mut v = form();
                                        v.source_registry_id = e.value();
                                        form.set(v);
                                    },
                                    option { value: "", "{t(lang, \"请选择源仓库\", \"Select source registry\")}" }
                                    for r in regs.iter() {
                                        option { value: "{r.id}", "{r.name}" }
                                    }
                                }
                                p { class: "role-hint", style: "margin: 4px 0 0;",
                                    "{t(lang, \"需先在仓库管理中创建源仓库。\", \"Create the source registry in registry management first.\")}"
                                }
                            }
                        }

                        div {
                            label { class: "field-label", r#for: "sp-resource-name",
                                "{t(lang, \"资源名称\", \"Resource Name\")}"
                            }
                            input {
                                id: "sp-resource-name",
                                class: "input",
                                style: "width: 100%;",
                                placeholder: t(lang, "例如：deepseek-ai/* 或留空表示全部", "e.g. deepseek-ai/* or leave empty for all"),
                                value: "{f.resource_name}",
                                oninput: move |e| {
                                    let mut v = form();
                                    v.resource_name = e.value();
                                    form.set(v);
                                },
                            }
                            p { class: "role-hint", style: "margin: 4px 0 0;",
                                "{t(lang, \"不填或填 * 表示全部，支持 glob（* 与 ?），精确写法为 命名空间/仓库名\", \"Empty or * matches everything; glob (* and ?) supported; use namespace/repo for an exact resource\")}"
                            }
                        }

                        div {
                            label { class: "field-label",
                                "{t(lang, \"资源类型\", \"Resource Types\")} *"
                            }
                            div { class: "row", style: "gap: 16px;",
                                label { class: "check-row", style: "margin: 0;",
                                    input {
                                        r#type: "checkbox",
                                        checked: f.rt_model,
                                        onchange: move |e| {
                                            let mut v = form();
                                            v.rt_model = e.checked();
                                            form.set(v);
                                        },
                                    }
                                    "{t(lang, \"模型\", \"Model\")}"
                                }
                                label { class: "check-row", style: "margin: 0;",
                                    input {
                                        r#type: "checkbox",
                                        checked: f.rt_dataset,
                                        onchange: move |e| {
                                            let mut v = form();
                                            v.rt_dataset = e.checked();
                                            form.set(v);
                                        },
                                    }
                                    "{t(lang, \"数据集\", \"Dataset\")}"
                                }
                            }
                        }

                        div {
                            label { class: "field-label", r#for: "sp-target-project",
                                "{t(lang, \"目标项目\", \"Target Project\")} *"
                            }
                            input {
                                id: "sp-target-project",
                                class: "input",
                                style: "width: 100%;",
                                placeholder: t(lang, "例如：my-project", "e.g. my-project"),
                                value: "{f.target_project_name}",
                                oninput: move |e| {
                                    let mut v = form();
                                    v.target_project_name = e.value();
                                    form.set(v);
                                },
                            }
                        }

                        div {
                            label { class: "field-label", r#for: "sp-trigger",
                                "{t(lang, \"触发模式\", \"Trigger Mode\")}"
                            }
                            select {
                                id: "sp-trigger",
                                class: "input",
                                style: "width: 100%;",
                                value: "{f.trigger_type}",
                                onchange: move |e| {
                                    let mut v = form();
                                    v.trigger_type = e.value();
                                    form.set(v);
                                },
                                option { value: "manual", "{t(lang, \"手动\", \"Manual\")}" }
                                option { value: "scheduled", "{t(lang, \"定时\", \"Scheduled\")}" }
                            }
                        }

                        if is_scheduled {
                            div {
                                label { class: "field-label", r#for: "sp-cron",
                                    "{t(lang, \"Cron 表达式\", \"Cron Expression\")} *"
                                }
                                input {
                                    id: "sp-cron",
                                    class: "input mono",
                                    style: "width: 100%;",
                                    placeholder: t(lang, "例如：23 16 * * *", "e.g. 23 16 * * *"),
                                    value: "{f.cron_expr}",
                                    oninput: move |e| {
                                        let mut v = form();
                                        v.cron_expr = e.value();
                                        form.set(v);
                                    },
                                }
                                p { class: "role-hint", style: "margin: 4px 0 0;",
                                    "{t(lang, \"五段式 Cron：分钟 小时 日期 月份 星期（UTC）\", \"Five-field cron (minute hour day month weekday, UTC)\")}"
                                }
                            }
                        }

                        div {
                            label { class: "field-label", r#for: "sp-bandwidth",
                                "{t(lang, \"带宽限制\", \"Bandwidth Limit\")}"
                            }
                            input {
                                id: "sp-bandwidth",
                                class: "input",
                                style: "width: 100%;",
                                r#type: "number",
                                min: "-1",
                                step: "1",
                                value: "{f.bandwidth_kbps}",
                                oninput: move |e| {
                                    let mut v = form();
                                    v.bandwidth_kbps = e.value();
                                    form.set(v);
                                },
                            }
                            p { class: "role-hint", style: "margin: 4px 0 0;",
                                "{t(lang, \"单位 Kbps，-1 表示无限制\", \"Unit Kbps; -1 means unlimited\")}"
                            }
                        }

                        div {
                            label { class: "check-row",
                                input {
                                    r#type: "checkbox",
                                    checked: f.is_overwrite,
                                    onchange: move |e| {
                                        let mut v = form();
                                        v.is_overwrite = e.checked();
                                        form.set(v);
                                    },
                                }
                                "{t(lang, \"覆盖已有资源\", \"Overwrite Existing Resources\")}"
                            }
                            p { class: "role-hint", style: "margin: 0;",
                                "{t(lang, \"如果存在相同名称的资源，指定是否覆盖目标上的资源\", \"If a resource with the same name exists, whether to overwrite it at the destination\")}"
                            }
                        }

                        if !form_err().is_empty() {
                            div { class: "warn-box", role: "alert", "{form_err}" }
                        }

                        div { class: "modal-actions",
                            button {
                                r#type: "button",
                                class: "btn",
                                disabled: submitting(),
                                onclick: move |_| modal_open.set(false),
                                "{t(lang, \"取消\", \"Cancel\")}"
                            }
                            button {
                                r#type: "button",
                                class: "btn btn-primary",
                                disabled: submitting(),
                                onclick: move |_| submit_modal(),
                                if submitting() {
                                    "{t(lang, \"提交中...\", \"Submitting...\")}"
                                } else {
                                    "{t(lang, \"确定\", \"Confirm\")}"
                                }
                            }
                        }
                    }
                }
            }
        }

        // ── delete confirmation ──
        if let Some((cid, cname)) = confirm_delete() {
            {
                let confirm_text = format!(
                    "{}{}{}",
                    t(lang, "确定要删除同步规则「", "Delete sync policy \""),
                    cname,
                    t(lang, "」吗？此操作无法撤销。", "\"? This action cannot be undone.")
                );
                rsx! {
                    button {
                        class: "drawer-backdrop",
                        "aria-label": t(lang, "关闭对话框", "Close dialog"),
                        onclick: move |_| confirm_delete.set(None),
                    }
                    div {
                        class: "drawer-panel",
                        role: "dialog",
                        aria_modal: "true",
                        aria_label: t(lang, "删除同步规则", "Delete Sync Policy"),
                        div { class: "drawer-head",
                            h3 { style: "margin: 0;", "{t(lang, \"删除同步规则\", \"Delete Sync Policy\")}" }
                            button {
                                r#type: "button",
                                class: "icon-btn",
                                "aria-label": t(lang, "关闭", "Close"),
                                onclick: move |_| confirm_delete.set(None),
                                "✕"
                            }
                        }
                        p { style: "margin: 8px 0 0;", "{confirm_text}" }
                        div { class: "modal-actions",
                            button {
                                r#type: "button",
                                class: "btn",
                                onclick: move |_| confirm_delete.set(None),
                                "{t(lang, \"取消\", \"Cancel\")}"
                            }
                            button {
                                r#type: "button",
                                class: "btn btn-danger",
                                onclick: move |_| {
                                    let id = cid.clone();
                                    spawn(async move {
                                        if !cfg!(target_arch = "wasm32") {
                                            return;
                                        }
                                        let client = dioxus_fullstack::reqwest::Client::new();
                                        match rest_json::<serde_json::Value>(
                                            client.api_delete(format!("/api/v1/admin/sync-policies/{id}")),
                                        )
                                        .await
                                        {
                                            Ok(_) => {
                                                notice_err.set(false);
                                                notice_msg.set(
                                                    t(lang, "已删除同步规则", "Sync policy deleted").to_string(),
                                                );
                                            }
                                            Err(e) => {
                                                notice_err.set(true);
                                                notice_msg.set(format!(
                                                    "{}: {e}",
                                                    t(lang, "删除失败", "Delete failed")
                                                ));
                                            }
                                        }
                                        confirm_delete.set(None);
                                        refresh.set(refresh() + 1);
                                    });
                                },
                                "{t(lang, \"确定\", \"Confirm\")}"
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
    fn client_cron_validation() {
        assert!(is_valid_cron_client("23 16 * * *"));
        assert!(is_valid_cron_client("*/15 0-6 1,15 * 1-5"));
        assert!(is_valid_cron_client("0 0 * * 7"));
        assert!(!is_valid_cron_client(""));
        assert!(!is_valid_cron_client("23 16 * *"));
        assert!(!is_valid_cron_client("60 * * * *"));
        assert!(!is_valid_cron_client("* * * * 8"));
        assert!(!is_valid_cron_client("*/0 * * * *"));
        assert!(!is_valid_cron_client("a b c d e"));
    }

    #[test]
    fn validate_and_build_pull_rule() {
        let f = PolicyForm {
            name: " my-rule ".into(),
            description: "desc".into(),
            policy_type: "pull".into(),
            source_registry_id: "11111111-1111-7111-8111-111111111111".into(),
            target_project_name: " my-project ".into(),
            resource_name: " deepseek-ai/* ".into(),
            rt_model: true,
            rt_dataset: false,
            trigger_type: "manual".into(),
            cron_expr: "23 16 * * *".into(),
            bandwidth_kbps: "-1".into(),
            is_overwrite: false,
            ..Default::default()
        };
        let v = validate_and_build(&f, Lang::Zh).expect("valid");
        assert_eq!(v["name"], "my-rule");
        assert_eq!(v["policy_type"], "pull");
        assert_eq!(v["trigger_type"], "manual");
        assert_eq!(v["cron_expr"], serde_json::Value::Null);
        assert_eq!(
            v["source_registry_id"],
            "11111111-1111-7111-8111-111111111111"
        );
        assert_eq!(v["target_registry_id"], serde_json::Value::Null);
        assert_eq!(v["target_project_name"], "my-project");
        assert_eq!(v["resource_name"], "deepseek-ai/*");
        assert_eq!(v["resource_types"], serde_json::json!(["model"]));
        assert_eq!(v["bandwidth_kbps"], -1);
    }

    #[test]
    fn validate_and_build_push_rule_and_errors() {
        let f = PolicyForm {
            name: "push-rule".into(),
            policy_type: "push".into(),
            target_registry_id: "22222222-2222-7222-8222-222222222222".into(),
            target_project_name: "remote-proj".into(),
            resource_name: "*".into(),
            rt_model: false,
            rt_dataset: true,
            trigger_type: "scheduled".into(),
            cron_expr: "23 16 * * *".into(),
            bandwidth_kbps: "1024".into(),
            is_overwrite: true,
            ..Default::default()
        };
        let v = validate_and_build(&f, Lang::En).expect("valid push");
        assert_eq!(v["policy_type"], "push");
        assert_eq!(v["trigger_type"], "scheduled");
        assert_eq!(v["cron_expr"], "23 16 * * *");
        assert_eq!(v["source_registry_id"], serde_json::Value::Null);
        assert_eq!(
            v["target_registry_id"],
            "22222222-2222-7222-8222-222222222222"
        );
        assert_eq!(v["resource_name"], serde_json::Value::Null);
        assert_eq!(v["resource_types"], serde_json::json!(["dataset"]));
        assert_eq!(v["bandwidth_kbps"], 1024);
        assert_eq!(v["is_overwrite"], true);

        // Missing name
        let mut bad = f.clone();
        bad.name = "  ".into();
        assert!(validate_and_build(&bad, Lang::En).is_err());

        // Push missing target registry
        let mut bad = f.clone();
        bad.target_registry_id = String::new();
        assert!(validate_and_build(&bad, Lang::En).is_err());

        // Missing target project
        let mut bad = f.clone();
        bad.target_project_name = String::new();
        assert!(validate_and_build(&bad, Lang::En).is_err());

        // No resource type selected
        let mut bad = f.clone();
        bad.rt_dataset = false;
        assert!(validate_and_build(&bad, Lang::En).is_err());

        // Scheduled with invalid cron
        let mut bad = f.clone();
        bad.cron_expr = "not cron".into();
        assert!(validate_and_build(&bad, Lang::En).is_err());

        // Bandwidth below -1
        let mut bad = f.clone();
        bad.bandwidth_kbps = "-2".into();
        assert!(validate_and_build(&bad, Lang::En).is_err());

        // Pull missing source registry
        let mut bad = f;
        bad.policy_type = "pull".into();
        assert!(validate_and_build(&bad, Lang::En).is_err());
    }

    #[test]
    fn form_prefill_roundtrip() {
        let item = SyncPolicyItem {
            id: "id-1".into(),
            name: "rule-1".into(),
            description: Some("desc".into()),
            policy_type: "push".into(),
            trigger_type: "scheduled".into(),
            cron_expr: Some("23 16 * * *".into()),
            source_registry_id: None,
            source_registry_name: None,
            target_project_name: Some("remote-proj".into()),
            target_registry_id: Some("reg-2".into()),
            target_registry_name: Some("peer-b".into()),
            resource_name: Some("team-a/*".into()),
            resource_types: vec!["dataset".into()],
            bandwidth_kbps: 512,
            is_overwrite: true,
            is_disabled: true,
            last_run_at: None,
            last_status: None,
            last_message: None,
        };
        let f = PolicyForm::from_item(&item);
        assert_eq!(f.name, "rule-1");
        assert_eq!(f.description, "desc");
        assert_eq!(f.policy_type, "push");
        assert_eq!(f.trigger_type, "scheduled");
        assert_eq!(f.cron_expr, "23 16 * * *");
        assert_eq!(f.target_registry_id, "reg-2");
        assert_eq!(f.source_registry_id, "");
        assert_eq!(f.target_project_name, "remote-proj");
        assert_eq!(f.resource_name, "team-a/*");
        assert!(!f.rt_model);
        assert!(f.rt_dataset);
        assert_eq!(f.bandwidth_kbps, "512");
        assert!(f.is_overwrite);

        let v = validate_and_build(&f, Lang::Zh).expect("prefill still valid");
        assert_eq!(v["name"], "rule-1");
        assert_eq!(v["is_overwrite"], true);
        assert_eq!(v["resource_types"], serde_json::json!(["dataset"]));
    }

    #[test]
    fn api_error_extraction() {
        assert_eq!(
            extract_api_error(409, r#"{"error":"conflict: name"}"#),
            "conflict: name"
        );
        assert_eq!(extract_api_error(500, "boom"), "HTTP 500: boom");
    }
}
