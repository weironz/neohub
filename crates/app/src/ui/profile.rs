use super::i18n::{t, use_lang};
use super::ApiClientExt;
use super::{timer_sleep, AuthState};
use crate::rpc::{
    create_my_token, my_recent_events, my_tokens, revoke_my_token, CreateMyTokenInput,
};
use dioxus::prelude::*;
use std::time::Duration;

/// Map a token's scope flags to a short stable key (bilingual label resolved
/// in the UI layer via `t`).
pub(crate) fn format_scopes_summary(is_admin: bool, public_proxy_read: bool) -> &'static str {
    if is_admin {
        "admin"
    } else if public_proxy_read {
        "public-read"
    } else {
        "scoped"
    }
}

/// Human-readable byte count (decimal units, one decimal place above 1 KiB).
pub(crate) fn format_bytes(bytes: i64) -> String {
    let b = bytes.max(0) as f64;
    if b < 1024.0 {
        format!("{b} B")
    } else if b < 1024.0 * 1024.0 {
        format!("{:.1} KB", b / 1024.0)
    } else if b < 1024.0 * 1024.0 * 1024.0 {
        format!("{:.1} MB", b / (1024.0 * 1024.0))
    } else {
        format!("{:.2} GB", b / (1024.0 * 1024.0 * 1024.0))
    }
}

/// Human-readable request duration: "< 1 ms", "N ms" or "N.NN s".
pub(crate) fn format_duration_ms(ms: i64) -> String {
    let m = ms.max(0);
    if m < 1 {
        "< 1 ms".to_string()
    } else if m < 1000 {
        format!("{m} ms")
    } else {
        format!("{:.2} s", m as f64 / 1000.0)
    }
}

/// Combined "bytes · duration" audit row cell.
pub(crate) fn format_transfer_stats(bytes: i64, duration_ms: i64) -> String {
    format!(
        "{} · {}",
        format_bytes(bytes),
        format_duration_ms(duration_ms)
    )
}

/// Parse the expiry `select` value into days: "0" / empty = never expires.
pub(crate) fn expires_days_from_select(value: &str) -> Option<u64> {
    match value.trim() {
        "" | "0" => None,
        v => v.parse::<u64>().ok().filter(|&d| d > 0),
    }
}

/// Truncate an ISO timestamp string to `YYYY-MM-DD HH:MM:SS` for display.
pub(crate) fn format_ts_short(s: &str) -> String {
    s.chars().take(19).collect()
}

/// Self-service SSH key entry returned by `GET /api/v1/self/ssh-keys`.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct SshKeyItem {
    pub id: String,
    pub name: String,
    pub fingerprint: String,
    pub public_key: String,
    pub created_at: String,
}

