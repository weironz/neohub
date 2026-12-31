use crate::rpc::{login_rpc, AuthSessionDto, LoginInput};
use dioxus::prelude::*;

#[component]
pub fn LoginPage(on_logged_in: EventHandler<AuthSessionDto>) -> Element {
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
        let t = token();
        error_msg.set(String::new());
        submitting.set(true);
        spawn(async move {
            match login_rpc(LoginInput {
                mode: m,
                username: u,
                password: p,
                token: t,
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
            div { class: "login-card",
                div { class: "brand", style: "padding: 0 0 6px; font-size: 1.6rem;",
                    "Neo"
                    span { "Hub" }
                }
                p { class: "page-sub", style: "margin-bottom: 18px;",
                    "Sign in to access the model registry console"
                }

                div { class: "tab-row",
                    button {
                        r#type: "button",
                        class: if mode() == "password" { "tab-btn active" } else { "tab-btn" },
                        onclick: move |_| {
                            mode.set("password".to_string());
                            error_msg.set(String::new());
                        },
                        "Password"
                    }
                    button {
                        r#type: "button",
                        class: if mode() == "token" { "tab-btn active" } else { "tab-btn" },
                        onclick: move |_| {
                            mode.set("token".to_string());
                            error_msg.set(String::new());
                        },
                        "Admin Token"
                    }
                }

                form {
                    onsubmit: move |evt| {
                        evt.prevent_default();
                        do_login();
                    },
                    if mode() == "password" {
                        div { class: "field",
                            label { class: "kpi-label", "Username" }
                            input {
                                class: "input",
                                style: "width: 100%;",
                                autocomplete: "username",
                                placeholder: "admin",
                                value: "{username}",
                                oninput: move |e| username.set(e.value()),
                            }
                        }
                        div { class: "field",
                            label { class: "kpi-label", "Password" }
                            input {
                                class: "input",
                                style: "width: 100%;",
                                r#type: "password",
                                autocomplete: "current-password",
                                placeholder: "Enter password",
                                value: "{password}",
                                oninput: move |e| password.set(e.value()),
                            }
                        }
                    } else {
                        div { class: "field",
                            label { class: "kpi-label", "Admin Token" }
                            input {
                                class: "input mono",
                                style: "width: 100%;",
                                r#type: "password",
                                autocomplete: "off",
                                placeholder: "nh_admin_... or nh_a_...",
                                value: "{token}",
                                oninput: move |e| token.set(e.value()),
                            }
                        }
                    }

                    if !error_msg().is_empty() {
                        div { class: "badge badge-err", style: "display: block; padding: 8px 12px; border-radius: 8px; margin-bottom: 12px;",
                            "{error_msg}"
                        }
                    }

                    button {
                        r#type: "submit",
                        class: "btn btn-primary",
                        style: "width: 100%; padding: 10px 14px;",
                        disabled: submitting(),
                        if submitting() { "Signing in..." } else { "Sign in" }
                    }
                }
            }
        }
    }
}
