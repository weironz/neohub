use crate::rpc::fetch_dashboard;
use dioxus::prelude::*;
use neohub_types::format_bytes;

#[component]
pub fn DashboardPage() -> Element {
    let stats_res = use_resource(fetch_dashboard);

    rsx! {
        h1 { class: "page-title", "NeoHub Dashboard" }
        p { class: "page-sub", "Pure-Rust Hugging Face model registry & Singleflight streaming cache" }

        match &*stats_res.read_unchecked() {
            None => rsx! { div { class: "card", "Loading metrics..." } },
            Some(Err(e)) => rsx! { div { class: "card badge-err", "Failed to load dashboard: {e}" } },
            Some(Ok(s)) => {
                let low_pct = s.gc_low_watermark_pct;
                let high_pct = s.gc_high_watermark_pct;
                let used_pct = s.storage_used_pct;
                rsx! {
                    div { class: "row", style: "margin-bottom: 18px;",
                        span { class: "badge badge-accent", "Site: {s.site_id}" }
                        span { class: "badge badge-ok", "DB: {s.db_dialect}" }
                        span { class: "badge", "Storage: {s.storage_backend}" }
                    }
                    div { class: "grid-4",
                        div { class: "card",
                            div { class: "kpi-label", "Cache Hit Ratio" }
                            div { class: "kpi-value", "{s.cache_hit_ratio_pct:.1}%" }
                            div { class: "kpi-meta", "Served: {format_bytes(s.cache_hit_bytes_total)}" }
                        }
                        div { class: "card",
                            div { class: "kpi-label", "Egress Saved (Hits)" }
                            div { class: "kpi-value", "{format_bytes(s.cache_hit_bytes_total)}" }
                            div { class: "kpi-meta", "Upstream fetched: {format_bytes(s.upstream_fetch_bytes_total)}" }
                        }
                        div { class: "card",
                            div { class: "kpi-label", "Repositories" }
                            div { class: "kpi-value", "{s.total_repos}" }
                            div { class: "kpi-meta", "Pinned: {s.pinned_repos} · Ready blobs: {s.total_blobs_ready}" }
                        }
                        div { class: "card",
                            div { class: "kpi-label", "Active Transfers" }
                            div { class: "kpi-value", "{s.active_transfers}" }
                            div { class: "kpi-meta", "Coalesced: {s.singleflight_coalesced_total} · Jobs: {s.running_jobs} run / {s.pending_jobs} pend" }
                        }
                    }
                    div { class: "card",
                        h3 { style: "margin-top:0;", "CAS Storage Watermark" }
                        div { class: "kpi-meta",
                            "{format_bytes(s.storage_used_bytes)} / {format_bytes(s.storage_capacity_bytes)} ({used_pct:.1}%) · GC low {low_pct}% / high {high_pct}%"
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
