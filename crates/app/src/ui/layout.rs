use super::{AuthState, Route};
use crate::rpc::{logout_rpc, AuthSessionDto};
use dioxus::prelude::*;

#[component]
pub fn Shell() -> Element {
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
                div { class: "nav-section", "Overview" }
                Link { class: "nav-link", to: Route::Dashboard {}, "Dashboard" }
                div { class: "nav-section", "Registry" }
                Link { class: "nav-link", to: Route::Models {}, "Models" }
                Link { class: "nav-link", to: Route::Datasets {}, "Datasets" }
                Link { class: "nav-link", to: Route::SyncJobs {}, "Sync Jobs" }
                Link { class: "nav-link", to: Route::Upstreams {}, "Upstreams" }
                div { class: "nav-section", "Governance" }
                Link { class: "nav-link", to: Route::Projects {}, "Projects & RBAC" }
                Link { class: "nav-link", to: Route::Tokens {}, "Access Tokens" }
                Link { class: "nav-link", to: Route::Audit {}, "Audit Logs" }

                div { class: "sidebar-footer",
                    div { class: "kpi-meta", style: "margin-bottom: 8px; padding: 0 4px;",
                        "Signed in as "
                        strong { style: "color: var(--text);", "{username}" }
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
                        "Sign out"
                    }
                }
            }
            main { class: "content",
                Outlet::<Route> {}
            }
        }
    }
}
