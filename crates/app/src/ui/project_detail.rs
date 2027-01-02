//! Project detail page: model repositories / project members / settings.
//!
//! Data is loaded over the admin REST endpoints in `crate::project_api`
//! (`GET /api/v1/admin/projects/{name}` + `/members`) using the browser
//! session cookie. On the SSR render pass the fetch is skipped and the
//! skeleton renders; the wasm client hydrates and fetches.

use super::i18n::{t, use_lang, Lang};
use super::Route;
use super::ApiClientExt;
use dioxus::prelude::*;
use neohub_types::format_bytes;
use serde::Deserialize;
use std::collections::BTreeSet;

// ── REST DTO mirrors (timestamps kept as strings so the wasm build does not
//    need a direct chrono dependency; RFC3339 strings deserialize cleanly) ──

#[allow(dead_code)]
#[derive(Debug, Clone, PartialEq, Deserialize)]
struct ProjectSummaryUi {
    id: String,
    name: String,
    display_name: String,
    visibility: String,
    kind: String,
    quota_limit_bytes: Option<i64>,
    created_at: String,
    updated_at: String,
}

#[allow(dead_code)]
#[derive(Debug, Clone, PartialEq, Deserialize)]
struct ProjectStatsUi {
    repo_count: usize,
    member_count: usize,
    used_bytes: i64,
}

#[allow(dead_code)]
#[derive(Debug, Clone, PartialEq, Deserialize)]
struct ProjectRepoItem {
    id: String,
    name: String,
    repo_type: String,
    sync_mode: String,
    description: Option<String>,
    total_size_bytes: i64,
    is_pinned: bool,
    is_private: bool,
    updated_at: String,
}

#[allow(dead_code)]
#[derive(Debug, Clone, Deserialize)]
struct ProjectDetailUi {
    project: ProjectSummaryUi,
    stats: ProjectStatsUi,
    repos: Vec<ProjectRepoItem>,
}

#[allow(dead_code)]
#[derive(Debug, Clone, PartialEq, Deserialize)]
struct ProjectMemberItem {
    user_id: String,
    username: String,
    role: String,
    member_type: String,
    created_at: String,
}

#[derive(Debug, Clone, Deserialize)]
struct RemovedResp {
    #[serde(default)]
    removed: bool,
}

#[derive(Debug, Clone, Deserialize)]
struct BatchRemoveResp {
    #[serde(default)]
    removed: usize,
}

// ── Small pure helpers ──

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum DetailTab {
    Models,
    Members,
    Settings,
}

impl DetailTab {
    fn class(self, active: Self) -> &'static str {
        if self == active {
            "detail-tab active"
        } else {
            "detail-tab"
        }
    }
}

/// Role options offered in the add / edit member selects. The first three are
/// the MatrixHub permissions (admin / developer / viewer); the rest are the
/// remaining project roles so existing members can be edited losslessly.
const ROLE_OPTIONS: [&str; 6] = ["admin", "developer", "viewer", "maintainer", "owner", "guest"];

fn role_permission_label(role: &str, lang: Lang) -> &'static str {
    match role {
        "owner" | "admin" => t(lang, "管理员权限", "Admin permission"),
        "maintainer" | "developer" => t(lang, "开发权限", "Developer permission"),
        "viewer" | "guest" => t(lang, "只读权限", "Read-only permission"),
        _ => t(lang, "只读权限", "Read-only permission"),
    }
}

fn role_option_label(role: &str, lang: Lang) -> &'static str {
    match role {
        "owner" => t(lang, "拥有者权限", "Owner"),
        "admin" => t(lang, "管理员权限", "Admin"),
        "maintainer" => t(lang, "维护者权限", "Maintainer"),
        "developer" => t(lang, "开发权限", "Developer"),
        "viewer" => t(lang, "只读权限", "Viewer (read-only)"),
        "guest" => t(lang, "访客权限", "Guest"),
        _ => t(lang, "只读权限", "Read-only"),
    }
}

fn role_badge_class(role: &str) -> &'static str {
    match role {
        "owner" | "admin" => "badge badge-accent",
        "maintainer" | "developer" => "badge badge-ok",
        _ => "badge",
    }
}

fn member_type_label(member_type: &str, lang: Lang) -> &'static str {
    if member_type == "robot" {
        t(lang, "机器人账号", "Robot account")
    } else {
        t(lang, "用户", "User")
    }
}

fn kind_label_of(kind: &str, lang: Lang) -> &'static str {
    if kind == "hosted" {
        t(lang, "私有托管", "Hosted")
    } else {
        t(lang, "代理缓存", "Proxy cache")
    }
}

fn visibility_label(visibility: &str, lang: Lang) -> &'static str {
    if visibility == "public" {
        t(lang, "公开", "Public")
    } else {
        t(lang, "私有", "Private")
    }
}

fn repo_type_label(repo_type: &str, lang: Lang) -> &'static str {
    match repo_type {
        "dataset" | "datasets" => t(lang, "数据集", "Dataset"),
        "space" | "spaces" => t(lang, "空间", "Space"),
        _ => t(lang, "模型", "Model"),
    }
}

fn sync_mode_label(sync_mode: &str, lang: Lang) -> &'static str {
    match sync_mode {
        "hosted" => t(lang, "托管", "Hosted"),
        "mirror" => t(lang, "镜像", "Mirror"),
        _ => t(lang, "代理缓存", "Proxy cache"),
    }
}

/// Map the API `repo_type` ("model" / "dataset" / "space") to the route
/// segment used by `Route::RepoDetail` (matches `ReposPage` links).
fn ui_repo_type(repo_type: &str) -> &'static str {
    match repo_type {
        "dataset" | "datasets" => "datasets",
        "space" | "spaces" => "spaces",
        _ => "models",
    }
}

fn filter_repos<'a>(repos: &'a [ProjectRepoItem], query: &str) -> Vec<&'a ProjectRepoItem> {
    let q = query.trim().to_lowercase();
    repos
        .iter()
        .filter(|r| {
            q.is_empty()
                || r.name.to_lowercase().contains(&q)
                || r.description
                    .as_deref()
                    .is_some_and(|d| d.to_lowercase().contains(&q))
        })
        .collect()
}

