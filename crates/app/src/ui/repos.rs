use std::time::Duration;

use super::i18n::{t, use_lang};
use super::Route;
use crate::rpc::fetch_repos;
use dioxus::prelude::*;
use neohub_types::format_bytes;

/// Debounce window for the repo search input.
const SEARCH_DEBOUNCE_MS: u64 = 300;

async fn search_debounce_delay() {
    super::timer_sleep(Duration::from_millis(SEARCH_DEBOUNCE_MS)).await;
}

#[component]
pub fn ReposPage(kind: String) -> Element {
    let lang = use_lang();
    let mut query = use_signal(String::new);
    let mut debounced = use_signal(String::new);
    // Generation counter: every keystroke bumps it, so a pending delayed task
    // can detect that it is stale and drop its (outdated) result.
    let mut search_gen = use_signal(|| 0u64);
    use_effect(move || {
        let q = query();
        let my_gen = *search_gen.peek() + 1;
        search_gen.set(my_gen);
        spawn(async move {
            search_debounce_delay().await;
            if search_gen() == my_gen {
                debounced.set(q);
            }
        });
    });

    let kind_for_fetch = kind.clone();
    let repos_res = use_resource(move || {
        let k = kind_for_fetch.clone();
        let q = debounced();
        async move { fetch_repos(Some(k), (!q.is_empty()).then_some(q)).await }
    });

    let title = if kind == "dataset" {
        t(lang, "数据集", "Datasets")
    } else {
        t(lang, "模型库", "Models")
    };

    rsx! {
        div { class: "row", style: "justify-content: space-between; margin-bottom: 16px;",
            div {
                h1 { class: "page-title", "{title}" }
                p { class: "page-sub", style: "margin-bottom:0;",
                    "{t(lang, \"缓存的代理镜像与私有托管仓库\", \"Cached proxy mirrors and privately hosted repositories\")}"
                }
            }
            input {
                class: "input",
                placeholder: t(lang, "搜索命名空间或仓库名...", "Search namespace or repo..."),
                value: "{query}",
                oninput: move |e| query.set(e.value()),
            }
        }

        match &*repos_res.read_unchecked() {
            None => rsx! {
                div { class: "grid-3",
                    for _ in 0..3 {
                        div { class: "card",
                            div { class: "skeleton-line", style: "width: 60%;" }
                            div { class: "skeleton-line", style: "width: 40%;" }
                            div { class: "skeleton-line", style: "width: 80%;" }
                        }
                    }
                }
            },
            Some(Err(e)) => rsx! { div { class: "card badge-err", "{t(lang, \"错误\", \"Error\")}: {e}" } },
            Some(Ok(list)) if list.is_empty() => rsx! {
                div { class: "card",
                    "{t(lang, \"暂无已缓存的仓库。请配置 HF_ENDPOINT 或前往 \", \"No repositories cached yet. Point HF_ENDPOINT here or trigger a prewarm job from \")}"
                    Link { to: Route::SyncJobs {}, "{t(lang, \"同步与预热\", \"Sync Jobs\")}" }
                    "{t(lang, \" 发起预热任务。\", \".\")}"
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
                                    span { class: "badge badge-ok", "{t(lang, \"已固定\", \"Pinned\")}" }
                                }
                                if r.is_private {
                                    span { class: "badge badge-warn", "{t(lang, \"私有\", \"Private\")}" }
                                }
                                if let Some(lbl) = &r.model_meta.parameter_label {
                                    span { class: "badge badge-accent", "{lbl}" }
                                }
                                if let Some(dt) = &r.model_meta.dominant_dtype {
                                    span { class: "badge", "{dt}" }
                                }
                            }
                            div { class: "kpi-meta",
                                "{t(lang, \"大小\", \"Size\")}: {format_bytes(r.total_size_bytes.max(0) as u64)} · {t(lang, \"下载次数\", \"Downloads\")}: {r.download_count}"
                            }
                            if let Some(vram) = r.model_meta.recommended_vram_gb {
                                div { class: "kpi-meta", "{t(lang, \"推荐显存\", \"Recommended VRAM\")}: {vram} GiB" }
                            }
                        }
                    }
                }
            }
        }
    }
}
