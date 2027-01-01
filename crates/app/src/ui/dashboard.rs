use std::time::Duration;

use super::i18n::{t, use_lang};
use crate::rpc::fetch_dashboard;
use dioxus::prelude::*;
use neohub_types::format_bytes;

const REFRESH_INTERVAL: Duration = Duration::from_secs(15);

#[component]
pub fn DashboardPage() -> Element {
    let lang = use_lang();

    // Bump this signal every REFRESH_INTERVAL to re-fetch metrics.
    let mut refresh = use_signal(|| 0u64);
    let stats_res = use_resource(move || {
        let tick = refresh();
        async move {
            let _ = tick;
            fetch_dashboard().await
        }
    });

    // #14 auto refresh every 15s
    use_effect(move || {
        spawn(async move {
            loop {
                super::timer_sleep(REFRESH_INTERVAL).await;
                refresh += 1;
            }
        });
    });

    rsx! {
        h1 { class: "page-title", "{t(lang, \"NeoHub 仪表盘\", \"NeoHub Dashboard\")}" }
        p { class: "page-sub", "{t(lang, \"纯 Rust Hugging Face 模型仓库与 Singleflight 流式穿透缓存\", \"Pure-Rust Hugging Face model registry & Singleflight streaming cache\")}" }

        match &*stats_res.read_unchecked() {
            None => rsx! {
                div { class: "grid-4",
                    div { class: "card",
                        span { class: "skeleton-line", style: "width: 45%;" }
                        span { class: "skeleton-line", style: "width: 70%;" }
                    }
                    div { class: "card",
                        span { class: "skeleton-line", style: "width: 55%;" }
                        span { class: "skeleton-line", style: "width: 40%;" }
                    }
                    div { class: "card",
                        span { class: "skeleton-line", style: "width: 35%;" }
                        span { class: "skeleton-line", style: "width: 65%;" }
                    }
                    div { class: "card",
                        span { class: "skeleton-line", style: "width: 50%;" }
                        span { class: "skeleton-line", style: "width: 75%;" }
                    }
                }
                div { class: "card",
                    span { class: "skeleton-line", style: "width: 30%;" }
                }
            },
            Some(Err(e)) => rsx! { div { class: "card badge-err", "{t(lang, \"加载仪表盘失败\", \"Failed to load dashboard\")}: {e}" } },
            Some(Ok(s)) => {
                let low_pct = s.gc_low_watermark_pct;
                let high_pct = s.gc_high_watermark_pct;
                let used_pct = s.storage_used_pct;
                rsx! {
                    div { class: "row", style: "margin-bottom: 18px;",
                        span { class: "badge badge-accent", "{t(lang, \"站点\", \"Site\")}: {s.site_id}" }
                        span { class: "badge badge-ok", "{t(lang, \"数据库\", \"DB\")}: {s.db_dialect}" }
                        span { class: "badge", "{t(lang, \"存储后端\", \"Storage\")}: {s.storage_backend}" }
                    }
                    div { class: "grid-4",
                        div { class: "card",
                            div { class: "kpi-label", "{t(lang, \"缓存命中率\", \"Cache Hit Ratio\")}" }
                            div { class: "kpi-value", "{s.cache_hit_ratio_pct:.1}%" }
                            div { class: "kpi-meta", "{t(lang, \"命中流量\", \"Served\")}: {format_bytes(s.cache_hit_bytes_total)}" }
                        }
                        div { class: "card",
                            div { class: "kpi-label", "{t(lang, \"节省出口带宽\", \"Egress Saved (Hits)\")}" }
                            div { class: "kpi-value", "{format_bytes(s.cache_hit_bytes_total)}" }
                            div { class: "kpi-meta", "{t(lang, \"上游回源\", \"Upstream fetched\")}: {format_bytes(s.upstream_fetch_bytes_total)}" }
                        }
                        div { class: "card",
                            div { class: "kpi-label", "{t(lang, \"仓库数量\", \"Repositories\")}" }
                            div { class: "kpi-value", "{s.total_repos}" }
                            div { class: "kpi-meta", "{t(lang, \"已固定\", \"Pinned\")}: {s.pinned_repos} · {t(lang, \"就绪分片\", \"Ready blobs\")}: {s.total_blobs_ready}" }
                        }
                        div { class: "card",
                            div { class: "kpi-label", "{t(lang, \"活跃传输\", \"Active Transfers\")}" }
                            div { class: "kpi-value", "{s.active_transfers}" }
                            div { class: "kpi-meta", "{t(lang, \"合并请求\", \"Coalesced\")}: {s.singleflight_coalesced_total} · {t(lang, \"任务\", \"Jobs\")}: {s.running_jobs} / {s.pending_jobs}" }
                        }
                    }
                    div { class: "card",
                        h3 { style: "margin-top:0;", "{t(lang, \"CAS 存储水位线\", \"CAS Storage Watermark\")}" }
                        div { class: "kpi-meta",
                            "{format_bytes(s.storage_used_bytes)} / {format_bytes(s.storage_capacity_bytes)} ({used_pct:.1}%) · GC {t(lang, \"低水位\", \"low\")} {low_pct}% / {t(lang, \"高水位\", \"high\")} {high_pct}%"
                        }
                        div { class: "bar-wrap",
                            div { class: "bar-fill", style: "width: {used_pct:.1}%;" }
                            div { class: "bar-mark", style: "left: {low_pct}%;" }
                            div { class: "bar-mark high", style: "left: {high_pct}%;" }
                        }
                    }
                }
            }
        }
    }
}
