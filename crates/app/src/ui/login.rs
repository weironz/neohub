use super::i18n::{t, use_lang, PrefsControls};
use crate::rpc::{login_rpc, AuthSessionDto, LoginInput};
use dioxus::prelude::*;

#[component]
pub fn LoginPage(on_logged_in: EventHandler<AuthSessionDto>) -> Element {
    let lang = use_lang();
    let mut mode = use_signal(|| "password".to_string());
    let mut username = use_signal(|| "admin".to_string());
    let mut password = use_signal(String::new);
    let mut token = use_signal(String::new);
    let mut error_msg = use_signal(String::new);
    let mut submitting = use_signal(|| false);

    let mut do_login = move || {
        if submitting() {
            return;
        }
        let m = mode();
        let u = username();
        let p = password();
        let t_val = token();
        error_msg.set(String::new());
        submitting.set(true);
        spawn(async move {
            match login_rpc(LoginInput {
                mode: m,
                username: u,
                password: p,
                token: t_val,
            })
            .await
            {
                Ok(sess) => {
                    password.set(String::new());
                    token.set(String::new());
                    on_logged_in.call(sess);
                }
                Err(e) => {
                    let msg = e.to_string();
                    error_msg.set(msg);
                }
            }
            submitting.set(false);
        });
    };

    rsx! {
        div { class: "login-wrap",
            div { class: "login-topbar",
                PrefsControls {}
            }
            div { class: "login-card",
                div { class: "brand", style: "padding: 0 0 6px; font-size: 1.6rem;",
                    "Neo"
                    span { "Hub" }
                }
                p { class: "page-sub", style: "margin-bottom: 18px;",
                    "{t(lang, \"登录以访问模型仓库与分发控制台\", \"Sign in to access the model registry console\")}"
                }

                div { class: "tab-row",
                    button {
                        r#type: "button",
                        class: if mode() == "password" { "tab-btn active" } else { "tab-btn" },
                        onclick: move |_| {
                            mode.set("password".to_string());
                            error_msg.set(String::new());
                        },
                        "{t(lang, \"账号密码\", \"Password\")}"
                    }
                    button {
                        r#type: "button",
                        class: if mode() == "token" { "tab-btn active" } else { "tab-btn" },
                        onclick: move |_| {
                            mode.set("token".to_string());
                            error_msg.set(String::new());
                        },
                        "{t(lang, \"管理员令牌\", \"Admin Token\")}"
                    }
                }

                form {
                    onsubmit: move |evt| {
                        evt.prevent_default();
                        do_login();
                    },
                    if mode() == "password" {
                        div { class: "field",
                            label { class: "kpi-label", r#for: "login-username", "{t(lang, \"用户名\", \"Username\")}" }
                            input {
                                id: "login-username",
                                class: "input",
                                style: "width: 100%;",
                                autocomplete: "username",
                                placeholder: "admin",
                                value: "{username}",
                                oninput: move |e| username.set(e.value()),
                            }
                        }
                        div { class: "field",
                            label { class: "kpi-label", r#for: "login-password", "{t(lang, \"密码\", \"Password\")}" }
                            input {
                                id: "login-password",
                                class: "input",
                                style: "width: 100%;",
                                r#type: "password",
                                autocomplete: "current-password",
                                placeholder: t(lang, "请输入密码", "Enter password"),
                                value: "{password}",
                                oninput: move |e| password.set(e.value()),
                            }
                        }
                    } else {
                        div { class: "field",
                            label { class: "kpi-label", r#for: "login-token", "{t(lang, \"管理员令牌\", \"Admin Token\")}" }
                            input {
                                id: "login-token",
                                class: "input mono",
                                style: "width: 100%;",
                                r#type: "password",
                                autocomplete: "off",
                                placeholder: "nh_admin_... / nh_a_...",
                                value: "{token}",
                                oninput: move |e| token.set(e.value()),
                            }
                        }
                    }

                    if !error_msg().is_empty() {
                        div { class: "badge badge-err", role: "status", style: "display: block; padding: 8px 12px; border-radius: 8px; margin-bottom: 12px;",
                            "{error_msg}"
                        }
                    }

                    button {
                        r#type: "submit",
                        class: "btn btn-primary",
                        style: "width: 100%; padding: 10px 14px;",
                        disabled: submitting(),
                        if submitting() {
                            "{t(lang, \"登录中...\", \"Signing in...\")}"
                        } else {
                            "{t(lang, \"登录\", \"Sign in\")}"
                        }
                    }
                }
            }
        }
    }
}