async fn ssh_keys_rest<T: serde::de::DeserializeOwned>(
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

#[component]
pub fn ProfilePage() -> Element {
    let lang = use_lang();
    let auth = use_context::<AuthState>().0;
    let username = auth()
        .and_then(|s| s.username.clone())
        .unwrap_or_else(|| "admin".to_string());
    let is_admin = auth().map(|s| s.is_admin).unwrap_or(false);

    // ---- my tokens ----
    let mut tokens_res = use_resource(my_tokens);
    let mut tok_name = use_signal(String::new);
    let mut tok_public_read = use_signal(|| true);
    let mut tok_exp_days = use_signal(|| "0".to_string());
    let mut tok_submitting = use_signal(|| false);
    let mut issued_secret = use_signal(String::new);
    let mut tok_msg = use_signal(String::new);
    let mut tok_is_err = use_signal(|| false);
    let mut confirm_revoke = use_signal(|| Option::<String>::None);

    // ---- my recent activity ----
    let events_res = use_resource(my_recent_events);

    // ---- my SSH public keys (client-only fetch via same-origin session cookie) ----
    let mut ssh_keys: Signal<Option<Result<Vec<SshKeyItem>, String>>> = use_signal(|| None);
    let mut ssh_refresh = use_signal(|| 0u32);
    let mut ssh_name = use_signal(String::new);
    let mut ssh_pubkey = use_signal(String::new);
    let mut ssh_submitting = use_signal(|| false);
    let mut ssh_msg = use_signal(String::new);
    let mut ssh_is_err = use_signal(|| false);
    let mut ssh_confirm_delete = use_signal(|| Option::<String>::None);

    use_effect(move || {
        let _ = ssh_refresh();
        spawn(async move {
            if !cfg!(target_arch = "wasm32") {
                return;
            }
            let client = dioxus_fullstack::reqwest::Client::new();
            let res: Result<Vec<SshKeyItem>, String> =
                ssh_keys_rest(client.api_get("/api/v1/self/ssh-keys")).await;
            ssh_keys.set(Some(res));
            ssh_confirm_delete.set(None);
        });
    });

    let scope_label = |key: &'static str| -> String {
        match key {
            "admin" => t(lang, "管理员", "Admin").to_string(),
            "public-read" => t(lang, "公开代理只读", "Public Proxy Read").to_string(),
            _ => t(lang, "受限", "Scoped").to_string(),
        }
    };
    let scope_cls = |key: &'static str| -> &'static str {
        match key {
            "admin" => "badge badge-accent",
            "public-read" => "badge badge-ok",
            _ => "badge",
        }
    };

    let mut do_create = move || {
        if tok_submitting() {
            return;
        }
        let n = tok_name().trim().to_string();
        if n.is_empty() {
            tok_is_err.set(true);
            tok_msg.set(t(lang, "令牌名称不能为空", "Token name cannot be empty").to_string());
            return;
        }
        tok_submitting.set(true);
        tok_msg.set(String::new());
        let pr = tok_public_read();
        let days = expires_days_from_select(&tok_exp_days());
        spawn(async move {
            match create_my_token(CreateMyTokenInput {
                name: n,
                public_proxy_read: pr,
                expires_days: days,
            })
            .await
            {
                Ok(resp) => {
                    issued_secret.set(resp.token);
                    tok_is_err.set(false);
                    tok_msg.set(
                        t(
                            lang,
                            "令牌已创建，明文仅展示一次，请立即复制保存",
                            "Token created — plaintext shown once, copy it now",
                        )
                        .to_string(),
                    );
                    tok_name.set(String::new());
                    tok_exp_days.set("0".to_string());
                    tokens_res.restart();
                }
                Err(e) => {
                    tok_is_err.set(true);
                    tok_msg.set(e.to_string());
                }
            }
            tok_submitting.set(false);
        });
    };

    rsx! {
        h1 { class: "page-title", "{t(lang, \"个人中心\", \"My Profile\")}" }
        p { class: "page-sub",
            "{t(lang, \"管理你自己的访问令牌并查看最近活动（无需管理员权限）\", \"Manage your own access tokens and recent activity (no admin required)\")}"
        }

        // ---- welcome row ----
        div { class: "card", style: "display: flex; align-items: center; gap: 10px; flex-wrap: wrap;",
            span { class: "kpi-meta", style: "font-size: 0.95rem;",
                "{t(lang, \"当前登录：\", \"Signed in as \")}"
                strong { style: "color: var(--heading); font-size: 1.05rem;", "{username}" }
            }
            if is_admin {
                span { class: "badge badge-accent", "{t(lang, \"管理员\", \"Admin\")}" }
            } else {
                span { class: "badge", "{t(lang, \"普通用户\", \"User\")}" }
            }
        }

        // ---- my access tokens ----
        div { class: "card",
            h3 { style: "margin-top: 0;", "{t(lang, \"我的访问令牌\", \"My Access Tokens\")}" }
            p { class: "kpi-meta", style: "margin: 0 0 12px;",
                "{t(lang, \"仅显示归属于当前账号的令牌；新令牌不含管理员权限。\", \"Only tokens owned by your account are shown; new tokens never carry admin scope.\")}"
            }
            form {
                onsubmit: move |evt| {
                    evt.prevent_default();
                    do_create();
                },
                div { class: "form-grid",
                    div {
                        label { class: "kpi-label", r#for: "my-tok-name", "{t(lang, \"令牌名称\", \"Token Name\")}" }
                        input {
                            id: "my-tok-name",
                            class: "input",
                            style: "width: 100%;",
                            placeholder: t(lang, "名称（如 my-cli）", "Name (e.g. my-cli)"),
                            value: "{tok_name}",
                            oninput: move |e| tok_name.set(e.value()),
                        }
                    }
                    div {
                        label { class: "kpi-label", r#for: "my-tok-exp", "{t(lang, \"有效期\", \"Expires In\")}" }
                        select {
                            id: "my-tok-exp",
                            class: "input",
                            style: "width: 100%;",
                            value: "{tok_exp_days}",
                            onchange: move |e| tok_exp_days.set(e.value()),
                            option { value: "0", "{t(lang, \"永不过期\", \"Never expires\")}" }
                            option { value: "7", "{t(lang, \"7 天\", \"7 days\")}" }
                            option { value: "30", "{t(lang, \"30 天\", \"30 days\")}" }
                            option { value: "90", "{t(lang, \"90 天\", \"90 days\")}" }
                        }
                    }
                    div {
                        label { class: "kpi-label", r#for: "my-tok-pr", "{t(lang, \"作用域\", \"Scope\")}" }
                        label { class: "row", style: "gap: 6px; font-size: 0.88rem; padding-top: 8px;",
                            input {
                                id: "my-tok-pr",
                                r#type: "checkbox",
                                checked: tok_public_read(),
                                onchange: move |e| tok_public_read.set(e.checked()),
                            }
                            "{t(lang, \"公开代理只读\", \"Public Proxy Read\")}"
                        }
                    }
                }
                div { class: "row", style: "margin-top: 14px;",
                    button {
                        r#type: "submit",
                        class: "btn btn-primary",
                        disabled: tok_submitting(),
                        if tok_submitting() {
                            "{t(lang, \"创建中...\", \"Creating...\")}"
                        } else {
                            "{t(lang, \"创建令牌\", \"Create Token\")}"
                        }
                    }
                    if !tok_msg().is_empty() {
                        span {
                            class: if tok_is_err() { "badge badge-err" } else { "badge badge-ok" },
                            role: "status",
                            "{tok_msg}"
                        }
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
            match &*tokens_res.read_unchecked() {
                None => rsx! {
                    div { class: "skeleton",
                        div { class: "skeleton-line", style: "width: 45%;" }
                        div { class: "skeleton-line", style: "width: 62%;" }
                        div { class: "skeleton-line", style: "width: 36%;" }
                    }
                },
                Some(Err(e)) => rsx! {
                    div { class: "badge badge-err", role: "status", "{t(lang, \"错误\", \"Error\")}: {e}" }
                },
                Some(Ok(list)) if list.is_empty() => rsx! {
                    div { class: "kpi-meta", "{t(lang, \"暂无令牌，使用上方表单创建。\", \"No tokens yet — create one above.\")}" }
                },
                Some(Ok(list)) => rsx! {
                    div { class: "table-wrap",
                        table {
                            thead {
                                tr {
                                    th { "{t(lang, \"名称\", \"Name\")}" }
                                    th { "{t(lang, \"前缀\", \"Prefix\")}" }
                                    th { "{t(lang, \"作用域\", \"Scope\")}" }
                                    th { "{t(lang, \"过期时间\", \"Expires\")}" }
                                    th { "{t(lang, \"最近使用\", \"Last Used\")}" }
                                    th { "{t(lang, \"创建时间\", \"Created\")}" }
                                    th { "{t(lang, \"操作\", \"Actions\")}" }
                                }
                            }
                            tbody {
                                for tok in list.iter() {
                                    {
                                        let scope_key = format_scopes_summary(tok.is_admin, tok.public_proxy_read);
                                        let exp_txt = tok
                                            .expires_at
                                            .as_deref()
                                            .map(format_ts_short)
                                            .unwrap_or_else(|| t(lang, "永不过期", "Never").to_string());
                                        let last_txt = tok
                                            .last_used_at
                                            .as_deref()
                                            .map(format_ts_short)
                                            .unwrap_or_else(|| "-".to_string());
                                        let created_txt = format_ts_short(&tok.created_at);
                                        let tid = tok.id.clone();
                                        let tid_confirm = tid.clone();
                                        rsx! {
                                            tr {
                                                td { class: "mono", "{tok.name}" }
                                                td { class: "mono", "{tok.token_prefix}" }
                                                td {
                                                    span { class: "{scope_cls(scope_key)}", "{scope_label(scope_key)}" }
                                                }
                                                td { class: "mono", "{exp_txt}" }
                                                td { class: "mono", "{last_txt}" }
                                                td { class: "mono", "{created_txt}" }
                                                td {
                                                    if confirm_revoke() == Some(tid_confirm.clone()) {
                                                        button {
                                                            r#type: "button",
                                                            class: "btn btn-sm btn-danger",
                                                            onclick: move |_| {
                                                                confirm_revoke.set(None);
                                                                let id = tid_confirm.clone();
                                                                spawn(async move {
                                                                    match revoke_my_token(id).await {
                                                                        Ok(_) => {
                                                                            tok_is_err.set(false);
                                                                            tok_msg.set(t(lang, "令牌已吊销", "Token revoked").to_string());
                                                                            tokens_res.restart();
                                                                        }
                                                                        Err(e) => {
                                                                            tok_is_err.set(true);
                                                                            tok_msg.set(e.to_string());
                                                                        }
                                                                    }
                                                                });
                                                            },
                                                            "{t(lang, \"确认吊销?\", \"Confirm revoke?\")}"
                                                        }
                                                    } else {
                                                        button {
                                                            r#type: "button",
                                                            class: "btn btn-sm btn-danger",
                                                            onclick: move |_| {
                                                                confirm_revoke.set(Some(tid.clone()));
                                                                let mut cc = confirm_revoke;
                                                                let id = tid.clone();
                                                                spawn(async move {
                                                                    timer_sleep(Duration::from_secs(4)).await;
                                                                    if cc() == Some(id) {
                                                                        cc.set(None);
                                                                    }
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
                },
            }
        }

        // ---- my recent activity ----
        div { class: "card",
            h3 { style: "margin-top: 0;", "{t(lang, \"我的最近活动\", \"My Recent Activity\")}" }
            p { class: "kpi-meta", style: "margin: 0 0 12px;",
                "{t(lang, \"最近 20 条由当前账号触发的审计事件。\", \"The 20 most recent audit events triggered by your account.\")}"
            }
            match &*events_res.read_unchecked() {
                None => rsx! {
                    div { class: "skeleton",
                        div { class: "skeleton-line", style: "width: 50%;" }
                        div { class: "skeleton-line", style: "width: 68%;" }
                        div { class: "skeleton-line", style: "width: 40%;" }
                    }
                },
                Some(Err(e)) => rsx! {
                    div { class: "badge badge-err", role: "status", "{t(lang, \"错误\", \"Error\")}: {e}" }
                },
                Some(Ok(list)) if list.is_empty() => rsx! {
                    div { class: "kpi-meta",
                        "{t(lang, \"暂无活动记录。\", \"No activity recorded yet.\")}"
                    }
                },
                Some(Ok(list)) => rsx! {
                    div { class: "table-wrap",
                        table {
                            thead {
                                tr {
                                    th { "{t(lang, \"时间\", \"Time\")}" }
                                    th { "{t(lang, \"操作\", \"Action\")}" }
                                    th { "{t(lang, \"仓库\", \"Repository\")}" }
                                    th { "{t(lang, \"状态码\", \"Status\")}" }
                                    th { "{t(lang, \"传输 / 耗时\", \"Transfer / Duration\")}" }
                                }
                            }
                            tbody {
                                for ev in list.iter() {
                                    {
                                        let created_txt = format_ts_short(&ev.created_at);
                                        let repo_txt = ev
                                            .repo_name
                                            .clone()
                                            .or_else(|| ev.project_name.clone())
                                            .unwrap_or_else(|| "-".to_string());
                                        let stats = format_transfer_stats(ev.bytes_transferred, ev.duration_ms);
                                        let status_cls = if ev.status_code >= 500 {
                                            "badge badge-err"
                                        } else if ev.status_code >= 400 {
                                            "badge badge-warn"
                                        } else {
                                            "badge badge-ok"
                                        };
                                        rsx! {
                                            tr {
                                                td { class: "mono", "{created_txt}" }
                                                td { class: "mono", "{ev.action}" }
                                                td { class: "mono", "{repo_txt}" }
                                                td { span { class: "{status_cls}", "{ev.status_code}" } }
                                                td { class: "mono", "{stats}" }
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

        // ---- my SSH public keys ----
        div { class: "card",
            h3 { style: "margin-top: 0;", "{t(lang, \"SSH 公钥\", \"SSH Keys\")}" }
            p { class: "kpi-meta", style: "margin: 0 0 12px;",
                "{t(lang, \"绑定 OpenSSH 公钥后可通过只读 Git over SSH 克隆仓库。在终端运行 ssh-keygen -t ed25519 -C \\\"you@example.com\\\" 生成密钥对，粘贴 .pub 公钥内容。\", \"Bind an OpenSSH public key to clone repositories over read-only Git over SSH. Generate one with ssh-keygen -t ed25519 -C \\\"you@example.com\\\" and paste the .pub contents.\")}"
            }
            form {
                onsubmit: move |evt| {
                    evt.prevent_default();
                    if ssh_submitting() {
                        return;
                    }
                    let pk_text = ssh_pubkey().trim().to_string();
                    if pk_text.is_empty() {
                        ssh_is_err.set(true);
                        ssh_msg.set(t(lang, "请填写公钥内容", "Public key cannot be empty").to_string());
                        return;
                    }
                    ssh_submitting.set(true);
                    ssh_msg.set(String::new());
                    let body = serde_json::json!({
                        "name": ssh_name().trim(),
                        "public_key": pk_text,
                    });
                    spawn(async move {
                        let client = dioxus_fullstack::reqwest::Client::new();
                        match ssh_keys_rest::<SshKeyItem>(client.api_post("/api/v1/self/ssh-keys").json(&body)).await {
                            Ok(_) => {
                                ssh_is_err.set(false);
                                ssh_msg.set(t(lang, "SSH 公钥已添加", "SSH key added").to_string());
                                ssh_name.set(String::new());
                                ssh_pubkey.set(String::new());
                                ssh_refresh.set(ssh_refresh() + 1);
                            }
                            Err(e) => {
                                ssh_is_err.set(true);
                                ssh_msg.set(e.to_string());
                            }
                        }
                        ssh_submitting.set(false);
                    });
                },
                div { class: "form-grid",
                    div {
                        label { class: "kpi-label", r#for: "my-ssh-key-name", "{t(lang, \"密钥备注名称\", \"Key Name\")}" }
                        input {
                            id: "my-ssh-key-name",
                            class: "input",
                            style: "width: 100%;",
                            placeholder: t(lang, "如 laptop", "e.g. laptop"),
                            value: "{ssh_name}",
                            oninput: move |e| ssh_name.set(e.value()),
                        }
                    }
                    div { style: "grid-column: 1 / -1;",
                        label { class: "kpi-label", r#for: "my-ssh-key-pub", "{t(lang, \"OpenSSH 公钥\", \"OpenSSH Public Key\")}" }
                        textarea {
                            id: "my-ssh-key-pub",
                            class: "input mono",
                            style: "width: 100%; min-height: 72px; box-sizing: border-box;",
                            placeholder: "ssh-ed25519 AAAA...",
                            value: "{ssh_pubkey}",
                            oninput: move |e| ssh_pubkey.set(e.value()),
                        }
                    }
                }
                div { class: "row", style: "margin-top: 14px; flex-wrap: wrap;",
                    button {
                        r#type: "submit",
                        class: "btn btn-primary",
                        disabled: ssh_submitting(),
                        if ssh_submitting() {
                            "{t(lang, \"添加中...\", \"Adding...\")}"
                        } else {
                            "{t(lang, \"添加公钥\", \"Add SSH Key\")}"
                        }
                    }
                    if !ssh_msg().is_empty() {
                        span {
                            class: if ssh_is_err() { "badge badge-err" } else { "badge badge-ok" },
                            role: "status",
                            "{ssh_msg}"
                        }
                    }
                }
            }
            match &*ssh_keys.read_unchecked() {
                None => rsx! {
                    div { class: "skeleton", style: "margin-top: 12px;",
                        div { class: "skeleton-line", style: "width: 40%;" }
                        div { class: "skeleton-line", style: "width: 60%;" }
                    }
                },
                Some(Err(e)) => rsx! {
                    div { class: "badge badge-err", role: "status", style: "margin-top: 12px;", "{e}" }
                },
                Some(Ok(list)) if list.is_empty() => rsx! {
                    div { class: "kpi-meta", style: "margin-top: 12px;", "{t(lang, \"尚未绑定 SSH 公钥。\", \"No SSH keys added yet.\")}" }
                },
                Some(Ok(list)) => rsx! {
                    div { class: "table-wrap", style: "margin-top: 12px;",
                        table {
                            thead {
                                tr {
                                    th { "{t(lang, \"名称\", \"Name\")}" }
                                    th { "{t(lang, \"指纹\", \"Fingerprint\")}" }
                                    th { "{t(lang, \"添加时间\", \"Created\")}" }
                                    th { "{t(lang, \"操作\", \"Actions\")}" }
                                }
                            }
                            tbody {
                                for item in list.iter() {
                                    {
                                        let kid = item.id.clone();
                                        let kid_confirm = item.id.clone();
                                        let created_txt = format_ts_short(&item.created_at);
                                        rsx! {
                                            tr {
                                                td { class: "mono", "{item.name}" }
                                                td { class: "mono", style: "word-break: break-all;", "{item.fingerprint}" }
                                                td { class: "mono", "{created_txt}" }
                                                td {
                                                    if ssh_confirm_delete() == Some(kid_confirm.clone()) {
                                                        button {
                                                            r#type: "button",
                                                            class: "btn btn-sm btn-danger",
                                                            onclick: move |_| {
                                                                ssh_confirm_delete.set(None);
                                                                let id = kid_confirm.clone();
                                                                spawn(async move {
                                                                    let client = dioxus_fullstack::reqwest::Client::new();
                                                                    match ssh_keys_rest::<serde_json::Value>(
                                                                        client.api_delete(format!("/api/v1/self/ssh-keys/{id}"))
                                                                    ).await {
                                                                        Ok(_) => {
                                                                            ssh_is_err.set(false);
                                                                            ssh_msg.set(t(lang, "SSH 公钥已删除", "SSH key deleted").to_string());
                                                                            ssh_refresh.set(ssh_refresh() + 1);
                                                                        }
                                                                        Err(e) => {
                                                                            ssh_is_err.set(true);
                                                                            ssh_msg.set(e.to_string());
                                                                        }
                                                                    }
                                                                });
                                                            },
                                                            "{t(lang, \"确认删除?\", \"Confirm delete?\")}"
                                                        }
                                                    } else {
                                                        button {
                                                            r#type: "button",
                                                            class: "btn btn-sm btn-danger",
                                                            onclick: move |_| {
                                                                ssh_confirm_delete.set(Some(kid.clone()));
                                                                let mut cc = ssh_confirm_delete;
                                                                let id = kid.clone();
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
                },
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{
        expires_days_from_select, format_bytes, format_duration_ms, format_scopes_summary,
        format_transfer_stats, format_ts_short,
    };

    #[test]
    fn scopes_summary_keys() {
        assert_eq!(format_scopes_summary(true, true), "admin");
        assert_eq!(format_scopes_summary(false, true), "public-read");
        assert_eq!(format_scopes_summary(false, false), "scoped");
    }

    #[test]
    fn bytes_formatting() {
        assert_eq!(format_bytes(0), "0 B");
        assert_eq!(format_bytes(512), "512 B");
        assert_eq!(format_bytes(1536), "1.5 KB");
        assert_eq!(format_bytes(5 * 1024 * 1024), "5.0 MB");
        assert_eq!(format_bytes(3 * 1024 * 1024 * 1024), "3.00 GB");
        assert_eq!(format_bytes(-5), "0 B");
    }

    #[test]
    fn duration_formatting() {
        assert_eq!(format_duration_ms(0), "< 1 ms");
        assert_eq!(format_duration_ms(42), "42 ms");
        assert_eq!(format_duration_ms(1500), "1.50 s");
    }

    #[test]
    fn transfer_stats_combined() {
        let s = format_transfer_stats(2048, 120);
        assert_eq!(s, "2.0 KB · 120 ms");
    }

    #[test]
    fn expiry_select_values() {
        assert_eq!(expires_days_from_select("0"), None);
        assert_eq!(expires_days_from_select(""), None);
        assert_eq!(expires_days_from_select("7"), Some(7));
        assert_eq!(expires_days_from_select("30"), Some(30));
        assert_eq!(expires_days_from_select("90"), Some(90));
        assert_eq!(expires_days_from_select("abc"), None);
    }

    #[test]
    fn ts_short_truncates() {
        assert_eq!(
            format_ts_short("2027-01-02T03:04:05.123456Z"),
            "2027-01-02T03:04:05"
        );
        assert_eq!(format_ts_short(""), "");
    }
}
