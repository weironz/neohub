use super::Route;
use crate::rpc::fetch_repos;
use dioxus::prelude::*;
use neohub_types::format_bytes;

#[component]
pub fn ReposPage(kind: String) -> Element {
    let mut query = use_signal(String::new);
    let kind_for_fetch = kind.clone();
    let repos_res = use_resource(move || {
        let k = kind_for_fetch.clone();
        let q = query();
        async move { fetch_repos(Some(k), (!q.is_empty()).then_some(q)).await }
    });

    let title = if kind == "dataset" {
        "Datasets"
    } else {
        "Models"
    };

    rsx! {
        div { class: "row", style: "justify-content: space-between; margin-bottom: 16px;",
            div {
                h1 { class: "page-title", "{title}" }
                p { class: "page-sub", style: "margin-bottom:0;", "Cached proxy mirrors and privately hosted repositories" }
            }
            input {
                class: "input",
                placeholder: "Search namespace or repo...",
                value: "{query}",
                oninput: move |e| query.set(e.value()),
            }
        }

        match &*repos_res.read_unchecked() {
            None => rsx! { div { class: "card", "Loading repositories..." } },
            Some(Err(e)) => rsx! { div { class: "card badge-err", "Error: {e}" } },
            Some(Ok(list)) if list.is_empty() => rsx! {
                div { class: "card",
                    "No {title} cached yet. Point HF_ENDPOINT here or trigger a prewarm job from "
                    Link { to: Route::SyncJobs {}, "Sync Jobs" }
                    "."
                }
            },
            Some(Ok(list)) => rsx! {
                div { class: "grid-3",
                    for r in list.iter() {
                        div { class: "card",
                            Link {
                                to: Route::RepoDetail {
                                    repo_type: r.repo_type.api_segment().to_string(),
                                    ns: r.project_name.clone(),
                                    repo: r.name.clone(),
                                },
                                style: "font-weight:700; font-size:1.05rem;",
                                "{r.project_name}/{r.name}"
                            }
                            div { style: "margin: 8px 0;",
                                span { class: "badge", "{r.sync_mode.as_str()}" }
                                if r.is_pinned {
                                    span { class: "badge badge-ok", "Pinned" }
                                }
                                if r.is_private {
                                    span { class: "badge badge-warn", "Private" }
                                }
                                if let Some(lbl) = &r.model_meta.parameter_label {
                                    span { class: "badge badge-accent", "{lbl}" }
                                }
                                if let Some(dt) = &r.model_meta.dominant_dtype {
                                    span { class: "badge", "{dt}" }
                                }
                            }
                            div { class: "kpi-meta",
                                "Size: {format_bytes(r.total_size_bytes.max(0) as u64)} · Downloads: {r.download_count}"
                            }
                            if let Some(vram) = r.model_meta.recommended_vram_gb {
                                div { class: "kpi-meta", "Recommended VRAM: {vram} GiB" }
                            }
                        }
                    }
                }
            }
        }
    }
}
