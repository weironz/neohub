use super::Route;
use dioxus::prelude::*;

#[component]
pub fn Shell() -> Element {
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
            }
            main { class: "content",
                Outlet::<Route> {}
            }
        }
    }
}