fn filter_members<'a>(
    members: &'a [ProjectMemberItem],
    query: &str,
) -> Vec<&'a ProjectMemberItem> {
    let q = query.trim().to_lowercase();
    members
        .iter()
        .filter(|m| q.is_empty() || m.username.to_lowercase().contains(&q))
        .collect()
}

fn first_char_upper(username: &str) -> String {
    username
        .chars()
        .find(|c| !c.is_whitespace())
        .map(|c| c.to_uppercase().to_string())
        .unwrap_or_else(|| "?".to_string())
}

fn display_ts(ts: &str) -> String {
    ts.chars().take(19).collect::<String>().replace('T', " ")
}

/// Percent-encode a single URL path segment (project names may contain
/// characters outside the unreserved set).
fn encode_segment(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(b as char)
            }
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

fn set_status(
    mut msg_sig: Signal<String>,
    mut err_sig: Signal<bool>,
    is_err: bool,
    msg: String,
) {
    err_sig.set(is_err);
    msg_sig.set(msg);
}

async fn rest_json<T: serde::de::DeserializeOwned>(
    req: dioxus_fullstack::reqwest::RequestBuilder,
) -> Result<T, String> {
    let resp = req.send().await.map_err(|e| e.to_string())?;
    let status = resp.status();
    let text = resp.text().await.map_err(|e| e.to_string())?;
    if !status.is_success() {
        return Err(extract_error(&text, status.as_u16()));
    }
    serde_json::from_str(&text).map_err(|e| e.to_string())
}

fn extract_error(body: &str, status: u16) -> String {
    if let Ok(v) = serde_json::from_str::<serde_json::Value>(body) {
        if let Some(msg) = v.get("error").and_then(|e| e.as_str()) {
            return format!("{msg} (HTTP {status})");
        }
    }
    format!("HTTP {status}: {body}")
}

