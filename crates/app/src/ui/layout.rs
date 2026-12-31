use super::i18n::{t, use_lang, PrefsControls};
use super::{AuthState, Route};
use crate::rpc::{logout_rpc, AuthSessionDto};
use dioxus::prelude::*;

#[component]
pub fn Shell() -> Element {
    let lang = use_lang();
    let mut auth = use_context::<AuthState>().0;
    let username = auth()
        .and_then(|s| s.username)
        .unwrap_or_else(|| "admin".to_string());

    rsx! {
        div { class: "shell",
            nav { class: "sidebar",
                div { class: "brand",
                    "Neo"
                    span { "Hub" }
                }
                div { class: "nav-section", "{t(lang, \"概览\", \"Overview\")}" }
                Link { class: "nav-link", to: Route::Dashboard {}, "{t(lang, \"仪表盘\", \"Dashboard\")}" }
                div { class: "nav-section", "{t(lang, \"资产仓库\", \"Registry\")}" }
                Link { class: "nav-link", to: Route::Models {}, "{t(lang, \"模型库\", \"Models\")}" }
                Link { class: "nav-link", to: Route::Datasets {}, "{t(lang, \"数据集\", \"Datasets\")}" }
                Link { class: "nav-link", to: Route::SyncJobs {}, "{t(lang, \"同步与预热\", \"Sync Jobs\")}" }
                Link { class: "nav-link", to: Route::Upstreams {}, "{t(lang, \"上游源\", \"Upstreams\")}" }
                div { class: "nav-section", "{t(lang, \"治理与安全\", \"Governance\")}" }
                Link { class: "nav-link", to: Route::Projects {}, "{t(lang, \"项目与配额\", \"Projects & RBAC\")}" }
                Link { class: "nav-link", to: Route::Tokens {}, "{t(lang, \"访问令牌\", \"Access Tokens\")}" }
                Link { class: "nav-link", to: Route::Account {}, "{t(lang, \"账号管理\", \"Accounts\")}" }
                Link { class: "nav-link", to: Route::Audit {}, "{t(lang, \"审计日志\", \"Audit Logs\")}" }

                div { class: "sidebar-footer",
                    PrefsControls { compact: true }
                    div { class: "kpi-meta", style: "padding: 0 2px; margin-top: 0;",
                        "{t(lang, \"当前登录：\", \"Signed in as \")}"
                        strong { style: "color: var(--heading);", "{username}" }
                    }
                    button {
                        r#type: "button",
                        class: "btn",
                        style: "width: 100%;",
                        onclick: move |_| {
                            spawn(async move {
                                let _ = logout_rpc().await;
                                auth.set(Some(AuthSessionDto {
                                    authenticated: false,
                                    username: None,
                                    is_admin: false,
                                }));
                            });
                        },
                        "{t(lang, \"退出登录\", \"Sign out\")}"
                    }
                }
            }
            main { class: "content",
                Outlet::<Route> {}
            }
        }
    }
}
