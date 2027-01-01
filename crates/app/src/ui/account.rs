use super::i18n::{t, use_lang};
use super::AuthState;
use crate::rpc::{
    change_own_password_rpc, create_user_rpc, delete_user_rpc, fetch_users,
    reset_user_password_rpc, update_user_rpc, ChangePasswordInput, CreateUserInput,
    ResetPasswordInput, UpdateUserInput,
};
use dioxus::prelude::*;

#[component]
pub fn AccountPage() -> Element {
    let lang = use_lang();
    let auth = use_context::<AuthState>().0;
    let current_user = auth()
        .and_then(|s| s.username)
        .unwrap_or_else(|| "admin".to_string());

    // Self password change state
    let mut cur_pw = use_signal(String::new);
    let mut new_pw = use_signal(String::new);
    let mut confirm_pw = use_signal(String::new);
    let mut pw_msg = use_signal(String::new);
    let mut pw_is_err = use_signal(|| false);
    let mut pw_saving = use_signal(|| false);

    // Create user state
    let mut create_username = use_signal(String::new);
    let mut create_email = use_signal(String::new);
    let mut create_password = use_signal(String::new);
    let mut create_is_admin = use_signal(|| true);

    // Reset password inline state
    let mut reset_target_id = use_signal(String::new);
    let mut reset_target_name = use_signal(String::new);
    let mut reset_pw = use_signal(String::new);

    let mut admin_msg = use_signal(String::new);
    let mut admin_is_err = use_signal(|| false);
    let mut users_res = use_resource(fetch_users);

    let mut do_change_own_pw = move || {
        if pw_saving() {
            return;
        }
        let cp = cur_pw();
        let np = new_pw();
        let cf = confirm_pw();
        if np.len() < 8 {
            pw_is_err.set(true);
            pw_msg.set(
                t(
                    lang,
                    "新密码长度至少为 8 位",
                    "New password must be at least 8 characters",
                )
                .to_string(),
            );
            return;
        }
        if np != cf {
            pw_is_err.set(true);
            pw_msg.set(
                t(
                    lang,
                    "两次输入的新密码不一致",
                    "New password and confirmation do not match",
                )
                .to_string(),
            );
            return;
        }
        pw_saving.set(true);
        pw_msg.set(String::new());
        spawn(async move {
            match change_own_password_rpc(ChangePasswordInput {
                current_password: cp,
                new_password: np,
            })
            .await
            {
                Ok(()) => {
                    pw_is_err.set(false);
                    pw_msg.set(
                        t(
                            lang,
                            "密码已更新，下次登录请使用新密码",
                            "Password updated successfully",
                        )
                        .to_string(),
                    );
                    cur_pw.set(String::new());
                    new_pw.set(String::new());
                    confirm_pw.set(String::new());
                }
                Err(e) => {
                    pw_is_err.set(true);
                    pw_msg.set(e.to_string());
                }
            }
            pw_saving.set(false);
        });
    };

    rsx! {
        h1 { class: "page-title", "{t(lang, \"账号管理与密码安全\", \"Accounts & Security\")}" }
        p { class: "page-sub",
            "{t(lang, \"修改当前账号密码，管理系统管理员与普通用户账号\", \"Change your password and manage administrator & user accounts\")}"
        }

        // Card 1: Change own password
        div { class: "card",
            h3 { style: "margin-top: 0;",
                "{t(lang, \"修改当前账号密码\", \"Change My Password\")}"
                span { class: "badge badge-accent", style: "margin-left: 8px;", "{current_user}" }
            }
            form {
                onsubmit: move |evt| {
                    evt.prevent_default();
                    do_change_own_pw();
                },
                div { class: "form-grid",
                    div {
                        label { class: "kpi-label", r#for: "pw-current", "{t(lang, \"当前密码\", \"Current Password\")}" }
                        input {
                            id: "pw-current",
                            class: "input",
                            style: "width: 100%;",
                            r#type: "password",
                            autocomplete: "current-password",
                            placeholder: t(lang, "输入当前密码", "Enter current password"),
                            value: "{cur_pw}",
                            oninput: move |e| cur_pw.set(e.value()),
                        }
                    }
                    div {
                        label { class: "kpi-label", r#for: "pw-new", "{t(lang, \"新密码（至少 8 位）\", \"New Password (min 8 chars)\")}" }
                        input {
                            id: "pw-new",
                            class: "input",
                            style: "width: 100%;",
                            r#type: "password",
                            autocomplete: "new-password",
                            placeholder: t(lang, "输入新密码", "Enter new password"),
                            value: "{new_pw}",
                            oninput: move |e| new_pw.set(e.value()),
                        }
                    }
                    div {
                        label { class: "kpi-label", r#for: "pw-confirm", "{t(lang, \"确认新密码\", \"Confirm New Password\")}" }
                        input {
                            id: "pw-confirm",
                            class: "input",
                            style: "width: 100%;",
                            r#type: "password",
                            autocomplete: "new-password",
                            placeholder: t(lang, "再次输入新密码", "Re-enter new password"),
                            value: "{confirm_pw}",
                            oninput: move |e| confirm_pw.set(e.value()),
                        }
                    }
                }
                div { class: "row", style: "margin-top: 14px;",
                    button {
                        r#type: "submit",
                        class: "btn btn-primary",
                        disabled: pw_saving(),
                        if pw_saving() {
                            "{t(lang, \"保存中...\", \"Saving...\")}"
                        } else {
                            "{t(lang, \"更新密码\", \"Update Password\")}"
                        }
                    }
                    if !pw_msg().is_empty() {
                        span {
                            class: if pw_is_err() { "badge badge-err" } else { "badge badge-ok" },
                            role: "status",
                            "{pw_msg}"
                        }
                    }
                }
            }
        }

        // Card 2: Create user
        div { class: "card",
            h3 { style: "margin-top: 0;", "{t(lang, \"新建账号\", \"Create Account\")}" }
            div { class: "form-grid",
                input {
                    class: "input",
                    "aria-label": t(lang, "新账号用户名", "New account username"),
                    placeholder: t(lang, "用户名 (如 ops-admin)", "Username (e.g. ops-admin)"),
                    value: "{create_username}",
                    oninput: move |e| create_username.set(e.value()),
                }
                input {
                    class: "input",
                    "aria-label": t(lang, "新账号邮箱（可选）", "New account email (optional)"),
                    placeholder: t(lang, "邮箱（可选）", "Email (optional)"),
                    value: "{create_email}",
                    oninput: move |e| create_email.set(e.value()),
                }
                input {
                    class: "input",
                    r#type: "password",
                    "aria-label": t(lang, "初始密码（至少 8 位）", "Initial password (min 8 chars)"),
                    placeholder: t(lang, "初始密码（至少 8 位）", "Initial password (min 8 chars)"),
                    value: "{create_password}",
                    oninput: move |e| create_password.set(e.value()),
                }
            }
            div { class: "row", style: "margin-top: 12px;",
                label { class: "row", style: "gap: 6px; font-size: 0.88rem;",
                    input {
                        r#type: "checkbox",
                        checked: create_is_admin(),
                        onchange: move |e| create_is_admin.set(e.checked()),
                    }
                    "{t(lang, \"授予系统管理员权限（可登录控制台）\", \"System Admin (can sign in to console)\")}"
                }
                button {
                    r#type: "button",
                    class: "btn btn-primary",
                    onclick: move |_| {
                        let u = create_username();
                        let em = create_email();
                        let p = create_password();
                        let adm = create_is_admin();
                        spawn(async move {
                            match create_user_rpc(CreateUserInput {
                                username: u,
                                email: (!em.trim().is_empty()).then_some(em),
                                password: p,
                                is_sys_admin: adm,
                            })
                            .await
                            {
                                Ok(created) => {
                                    admin_is_err.set(false);
                                    admin_msg.set(format!(
                                        "{}: {}",
                                        t(lang, "已创建账号", "Created user"),
                                        created.username
                                    ));
                                    create_username.set(String::new());
                                    create_email.set(String::new());
                                    create_password.set(String::new());
                                    users_res.restart();
                                }
                                Err(e) => {
                                    admin_is_err.set(true);
                                    admin_msg.set(e.to_string());
                                }
                            }
                        });
                    },
                    "{t(lang, \"创建账号\", \"Create Account\")}"
                }
            }
            if !admin_msg().is_empty() {
                div { style: "margin-top: 10px;",
                    span {
                        class: if admin_is_err() { "badge badge-err" } else { "badge badge-ok" },
                        role: "status",
                        "{admin_msg}"
                    }
                }
            }
        }

        // Inline reset password modal-like card when triggered
        if !reset_target_id().is_empty() {
            div { class: "card", style: "border-color: var(--accent);",
                h3 { style: "margin-top: 0;",
                    "{t(lang, \"重置用户密码\", \"Reset Password for\")}: "
                    span { class: "mono", "{reset_target_name}" }
                }
                div { class: "row",
                    input {
                        class: "input",
                        style: "min-width: 260px;",
                        r#type: "password",
                        "aria-label": t(lang, "用户新密码（至少 8 位）", "New password for user (min 8 chars)"),
                        placeholder: t(lang, "输入新密码（至少 8 位）", "New password (min 8 chars)"),
                        value: "{reset_pw}",
                        oninput: move |e| reset_pw.set(e.value()),
                    }
                    button {
                        r#type: "button",
                        class: "btn btn-primary",
                        onclick: move |_| {
                            let id = reset_target_id();
                            let np = reset_pw();
                            spawn(async move {
                                match reset_user_password_rpc(ResetPasswordInput {
                                    id,
                                    new_password: np,
                                })
                                .await
                                {
                                    Ok(uname) => {
                                        admin_is_err.set(false);
                                        admin_msg.set(format!(
                                            "{}: {uname}",
                                            t(lang, "已重置密码", "Password reset for")
                                        ));
                                        reset_target_id.set(String::new());
                                        reset_target_name.set(String::new());
                                        reset_pw.set(String::new());
                                    }
                                    Err(e) => {
                                        admin_is_err.set(true);
                                        admin_msg.set(e.to_string());
                                    }
                                }
                            });
                        },
                        "{t(lang, \"确认重置\", \"Confirm Reset\")}"
                    }
                    button {
                        r#type: "button",
                        class: "btn",
                        onclick: move |_| {
                            reset_target_id.set(String::new());
                            reset_target_name.set(String::new());
                            reset_pw.set(String::new());
                        },
                        "{t(lang, \"取消\", \"Cancel\")}"
                    }
                }
            }
        }

        // Card 3: Users table
        div { class: "card",
            h3 { style: "margin-top: 0;", "{t(lang, \"账号列表\", \"Accounts\")}" }
            match &*users_res.read_unchecked() {
                None => rsx! {
                    div { class: "skeleton",
                        div { class: "skeleton-line", style: "width: 40%;" }
                        div { class: "skeleton-line", style: "width: 70%;" }
                        div { class: "skeleton-line", style: "width: 55%;" }
                    }
                },
                Some(Err(e)) => rsx! { div { class: "badge badge-err", "{e}" } },
                Some(Ok(list)) if list.is_empty() => rsx! {
                    div { class: "kpi-meta", "{t(lang, \"暂无数据库账号\", \"No accounts yet.\")}" }
                },
                Some(Ok(list)) => rsx! {
                    div { class: "table-wrap",
                    table {
                        thead {
                            tr {
                                th { "{t(lang, \"用户名\", \"Username\")}" }
                                th { "{t(lang, \"邮箱\", \"Email\")}" }
                                th { "{t(lang, \"角色\", \"Role\")}" }
                                th { "{t(lang, \"状态\", \"Status\")}" }
                                th { "{t(lang, \"创建时间\", \"Created\")}" }
                                th { "{t(lang, \"操作\", \"Actions\")}" }
                            }
                        }
                        tbody {
                            for u in list.iter() {
                                {
                                    let uid_reset = u.id.clone();
                                    let uname_reset = u.username.clone();
                                    let uid_toggle = u.id.clone();
                                    let email_toggle = u.email.clone();
                                    let is_admin_toggle = u.is_sys_admin;
                                    let next_active = !u.is_active;
                                    let uid_role = u.id.clone();
                                    let email_role = u.email.clone();
                                    let next_admin = !u.is_sys_admin;
                                    let active_role = u.is_active;
                                    let uid_del = u.id.clone();
                                    let is_self = u.username == current_user;
                                    let email_lbl = u.email.as_deref().unwrap_or("-");
                                    rsx! {
                                        tr {
                                            td { class: "mono",
                                                "{u.username}"
                                                if is_self {
                                                    span { class: "badge badge-accent", style: "margin-left: 6px;",
                                                        "{t(lang, \"当前\", \"You\")}"
                                                    }
                                                }
                                            }
                                            td { "{email_lbl}" }
                                            td {
                                                if u.is_sys_admin {
                                                    span { class: "badge badge-accent", "{t(lang, \"管理员\", \"Admin\")}" }
                                                } else {
                                                    span { class: "badge", "{t(lang, \"普通用户\", \"User\")}" }
                                                }
                                            }
                                            td {
                                                if u.is_active {
                                                    span { class: "badge badge-ok", "{t(lang, \"启用\", \"Active\")}" }
                                                } else {
                                                    span { class: "badge badge-err", "{t(lang, \"已禁用\", \"Disabled\")}" }
                                                }
                                            }
                                            td { class: "mono", "{&u.created_at[..19.min(u.created_at.len())]}" }
                                            td {
                                                div { class: "row", style: "gap: 6px;",
                                                    button {
                                                        r#type: "button",
                                                        class: "btn btn-sm",
                                                        onclick: move |_| {
                                                            reset_target_id.set(uid_reset.clone());
                                                            reset_target_name.set(uname_reset.clone());
                                                            reset_pw.set(String::new());
                                                        },
                                                        "{t(lang, \"重置密码\", \"Reset PW\")}"
                                                    }
                                                    if !is_self {
                                                        button {
                                                            r#type: "button",
                                                            class: "btn btn-sm",
                                                            onclick: move |_| {
                                                                let id = uid_role.clone();
                                                                let em = email_role.clone();
                                                                spawn(async move {
                                                                    match update_user_rpc(UpdateUserInput {
                                                                        id,
                                                                        email: em,
                                                                        is_sys_admin: next_admin,
                                                                        is_active: active_role,
                                                                    })
                                                                    .await
                                                                    {
                                                                        Ok(_) => {
                                                                            admin_is_err.set(false);
                                                                            admin_msg.set(t(lang, "已更新角色", "Role updated").to_string());
                                                                            users_res.restart();
                                                                        }
                                                                        Err(e) => {
                                                                            admin_is_err.set(true);
                                                                            admin_msg.set(e.to_string());
                                                                        }
                                                                    }
                                                                });
                                                            },
                                                            if u.is_sys_admin {
                                                                "{t(lang, \"降为普通\", \"Demote\")}"
                                                            } else {
                                                                "{t(lang, \"设为管理员\", \"Make Admin\")}"
                                                            }
                                                        }
                                                        button {
                                                            r#type: "button",
                                                            class: "btn btn-sm",
                                                            onclick: move |_| {
                                                                let id = uid_toggle.clone();
                                                                let em = email_toggle.clone();
                                                                spawn(async move {
                                                                    match update_user_rpc(UpdateUserInput {
                                                                        id,
                                                                        email: em,
                                                                        is_sys_admin: is_admin_toggle,
                                                                        is_active: next_active,
                                                                    })
                                                                    .await
                                                                    {
                                                                        Ok(_) => {
                                                                            admin_is_err.set(false);
                                                                            admin_msg.set(t(lang, "已更新状态", "Status updated").to_string());
                                                                            users_res.restart();
                                                                        }
                                                                        Err(e) => {
                                                                            admin_is_err.set(true);
                                                                            admin_msg.set(e.to_string());
                                                                        }
                                                                    }
                                                                });
                                                            },
                                                            if u.is_active {
                                                                "{t(lang, \"禁用\", \"Disable\")}"
                                                            } else {
                                                                "{t(lang, \"启用\", \"Enable\")}"
                                                            }
                                                        }
                                                        button {
                                                            r#type: "button",
                                                            class: "btn btn-sm btn-danger",
                                                            onclick: move |_| {
                                                                let id = uid_del.clone();
                                                                spawn(async move {
                                                                    match delete_user_rpc(id).await {
                                                                        Ok(uname) => {
                                                                            admin_is_err.set(false);
                                                                            admin_msg.set(format!(
                                                                                "{}: {uname}",
                                                                                t(lang, "已删除账号", "Deleted user")
                                                                            ));
                                                                            users_res.restart();
                                                                        }
                                                                        Err(e) => {
                                                                            admin_is_err.set(true);
                                                                            admin_msg.set(e.to_string());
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
