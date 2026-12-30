use crate::rpc::{fetch_repo_detail, toggle_repo_pin, trigger_prewarm};
use dioxus::prelude::*;
use neohub_types::{format_bytes, CreateSyncJobRequest, JobType, RepoKind};

#[component]
pub fn RepoDetailPage(repo_type: String, ns: String, repo: String) -> Element {
    let mut msg = use_signal(String::new);
    let mut refresh = use_signal(|| 0u32);
    let rt_c = repo_type.clone();
    let ns_c = ns.clone();
    let repo_c = repo.clone();
    let detail_res = use_resource(move || {
        let _ = refresh();
        let rt = rt_c.clone();
        let n = ns_c.clone();
        let r = repo_c.clone();
        async move { fetch_repo_detail(rt, n, r).await }
    });

    rsx! {
        h1 { class: "page-title", "{ns}/{repo}" }
        if !msg().is_empty() {
            div { class: "card badge-ok", "{msg}" }
        }

        match &*detail_res.read_unchecked() {
            None => rsx! { div { class: "card", "Loading repository..." } },
            Some(Err(e)) => rsx! { div { class: "card badge-err", "Error: {e}" } },
            Some(Ok(detail)) => {
                let r = &detail.repo;
                let meta = &r.model_meta;
                let repo_id = r.id.to_string();
                let is_pinned = r.is_pinned;
                let ns_btn = ns.clone();
                let repo_btn = repo.clone();
                let rt_btn = repo_type.clone();
                rsx! {
                    div { class: "row", style: "margin-bottom: 16px;",
                        span { class: "badge", "{r.sync_mode.as_str()}" }
                        if is_pinned {
                            span { class: "badge badge-ok", "Pinned (GC Exempt)" }
                        }
                        if let Some(c) = &detail.commit_oid {
                            span { class: "badge mono", "OID: {&c[..12.min(c.len())]}" }
                        }
                        button {
                            class: "btn",
                            onclick: move |_| {
                                let id = repo_id.clone();
                                async move {
                                    if toggle_repo_pin(id, !is_pinned).await.is_ok() {
                                        msg.set(if !is_pinned { "Pinned repository".into() } else { "Unpinned repository".into() });
                                        refresh += 1;
                                    }
                                }
                            },
                            if is_pinned { "Unpin" } else { "Pin Model" }
                        }
                        button {
                            class: "btn btn-primary",
                            onclick: move |_| {
                                let n = ns_btn.clone();
                                let rp = repo_btn.clone();
                                let rk = if rt_btn == "datasets" { RepoKind::Dataset } else { RepoKind::Model };
                                async move {
                                    let req = CreateSyncJobRequest {
                                        job_type: JobType::Prewarm,
                                        repo_type: rk,
                                        namespace: n,
                                        repo: rp,
                                        revision: "main".into(),
                                        allow_patterns: vec!["*.safetensors".into(), "*.json".into(), "*.md".into(), "*.gguf".into()],
                                        ignore_patterns: vec![],
                                        pin: true,
                                        priority: 50,
                                        source_upstream: None,
                                        target_upstream: None,
                                        bundle_path: None,
                                    };
                                    match trigger_prewarm(req).await {
                                        Ok(j) => msg.set(format!("Prewarm job queued: {}", j.id)),
                                        Err(e) => msg.set(format!("Failed: {e}")),
                                    }
                                }
                            },
                            "Prewarm & Pin"
                        }
                    }

                    if meta.format.is_some() || meta.recommended_vram_gb.is_some() {
                        div { class: "card",
                            h3 { style: "margin-top:0;", "Hardware & Tensor Profile" }
                            div { class: "grid-4",
                                div {
                                    div { class: "kpi-label", "Format / Arch" }
                                    div { "{meta.format.as_deref().unwrap_or(\"-\")} / {meta.architecture.as_deref().unwrap_or(\"-\")}" }
                                }
                                div {
                                    div { class: "kpi-label", "Parameters / Dtype" }
                                    div { "{meta.parameter_label.as_deref().unwrap_or(\"-\")} · {meta.dominant_dtype.as_deref().unwrap_or(\"-\")}" }
                                }
                                div {
                                    div { class: "kpi-label", "Recommended VRAM" }
                                    div { "{meta.recommended_vram_gb.unwrap_or(0)} GiB" }
                                }
                                div {
                                    div { class: "kpi-label", "Suggested GPU Spec" }
                                    div { "{meta.recommended_gpu_spec.as_deref().unwrap_or(\"-\")}" }
                                }
                            }
                            if !meta.dtype_bytes.is_empty() {
                                div { style: "margin-top:8px;",
                                    for (dt, bytes) in meta.dtype_bytes.iter() {
                                        span { class: "badge badge-accent", "{dt}: {format_bytes(*bytes)}" }
                                    }
                                }
                            }
                        }
                    }

                    div { class: "card",
                        h3 { style: "margin-top:0;", "Files ({detail.files.len()})" }
                        table {
                            thead {
                                tr { th { "Path" } th { "Size" } th { "Status" } th { "SHA-256" } }
                            }
                            tbody {
                                for f in detail.files.iter() {
                                    tr {
                                        td { class: "mono", "{f.file_path}" }
                                        td { "{format_bytes(f.size_bytes.max(0) as u64)}" }
                                        td {
                                            if f.ready {
                                                span { class: "badge badge-ok", "Cached" }
                                            } else {
                                                span { class: "badge badge-warn", "Not Cached" }
                                            }
                                            if f.is_lfs {
                                                span { class: "badge", "LFS" }
                                            }
                                        }
                                        td { class: "mono", "{&f.sha256[..12.min(f.sha256.len())]}" }
                                    }
                                }
                            }
                        }
                    }

                    if let Some(html) = &detail.readme_html {
                        div { class: "card md-body",
                            h3 { style: "margin-top:0;", "Model Card (README.md)" }
                            div { dangerous_inner_html: "{html}" }
                        }
                    }
                }
            }
        }
    }
}
