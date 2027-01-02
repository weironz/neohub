use super::i18n::{t, use_lang, QuickPrefs, SettingsMenu};
use super::{AuthState, Route};
use crate::rpc::{logout_rpc, AuthSessionDto};
use dioxus::prelude::*;

/// Returns true when `target` should be highlighted for the current `route`.
/// RepoDetail highlights its parent registry (datasets → Datasets, otherwise Models).
fn nav_active(current: &Route, target: &Route) -> bool {
    match (current, target) {
        (Route::RepoDetail { repo_type, .. }, Route::Models {}) => repo_type != "datasets",
        (Route::RepoDetail { repo_type, .. }, Route::Datasets {}) => repo_type == "datasets",
        _ => current == target,
    }
}

#[component]
pub fn Shell() -> Element {
    let lang = use_lang();
    let mut auth = use_context::<AuthState>().0;
    let username = auth()
        .and_then(|s| s.username)
        .unwrap_or_else(|| "admin".to_string());

    let route = use_route::<Route>();
    let nav_cls = |target: Route| -> &'static str {
        if nav_active(&route, &target) {
            "nav-link active"
        } else {
            "nav-link"
        }
    };

    rsx! {
        div { class: "shell",
            nav { class: "sidebar",
                div { class: "brand",
                    "Neo"
                    span { "Hub" }
                }
                div { class: "nav-section", "{t(lang, \"概览\", \"Overview\")}" }
                Link { class: nav_cls(Route::Dashboard {}), to: Route::Dashboard {}, "{t(lang, \"仪表盘\", \"Dashboard\")}" }
                div { class: "nav-section", "{t(lang, \"资产仓库\", \"Registry\")}" }
                Link { class: nav_cls(Route::Models {}), to: Route::Models {}, "{t(lang, \"模型库\", \"Models\")}" }
                Link { class: nav_cls(Route::Datasets {}), to: Route::Datasets {}, "{t(lang, \"数据集\", \"Datasets\")}" }
                Link { class: nav_cls(Route::SyncJobs {}), to: Route::SyncJobs {}, "{t(lang, \"同步与预热\", \"Sync Jobs\")}" }
                Link { class: nav_cls(Route::Upstreams {}), to: Route::Upstreams {}, "{t(lang, \"上游源\", \"Upstreams\")}" }
                div { class: "nav-section", "{t(lang, \"治理与安全\", \"Governance\")}" }
                Link { class: nav_cls(Route::Projects {}), to: Route::Projects {}, "{t(lang, \"项目与配额\", \"Projects & RBAC\")}" }
                Link { class: nav_cls(Route::Tokens {}), to: Route::Tokens {}, "{t(lang, \"访问令牌\", \"Access Tokens\")}" }
                Link { class: nav_cls(Route::Account {}), to: Route::Account {}, "{t(lang, \"账号管理\", \"Accounts\")}" }
                Link { class: nav_cls(Route::Profile {}), to: Route::Profile {}, "{t(lang, \"个人中心\", \"My Profile\")}" }
                Link { class: nav_cls(Route::Audit {}), to: Route::Audit {}, "{t(lang, \"审计日志\", \"Audit Logs\")}" }

                div { class: "sidebar-footer",
                    SettingsMenu {}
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
                div { class: "content-header",
                    div { class: "content-header-spacer" }
                    QuickPrefs {}
                }
                Outlet::<Route> {}
            }
        }
    }
}