#[component]
pub fn ProjectDetailPage(name: String) -> Element {
    let lang = use_lang();
    let enc_name = encode_segment(&name);

    let mut tab = use_signal(|| DetailTab::Models);
    let mut refresh = use_signal(|| 0u32);
    let mut detail: Signal<Option<Result<ProjectDetailUi, String>>> = use_signal(|| None);
    let mut members: Signal<Option<Result<Vec<ProjectMemberItem>, String>>> = use_signal(|| None);

    let mut repo_query = use_signal(String::new);
    let mut member_query = use_signal(String::new);
    let mut selected: Signal<BTreeSet<String>> = use_signal(BTreeSet::new);

    let status_msg = use_signal(String::new);
    let status_is_err = use_signal(|| false);

    // Add member drawer
    let mut add_open = use_signal(|| false);
    let mut add_username = use_signal(String::new);
    let mut add_role = use_signal(|| "developer".to_string());
    let mut add_busy = use_signal(|| false);
    let mut add_err = use_signal(String::new);

    // Edit member permission drawer
    let mut editing_member: Signal<Option<ProjectMemberItem>> = use_signal(|| None);
    let mut edit_role = use_signal(|| "developer".to_string());
    let mut edit_busy = use_signal(|| false);
    let mut edit_err = use_signal(String::new);

    // Single delete confirm drawer
    let mut deleting_member: Signal<Option<ProjectMemberItem>> = use_signal(|| None);
    let mut del_busy = use_signal(|| false);
    let mut del_err = use_signal(String::new);

    // Batch delete confirm drawer
    let mut confirm_batch = use_signal(|| false);
    let mut batch_busy = use_signal(|| false);
    let mut batch_err = use_signal(String::new);

    // Settings: pending visibility choice (None = follow the server value)
    let draft_visibility: Signal<Option<String>> = use_signal(|| None);
    let saving_visibility = use_signal(|| false);

    let load_name = name.clone();
    use_effect(move || {
        let _ = refresh();
        let pname = load_name.clone();
        spawn(async move {
            if !cfg!(target_arch = "wasm32") {
                return;
            }
            let enc = encode_segment(&pname);
            let client = dioxus_fullstack::reqwest::Client::new();
            let d = rest_json::<ProjectDetailUi>(client.api_get(format!(
                "/api/v1/admin/projects/{enc}"
            )))
            .await;
            detail.set(Some(d));
            let client = dioxus_fullstack::reqwest::Client::new();
            let m = rest_json::<Vec<ProjectMemberItem>>(client.api_get(format!(
                "/api/v1/admin/projects/{enc}/members"
            )))
            .await;
            members.set(Some(m));
        });
    });

    // ── Tab body (depends on the detail resource) ──
    let content: Element = match &*detail.read_unchecked() {
        None => rsx! {
            div { class: "card",
                div { class: "skeleton",
                    div { class: "skeleton-line", style: "width: 40%;" }
                    div { class: "skeleton-line", style: "width: 70%;" }
                    div { class: "skeleton-line", style: "width: 55%;" }
                    div { class: "skeleton-line", style: "width: 35%;" }
                }
            }
        },
        Some(Err(e)) => rsx! {
            div { class: "card badge-err", role: "alert",
                "{t(lang, \"错误\", \"Error\")}: {e}"
                div { style: "margin-top: 10px;",
                    button {
                        class: "btn btn-sm",
                        r#type: "button",
                        onclick: move |_| refresh += 1,
                        "{t(lang, \"重试\", \"Retry\")}"
                    }
                }
            }
        },
        Some(Ok(d)) => {
            let cur_tab = tab();
            let tabs = rsx! {
                div {
                    class: "detail-tabs",
                    role: "tablist",
                    "aria-label": t(lang, "项目详情分区", "Project sections"),
                    button {
                        class: cur_tab.class(DetailTab::Models),
                        r#type: "button",
                        role: "tab",
                        "aria-selected": if cur_tab == DetailTab::Models { "true" } else { "false" },
                        onclick: move |_| tab.set(DetailTab::Models),
                        "{t(lang, \"模型仓库\", \"Model Repositories\")}"
                    }
                    button {
                        class: cur_tab.class(DetailTab::Members),
                        r#type: "button",
                        role: "tab",
                        "aria-selected": if cur_tab == DetailTab::Members { "true" } else { "false" },
                        onclick: move |_| tab.set(DetailTab::Members),
                        "{t(lang, \"项目成员\", \"Members\")}"
                    }
                    button {
                        class: cur_tab.class(DetailTab::Settings),
                        r#type: "button",
                        role: "tab",
                        "aria-selected": if cur_tab == DetailTab::Settings { "true" } else { "false" },
                        onclick: move |_| tab.set(DetailTab::Settings),
                        "{t(lang, \"设置\", \"Settings\")}"
                    }
                }
            };

            let body: Element = match cur_tab {
                DetailTab::Models => {
                    let repos = &d.repos;
                    let total_repos = repos.len();
                    let q = repo_query();
                    let filtered = filter_repos(repos, &q);
                    let ns = name.clone();
                    rsx! {
                        div {
                            class: "row",
                            style: "justify-content: space-between; margin-bottom: 12px; gap: 10px;",
                            input {
                                class: "input",
                                style: "min-width: 200px; flex: 1; max-width: 360px;",
                                "aria-label": t(lang, "搜索模型仓库", "Search repositories"),
                                placeholder: t(lang, "搜索模型名称或描述", "Search model name or description"),
                                value: "{repo_query}",
                                oninput: move |e| repo_query.set(e.value()),
                            }
                            Link {
                                to: Route::CreateModel {},
                                class: "btn btn-primary btn-sm",
                                "{t(lang, \"创建模型\", \"Create Model\")}"
                            }
                        }
                        div { class: "card",
                            if total_repos == 0 {
                                div { class: "detail-empty",
                                    "{t(lang, \"该项目下暂无模型仓库。\", \"No repositories in this project yet.\")} "
                                    Link { to: Route::CreateModel {}, "{t(lang, \"创建模型\", \"Create Model\")}" }
                                }
                            } else if filtered.is_empty() {
                                div { class: "detail-empty", "{t(lang, \"没有匹配的模型仓库。\", \"No matching repositories.\")}" }
                            } else {
                                div { class: "table-wrap",
                                    table {
                                        thead {
                                            tr {
                                                th { "{t(lang, \"名称\", \"Name\")}" }
                                                th { "{t(lang, \"类型\", \"Type\")}" }
                                                th { "{t(lang, \"同步模式\", \"Sync mode\")}" }
                                                th { "{t(lang, \"大小\", \"Size\")}" }
                                                th { "{t(lang, \"固定\", \"Pinned\")}" }
                                                th { "{t(lang, \"更新时间\", \"Updated\")}" }
                                            }
                                        }
                                        tbody {
                                            for r in filtered.iter() {
                                                {
                                                    let repo = *r;
                                                    let rtype = ui_repo_type(&repo.repo_type).to_string();
                                                    let type_label = repo_type_label(&repo.repo_type, lang);
                                                    let sync_label = sync_mode_label(&repo.sync_mode, lang);
                                                    let size_label = format_bytes(repo.total_size_bytes.max(0) as u64);
                                                    let updated_label = display_ts(&repo.updated_at);
                                                    let ns_link = ns.clone();
                                                    let repo_name = repo.name.clone();
                                                    rsx! {
                                                        tr {
                                                            td {
                                                                Link {
                                                                    to: Route::RepoDetail {
                                                                        repo_type: rtype,
                                                                        ns: ns_link,
                                                                        repo: repo_name.clone(),
                                                                    },
                                                                    style: "font-weight: 600;",
                                                                    "{repo_name}"
                                                                }
                                                                if repo.is_private {
                                                                    span {
                                                                        class: "badge badge-warn",
                                                                        style: "margin-left: 6px;",
                                                                        "{t(lang, \"私有\", \"Private\")}"
                                                                    }
                                                                }
                                                                if let Some(desc) = repo.description.as_deref() {
                                                                    if !desc.trim().is_empty() {
                                                                        div {
                                                                            class: "kpi-meta",
                                                                            style: "margin-top: 2px;",
                                                                            "{desc}"
                                                                        }
                                                                    }
                                                                }
                                                            }
                                                            td { span { class: "badge", "{type_label}" } }
                                                            td { span { class: "badge badge-accent", "{sync_label}" } }
                                                            td { "{size_label}" }
                                                            td {
                                                                if repo.is_pinned {
                                                                    span { class: "badge badge-ok", "{t(lang, \"已固定\", \"Pinned\")}" }
                                                                } else {
                                                                    span { class: "kpi-meta", "—" }
                                                                }
                                                            }
                                                            td { class: "mono", "{updated_label}" }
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
                DetailTab::Members => {
                    match &*members.read_unchecked() {
                        None => rsx! {
                            div { class: "card",
                                div { class: "skeleton",
                                    div { class: "skeleton-line", style: "width: 45%;" }
                                    div { class: "skeleton-line", style: "width: 65%;" }
                                    div { class: "skeleton-line", style: "width: 35%;" }
                                }
                            }
                        },
                        Some(Err(e)) => rsx! {
                            div { class: "card badge-err", role: "alert",
                                "{t(lang, \"错误\", \"Error\")}: {e}"
                            }
                        },
                        Some(Ok(list)) => {
                            let q = member_query();
                            let filtered = filter_members(list, &q);
                            let total = list.len();
                            let shown = filtered.len();
                            let filtered_ids: Vec<String> =
                                filtered.iter().map(|m| m.user_id.clone()).collect();
                            let all_selected = !filtered_ids.is_empty()
                                && filtered_ids.iter().all(|id| selected().contains(id));
                            let selected_count = selected().len();
                            rsx! {
                                div {
                                    class: "row",
                                    style: "justify-content: space-between; margin-bottom: 12px; gap: 10px;",
                                    input {
                                        class: "input",
                                        style: "min-width: 180px; flex: 1; max-width: 320px;",
                                        "aria-label": t(lang, "搜索成员", "Search members"),
                                        placeholder: t(lang, "用户名称", "Username"),
                                        value: "{member_query}",
                                        oninput: move |e| member_query.set(e.value()),
                                    }
                                    div { class: "row", style: "gap: 8px;",
                                        button {
                                            class: "btn btn-danger btn-sm",
                                            r#type: "button",
                                            disabled: selected_count == 0,
                                            onclick: move |_| {
                                                batch_err.set(String::new());
                                                confirm_batch.set(true);
                                            },
                                            if selected_count > 0 {
                                                "{t(lang, \"批量删除\", \"Batch delete\")} ({selected_count})"
                                            } else {
                                                "{t(lang, \"批量删除\", \"Batch delete\")}"
                                            }
                                        }
                                        button {
                                            class: "btn btn-primary",
                                            r#type: "button",
                                            onclick: move |_| {
                                                add_err.set(String::new());
                                                add_open.set(true);
                                            },
                                            "{t(lang, \"添加成员\", \"Add Member\")}"
                                        }
                                    }
                                }
                                div { class: "card",
                                    if total == 0 {
                                        div { class: "detail-empty", "{t(lang, \"该项目暂无成员。\", \"No members in this project yet.\")}" }
                                    } else if shown == 0 {
                                        div { class: "detail-empty", "{t(lang, \"没有匹配的成员。\", \"No matching members.\")}" }
                                    } else {
                                        div { class: "table-wrap",
                                            table {
                                                thead {
                                                    tr {
                                                        th { style: "width: 36px;",
                                                            input {
                                                                r#type: "checkbox",
                                                                "aria-label": t(lang, "全选成员", "Select all members"),
                                                                checked: all_selected,
                                                                onchange: {
                                                                    let ids = filtered_ids.clone();
                                                                    move |e| {
                                                                        let checked = e.checked();
                                                                        let mut cur = selected.write();
                                                                        if checked {
                                                                            for id in &ids {
                                                                                cur.insert(id.clone());
                                                                            }
                                                                        } else {
                                                                            for id in &ids {
                                                                                cur.remove(id);
                                                                            }
                                                                        }
                                                                    }
                                                                },
                                                            }
                                                        }
                                                        th { "{t(lang, \"名称\", \"Name\")}" }
                                                        th { "{t(lang, \"成员类型\", \"Member type\")}" }
                                                        th { "{t(lang, \"权限类型\", \"Permission type\")}" }
                                                        th { "{t(lang, \"操作\", \"Actions\")}" }
                                                    }
                                                }
                                                tbody {
                                                    for m in filtered.iter() {
                                                        {
                                                            let member = (*m).clone();
                                                            let uid = member.user_id.clone();
                                                            let is_checked = selected().contains(&uid);
                                                            let avatar = first_char_upper(&member.username);
                                                            let role_badge = role_badge_class(&member.role);
                                                            let role_text = role_permission_label(&member.role, lang);
                                                            let type_text = member_type_label(&member.member_type, lang);
                                                            let toggle_id = uid.clone();
                                                            let edit_member = member.clone();
                                                            let del_member = member.clone();
                                                            rsx! {
                                                                tr {
                                                                    td {
                                                                        input {
                                                                            r#type: "checkbox",
                                                                            "aria-label": t(lang, "选择成员", "Select member"),
                                                                            checked: is_checked,
                                                                            onchange: move |e| {
                                                                                let checked = e.checked();
                                                                                let mut cur = selected.write();
                                                                                if checked {
                                                                                    cur.insert(toggle_id.clone());
                                                                                } else {
                                                                                    cur.remove(&toggle_id);
                                                                                }
                                                                            },
                                                                        }
                                                                    }
                                                                    td {
                                                                        div { class: "row", style: "gap: 8px;",
                                                                            span { class: "avatar", "{avatar}" }
                                                                            span { style: "font-weight: 600;", "{member.username}" }
                                                                            if member.member_type == "robot" {
                                                                                span { class: "badge badge-accent", "{t(lang, \"机器人\", \"Robot\")}" }
                                                                            }
                                                                        }
                                                                    }
                                                                    td { "{type_text}" }
                                                                    td { span { class: "{role_badge}", "{role_text}" } }
                                                                    td {
                                                                        div { class: "cell-actions",
                                                                            button {
                                                                                class: "link-btn",
                                                                                r#type: "button",
                                                                                onclick: move |_| {
                                                                                    edit_err.set(String::new());
                                                                                    edit_role.set(edit_member.role.clone());
                                                                                    editing_member.set(Some(edit_member.clone()));
                                                                                },
                                                                                "{t(lang, \"编辑权限\", \"Edit permission\")}"
                                                                            }
                                                                            button {
                                                                                class: "link-btn danger",
                                                                                r#type: "button",
                                                                                onclick: move |_| {
                                                                                    del_err.set(String::new());
                                                                                    deleting_member.set(Some(del_member.clone()));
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
                                        div { class: "kpi-meta", style: "margin-top: 8px;",
                                            "{t(lang, \"共 \", \"Total \")}{shown}{t(lang, \" 条\", \"\")}"
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
                DetailTab::Settings => {
                    let server_vis = d.project.visibility.clone();
                    let draft = draft_visibility();
                    let effective = draft.unwrap_or_else(|| server_vis.clone());
                    let dirty = effective != server_vis;
                    let next_public = effective == "public";
                    let next_private = effective == "private";
                    let kind_text = kind_label_of(&d.project.kind, lang);
                    let quota_text = d
                        .project
                        .quota_limit_bytes
                        .map(|q| format_bytes(q.max(0) as u64))
                        .unwrap_or_else(|| t(lang, "无限制", "Unlimited").to_string());
                    let created_text = display_ts(&d.project.created_at);
                    let current_setting_text = format!(
                        "{}{}",
                        t(lang, "当前设置：", "Current setting: "),
                        visibility_label(&server_vis, lang)
                    );
                    let enc_settings = enc_name.clone();
                    let (status_msg_sig, status_is_err_sig) = (status_msg, status_is_err);
                    let (mut draft_sig, mut saving_sig, mut detail_sig) =
                        (draft_visibility, saving_visibility, detail);
                    rsx! {
                        div { class: "card",
                            h3 { style: "margin-top: 0;", "{t(lang, \"项目类型\", \"Project Type\")}" }
                            p { class: "kpi-meta", style: "margin: 0 0 8px;",
                                "{t(lang, \"控制谁可以查看和下载该项目下的模型与数据集。\", \"Controls who can view and download models and datasets in this project.\")}"
                            }
                            label { class: "check-row", style: "align-items: flex-start;",
                                input {
                                    r#type: "radio",
                                    name: "project-visibility",
                                    checked: next_public,
                                    onchange: move |_| draft_sig.set(Some("public".to_string())),
                                }
                                div {
                                    div { style: "font-weight: 600;", "{t(lang, \"公开\", \"Public\")}" }
                                    div { class: "role-hint",
                                        "{t(lang, \"任何人都可以查看项目中的模型和数据集，并下载使用\", \"Anyone can view and download models and datasets in this project.\")}"
                                    }
                                }
                            }
                            label { class: "check-row", style: "align-items: flex-start;",
                                input {
                                    r#type: "radio",
                                    name: "project-visibility",
                                    checked: next_private,
                                    onchange: move |_| draft_sig.set(Some("private".to_string())),
                                }
                                div {
                                    div { style: "font-weight: 600;", "{t(lang, \"私有\", \"Private\")}" }
                                    div { class: "role-hint",
                                        "{t(lang, \"只有拥有访问权限的用户可以查看和下载\", \"Only users with access permissions can view and download.\")}"
                                    }
                                }
                            }
                            if !dirty && !saving_sig() {
                                div { class: "kpi-meta", style: "margin-top: 10px;",
                                    "{current_setting_text}"
                                }
                            }
                            div { class: "modal-actions", style: "justify-content: flex-start;",
                                button {
                                    class: "btn btn-primary",
                                    r#type: "button",
                                    disabled: !dirty || saving_sig(),
                                    onclick: move |_| {
                                        if saving_sig() || !dirty {
                                            return;
                                        }
                                        let vis = effective.clone();
                                        let enc = enc_settings.clone();
                                        saving_sig.set(true);
                                        spawn(async move {
                                            let client = dioxus_fullstack::reqwest::Client::new();
                                            let res: Result<ProjectSummaryUi, String> = rest_json(
                                                client
                                                    .api_put(format!("/api/v1/admin/projects/{enc}"))
                                                    .json(&serde_json::json!({ "visibility": vis })),
                                            )
                                            .await;
                                            saving_sig.set(false);
                                            match res {
                                                Ok(updated) => {
                                                    {
                                                        let mut guard = detail_sig.write();
                                                        if let Some(Ok(dto)) = guard.as_mut() {
                                                            dto.project = updated;
                                                        }
                                                    }
                                                    draft_sig.set(None);
                                                    set_status(
                                                        status_msg_sig,
                                                        status_is_err_sig,
                                                        false,
                                                        t(lang, "可见性已更新", "Visibility updated").to_string(),
                                                    );
                                                }
                                                Err(e) => {
                                                    set_status(
                                                        status_msg_sig,
                                                        status_is_err_sig,
                                                        true,
                                                        format!("{}: {e}", t(lang, "保存失败", "Save failed")),
                                                    );
                                                }
                                            }
                                        });
                                    },
                                    if saving_sig() {
                                        "{t(lang, \"保存中...\", \"Saving...\")}"
                                    } else {
                                        "{t(lang, \"保存\", \"Save\")}"
                                    }
                                }
                                button {
                                    class: "btn",
                                    r#type: "button",
                                    disabled: !dirty || saving_sig(),
                                    onclick: move |_| draft_sig.set(None),
                                    "{t(lang, \"取消\", \"Cancel\")}"
                                }
                            }
                        }
                        div { class: "card",
                            h3 { style: "margin-top: 0;", "{t(lang, \"项目信息\", \"Project Info\")}" }
                            div { class: "detail-meta", style: "margin: 0;",
                                span { "{t(lang, \"项目类型\", \"Project type\")}: " b { "{kind_text}" } }
                                span { "{t(lang, \"存储配额\", \"Storage quota\")}: " b { "{quota_text}" } }
                                span { "{t(lang, \"创建时间\", \"Created\")}: " b { "{created_text}" } }
                            }
                        }
                    }
                }
            };

            rsx! {
                {tabs}
                {body}
            }
        }
    };

    // Per-drawer clones of the encoded project name so each `move` closure
    // captures its own copy.
    let enc_modal_add = enc_name.clone();
    let enc_modal_edit = enc_name.clone();
    let enc_modal_del = enc_name.clone();
    let enc_modal_batch = enc_name.clone();

    rsx! {
        // Breadcrumb
        div { class: "row", style: "font-size: 0.85rem; gap: 6px; margin-bottom: 4px;",
            Link { to: Route::Projects {}, "{t(lang, \"项目与配额\", \"Projects\")}" }
            span { class: "kpi-meta", style: "margin: 0;", "/" }
            span { class: "mono", "{name}" }
        }

        // Title + badges
        div {
            class: "row",
            style: "justify-content: space-between; align-items: center; margin-bottom: 12px; gap: 10px;",
            h1 { class: "page-title", style: "margin: 0;", "{name}" }
            match &*detail.read_unchecked() {
                Some(Ok(d)) => {
                    let kind_text = kind_label_of(&d.project.kind, lang);
                    let vis_text = visibility_label(&d.project.visibility, lang);
                    let vis_cls = if d.project.visibility == "public" {
                        "badge badge-ok"
                    } else {
                        "badge badge-warn"
                    };
                    rsx! {
                        div { class: "row", style: "gap: 6px;",
                            span { class: "badge", "{kind_text}" }
                            span { class: vis_cls, "{vis_text}" }
                        }
                    }
                }
                _ => rsx! {},
            }
        }

        // Status banner
        if !status_msg().is_empty() {
            div {
                class: if status_is_err() { "card badge-err" } else { "card badge-ok" },
                role: "status",
                style: "margin-bottom: 12px;",
                "{status_msg}"
            }
        }

        {content}

        // ── Add member drawer ──
        if add_open() {
            button {
                class: "drawer-backdrop",
                r#type: "button",
                "aria-label": t(lang, "关闭", "Close"),
                onclick: move |_| {
                    if !add_busy() {
                        add_open.set(false);
                    }
                },
            }
            div { class: "drawer-panel", role: "dialog", "aria-modal": "true",
                div { class: "drawer-head",
                    h3 { style: "margin: 0;", "{t(lang, \"添加成员\", \"Add Member\")}" }
                    button {
                        class: "icon-btn",
                        r#type: "button",
                        "aria-label": t(lang, "关闭", "Close"),
                        onclick: move |_| {
                            if !add_busy() {
                                add_open.set(false);
                            }
                        },
                        "✕"
                    }
                }
                label { class: "field-label", r#for: "add-member-username", "{t(lang, \"用户名\", \"Username\")}" }
                input {
                    id: "add-member-username",
                    class: "input",
                    style: "width: 100%;",
                    placeholder: t(lang, "输入用户名", "Enter username"),
                    value: "{add_username}",
                    oninput: move |e| add_username.set(e.value()),
                }
                label { class: "field-label", r#for: "add-member-role", "{t(lang, \"权限类型\", \"Permission type\")}" }
                select {
                    id: "add-member-role",
                    class: "input",
                    style: "width: 100%;",
                    value: "{add_role}",
                    onchange: move |e| add_role.set(e.value()),
                    for role in ROLE_OPTIONS {
                        option { value: "{role}", "{role_option_label(role, lang)}" }
                    }
                }
                if !add_err().is_empty() {
                    div {
                        class: "badge badge-err",
                        role: "alert",
                        style: "display: block; margin-top: 10px;",
                        "{add_err}"
                    }
                }
                div { class: "modal-actions",
                    button {
                        class: "btn",
                        r#type: "button",
                        disabled: add_busy(),
                        onclick: move |_| add_open.set(false),
                        "{t(lang, \"取消\", \"Cancel\")}"
                    }
                    button {
                        class: "btn btn-primary",
                        r#type: "button",
                        disabled: add_busy() || add_username().trim().is_empty(),
                        onclick: move |_| {
                            if add_busy() {
                                return;
                            }
                            let username = add_username().trim().to_string();
                            if username.is_empty() {
                                return;
                            }
                            let role = add_role();
                            let enc = enc_modal_add.clone();
                            add_busy.set(true);
                            add_err.set(String::new());
                            spawn(async move {
                                let client = dioxus_fullstack::reqwest::Client::new();
                                let res: Result<ProjectMemberItem, String> = rest_json(
                                    client
                                        .api_post(format!("/api/v1/admin/projects/{enc}/members"))
                                        .json(&serde_json::json!({
                                            "username": username,
                                            "role": role,
                                        })),
                                )
                                .await;
                                add_busy.set(false);
                                match res {
                                    Ok(m) => {
                                        add_open.set(false);
                                        add_username.set(String::new());
                                        add_role.set("developer".to_string());
                                        set_status(
                                            status_msg,
                                            status_is_err,
                                            false,
                                            format!(
                                                "{}: {}",
                                                t(lang, "已添加成员", "Member added"),
                                                m.username
                                            ),
                                        );
                                        refresh += 1;
                                    }
                                    Err(e) => add_err.set(e),
                                }
                            });
                        },
                        if add_busy() {
                            "{t(lang, \"添加中...\", \"Adding...\")}"
                        } else {
                            "{t(lang, \"确定\", \"Confirm\")}"
                        }
                    }
                }
            }
        }

        // ── Edit permission drawer ──
        if let Some(m) = editing_member() {
            button {
                class: "drawer-backdrop",
                r#type: "button",
                "aria-label": t(lang, "关闭", "Close"),
                onclick: move |_| {
                    if !edit_busy() {
                        editing_member.set(None);
                    }
                },
            }
            div { class: "drawer-panel", role: "dialog", "aria-modal": "true",
                div { class: "drawer-head",
                    h3 { style: "margin: 0;", "{t(lang, \"编辑权限\", \"Edit Permission\")}" }
                    button {
                        class: "icon-btn",
                        r#type: "button",
                        "aria-label": t(lang, "关闭", "Close"),
                        onclick: move |_| {
                            if !edit_busy() {
                                editing_member.set(None);
                            }
                        },
                        "✕"
                    }
                }
                div { class: "detail-meta",
                    span { "{t(lang, \"成员\", \"Member\")}: " b { "{m.username}" } }
                    span { "{t(lang, \"成员类型\", \"Type\")}: " b { {member_type_label(&m.member_type, lang)} } }
                }
                label { class: "field-label", r#for: "edit-member-role", "{t(lang, \"权限类型\", \"Permission type\")}" }
                select {
                    id: "edit-member-role",
                    class: "input",
                    style: "width: 100%;",
                    value: "{edit_role}",
                    onchange: move |e| edit_role.set(e.value()),
                    for role in ROLE_OPTIONS {
                        option { value: "{role}", "{role_option_label(role, lang)}" }
                    }
                }
                if !edit_err().is_empty() {
                    div {
                        class: "badge badge-err",
                        role: "alert",
                        style: "display: block; margin-top: 10px;",
                        "{edit_err}"
                    }
                }
                div { class: "modal-actions",
                    button {
                        class: "btn",
                        r#type: "button",
                        disabled: edit_busy(),
                        onclick: move |_| editing_member.set(None),
                        "{t(lang, \"取消\", \"Cancel\")}"
                    }
                    button {
                        class: "btn btn-primary",
                        r#type: "button",
                        disabled: edit_busy(),
                        onclick: move |_| {
                            if edit_busy() {
                                return;
                            }
                            let target = m.clone();
                            let role = edit_role();
                            let enc = enc_modal_edit.clone();
                            edit_busy.set(true);
                            edit_err.set(String::new());
                            spawn(async move {
                                let client = dioxus_fullstack::reqwest::Client::new();
                                let res: Result<ProjectMemberItem, String> = rest_json(
                                    client
                                        .api_put(format!(
                                            "/api/v1/admin/projects/{enc}/members/{}",
                                            target.user_id
                                        ))
                                        .json(&serde_json::json!({ "role": role })),
                                )
                                .await;
                                edit_busy.set(false);
                                match res {
                                    Ok(updated) => {
                                        editing_member.set(None);
                                        set_status(
                                            status_msg,
                                            status_is_err,
                                            false,
                                            format!(
                                                "{}: {}",
                                                t(lang, "已更新权限", "Permission updated"),
                                                updated.username
                                            ),
                                        );
                                        refresh += 1;
                                    }
                                    Err(e) => edit_err.set(e),
                                }
                            });
                        },
                        if edit_busy() {
                            "{t(lang, \"保存中...\", \"Saving...\")}"
                        } else {
                            "{t(lang, \"保存\", \"Save\")}"
                        }
                    }
                }
            }
        }

        // ── Delete member confirm drawer ──
        if let Some(m) = deleting_member() {
            button {
                class: "drawer-backdrop",
                r#type: "button",
                "aria-label": t(lang, "关闭", "Close"),
                onclick: move |_| {
                    if !del_busy() {
                        deleting_member.set(None);
                    }
                },
            }
            div {
                class: "drawer-panel",
                role: "dialog",
                "aria-modal": "true",
                style: "max-width: 420px;",
                div { class: "drawer-head",
                    h3 { style: "margin: 0;", "{t(lang, \"删除成员\", \"Remove Member\")}" }
                    button {
                        class: "icon-btn",
                        r#type: "button",
                        "aria-label": t(lang, "关闭", "Close"),
                        onclick: move |_| {
                            if !del_busy() {
                                deleting_member.set(None);
                            }
                        },
                        "✕"
                    }
                }
                p {
                    {
                        format!(
                            "{}{}{}",
                            t(lang, "确定要将成员 ", "Remove member "),
                            m.username,
                            t(lang, " 从项目中移除吗？", " from this project?")
                        )
                    }
                }
                if !del_err().is_empty() {
                    div {
                        class: "badge badge-err",
                        role: "alert",
                        style: "display: block; margin-top: 10px;",
                        "{del_err}"
                    }
                }
                div { class: "modal-actions",
                    button {
                        class: "btn",
                        r#type: "button",
                        disabled: del_busy(),
                        onclick: move |_| deleting_member.set(None),
                        "{t(lang, \"取消\", \"Cancel\")}"
                    }
                    button {
                        class: "btn btn-danger",
                        r#type: "button",
                        disabled: del_busy(),
                        onclick: move |_| {
                            if del_busy() {
                                return;
                            }
                            let uid = m.user_id.clone();
                            let display_name = m.username.clone();
                            let enc = enc_modal_del.clone();
                            del_busy.set(true);
                            del_err.set(String::new());
                            spawn(async move {
                                let client = dioxus_fullstack::reqwest::Client::new();
                                let res: Result<RemovedResp, String> = rest_json(
                                    client.api_delete(format!(
                                        "/api/v1/admin/projects/{enc}/members/{uid}"
                                    )),
                                )
                                .await;
                                del_busy.set(false);
                                match res {
                                    Ok(resp) => {
                                        deleting_member.set(None);
                                        selected.write().remove(&uid);
                                        set_status(
                                            status_msg,
                                            status_is_err,
                                            false,
                                            if resp.removed {
                                                format!(
                                                    "{}: {}",
                                                    t(lang, "已删除成员", "Member removed"),
                                                    display_name
                                                )
                                            } else {
                                                t(lang, "成员不存在", "Member not found").to_string()
                                            },
                                        );
                                        refresh += 1;
                                    }
                                    Err(e) => del_err.set(e),
                                }
                            });
                        },
                        if del_busy() {
                            "{t(lang, \"删除中...\", \"Removing...\")}"
                        } else {
                            "{t(lang, \"确认删除\", \"Confirm Remove\")}"
                        }
                    }
                }
            }
        }

        // ── Batch delete confirm drawer ──
        if confirm_batch() {
            button {
                class: "drawer-backdrop",
                r#type: "button",
                "aria-label": t(lang, "关闭", "Close"),
                onclick: move |_| {
                    if !batch_busy() {
                        confirm_batch.set(false);
                    }
                },
            }
            div {
                class: "drawer-panel",
                role: "dialog",
                "aria-modal": "true",
                style: "max-width: 420px;",
                div { class: "drawer-head",
                    h3 { style: "margin: 0;", "{t(lang, \"批量删除成员\", \"Batch Remove Members\")}" }
                    button {
                        class: "icon-btn",
                        r#type: "button",
                        "aria-label": t(lang, "关闭", "Close"),
                        onclick: move |_| {
                            if !batch_busy() {
                                confirm_batch.set(false);
                            }
                        },
                        "✕"
                    }
                }
                p {
                    {
                        format!(
                            "{}{}{}",
                            t(lang, "确定要移除已选中的 ", "Remove the "),
                            selected().len(),
                            t(lang, " 位成员吗？", " selected members?")
                        )
                    }
                }
                if !batch_err().is_empty() {
                    div {
                        class: "badge badge-err",
                        role: "alert",
                        style: "display: block; margin-top: 10px;",
                        "{batch_err}"
                    }
                }
                div { class: "modal-actions",
                    button {
                        class: "btn",
                        r#type: "button",
                        disabled: batch_busy(),
                        onclick: move |_| confirm_batch.set(false),
                        "{t(lang, \"取消\", \"Cancel\")}"
                    }
                    button {
                        class: "btn btn-danger",
                        r#type: "button",
                        disabled: batch_busy(),
                        onclick: move |_| {
                            if batch_busy() {
                                return;
                            }
                            let ids: Vec<String> = selected().iter().cloned().collect();
                            let enc = enc_modal_batch.clone();
                            batch_busy.set(true);
                            batch_err.set(String::new());
                            spawn(async move {
                                let client = dioxus_fullstack::reqwest::Client::new();
                                let res: Result<BatchRemoveResp, String> = rest_json(
                                    client
                                        .api_post(format!(
                                            "/api/v1/admin/projects/{enc}/members/batch-remove"
                                        ))
                                        .json(&serde_json::json!({ "user_ids": ids })),
                                )
                                .await;
                                batch_busy.set(false);
                                match res {
                                    Ok(resp) => {
                                        confirm_batch.set(false);
                                        selected.write().clear();
                                        set_status(
                                            status_msg,
                                            status_is_err,
                                            false,
                                            format!(
                                                "{}: {}",
                                                t(lang, "已移除成员", "Members removed"),
                                                resp.removed
                                            ),
                                        );
                                        refresh += 1;
                                    }
                                    Err(e) => batch_err.set(e),
                                }
                            });
                        },
                        if batch_busy() {
                            "{t(lang, \"删除中...\", \"Removing...\")}"
                        } else {
                            "{t(lang, \"确认删除\", \"Confirm Remove\")}"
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

    fn repo(name: &str, desc: Option<&str>, repo_type: &str, private: bool) -> ProjectRepoItem {
        ProjectRepoItem {
            id: format!("id-{name}"),
            name: name.to_string(),
            repo_type: repo_type.to_string(),
            sync_mode: "hosted".to_string(),
            description: desc.map(str::to_string),
            total_size_bytes: 2048,
            is_pinned: false,
            is_private: private,
            updated_at: "2027-01-02T03:04:05.000Z".to_string(),
        }
    }

    fn member(user_id: &str, username: &str, role: &str, member_type: &str) -> ProjectMemberItem {
        ProjectMemberItem {
            user_id: user_id.to_string(),
            username: username.to_string(),
            role: role.to_string(),
            member_type: member_type.to_string(),
            created_at: "2027-01-02T03:04:05.000Z".to_string(),
        }
    }

    #[test]
    fn filter_repos_matches_name_and_description() {
        let repos = vec![
            repo("Llama-3-8B", Some("Meta instruct model"), "model", false),
            repo("imagenet-1k", Some("Image classification"), "dataset", true),
        ];
        assert_eq!(filter_repos(&repos, "").len(), 2);
        assert_eq!(filter_repos(&repos, "  ").len(), 2);
        assert_eq!(filter_repos(&repos, "llama").len(), 1);
        assert_eq!(filter_repos(&repos, "IMAGENET").len(), 1);
        assert_eq!(filter_repos(&repos, "classification").len(), 1);
        assert!(filter_repos(&repos, "nothing").is_empty());
    }

    #[test]
    fn filter_members_matches_username_only() {
        let list = vec![
            member("u1", "Alice", "admin", "user"),
            member("u2", "ci-bot", "viewer", "robot"),
        ];
        assert_eq!(filter_members(&list, "").len(), 2);
        assert_eq!(filter_members(&list, "ALICE").len(), 1);
        assert_eq!(filter_members(&list, "bot").len(), 1);
        assert_eq!(filter_members(&list, "robot").len(), 0);
        assert!(filter_members(&list, "zzz").is_empty());
    }

    #[test]
    fn role_mapping_groups_permissions() {
        assert_eq!(role_permission_label("owner", Lang::Zh), "管理员权限");
        assert_eq!(role_permission_label("admin", Lang::En), "Admin permission");
        assert_eq!(role_permission_label("maintainer", Lang::Zh), "开发权限");
        assert_eq!(role_permission_label("developer", Lang::En), "Developer permission");
        assert_eq!(role_permission_label("viewer", Lang::Zh), "只读权限");
        assert_eq!(role_permission_label("guest", Lang::En), "Read-only permission");
        assert_eq!(role_badge_class("admin"), "badge badge-accent");
        assert_eq!(role_badge_class("developer"), "badge badge-ok");
        assert_eq!(role_badge_class("viewer"), "badge");
        assert_eq!(ROLE_OPTIONS.len(), 6);
        for required in ["admin", "developer", "viewer"] {
            assert!(ROLE_OPTIONS.contains(&required));
        }
    }

    #[test]
    fn ui_repo_type_maps_to_route_segments() {
        assert_eq!(ui_repo_type("model"), "models");
        assert_eq!(ui_repo_type("dataset"), "datasets");
        assert_eq!(ui_repo_type("space"), "spaces");
        assert_eq!(ui_repo_type("unknown"), "models");
    }

    #[test]
    fn encode_segment_escapes_reserved_chars() {
        assert_eq!(encode_segment("team-alpha"), "team-alpha");
        assert_eq!(encode_segment("a b/c"), "a%20b%2Fc");
        assert_eq!(encode_segment("中文"), "%E4%B8%AD%E6%96%87");
    }

    #[test]
    fn display_helpers_format_and_avatar() {
        assert_eq!(display_ts("2027-01-02T03:04:05.000Z"), "2027-01-02 03:04:05");
        assert_eq!(display_ts("short"), "short");
        assert_eq!(first_char_upper("alice"), "A");
        assert_eq!(first_char_upper("  bot"), "B");
        assert_eq!(first_char_upper(""), "?");
    }

    #[test]
    fn extract_error_prefers_json_error_field() {
        assert_eq!(
            extract_error("{\"error\":\"not found: project\"}", 404),
            "not found: project (HTTP 404)"
        );
        assert_eq!(extract_error("boom", 500), "HTTP 500: boom");
    }

    #[test]
    fn member_type_label_switches_on_robot() {
        assert_eq!(member_type_label("robot", Lang::Zh), "机器人账号");
        assert_eq!(member_type_label("robot", Lang::En), "Robot account");
        assert_eq!(member_type_label("user", Lang::Zh), "用户");
        assert_eq!(member_type_label("user", Lang::En), "User");
    }
}
