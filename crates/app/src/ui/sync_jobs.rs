use crate::rpc::{cancel_sync_job, fetch_sync_jobs, retry_sync_job, trigger_prewarm};
use dioxus::prelude::*;
use neohub_types::{format_bytes, CreateSyncJobRequest, JobStatus, JobType, RepoKind};

#[component]
pub fn SyncJobsPage() -> Element {
    let mut ns = use_signal(|| "Qwen".to_string());
    let mut repo = use_signal(|| "Qwen2.5-0.5B-Instruct".to_string());
    let mut rev = use_signal(|| "main".to_string());
    let mut allow = use_signal(|| "*.safetensors,*.json,*.md".to_string());
    let mut ignore = use_signal(|| "*.bin,*.pt".to_string());
    let mut pin = use_signal(|| true);
    let mut notice = use_signal(String::new);
    let mut refresh = use_signal(|| 0u32);

    let jobs_res = use_resource(move || {
        let _ = refresh();
        async move { fetch_sync_jobs().await }
    });

    rsx! {
        h1 { class: "page-title", "Sync & Prewarm Jobs" }
        p { class: "page-sub", "Durable Redis-less job queue with glob filtering and automatic retries" }

        div { class: "card",
            h3 { style: "margin-top:0;", "New Model Prewarm Job" }
            div { class: "form-grid",
                input { class: "input", placeholder: "Namespace", value: "{ns}", oninput: move |e| ns.set(e.value()) }
                input { class: "input", placeholder: "Repository", value: "{repo}", oninput: move |e| repo.set(e.value()) }
                input { class: "input", placeholder: "Revision", value: "{rev}", oninput: move |e| rev.set(e.value()) }
                input { class: "input", placeholder: "Allow globs (comma)", value: "{allow}", oninput: move |e| allow.set(e.value()) }
                input { class: "input", placeholder: "Ignore globs (comma)", value: "{ignore}", oninput: move |e| ignore.set(e.value()) }
            }
            div { class: "row", style: "margin-top:12px;",
                label { class: "row",
                    input { r#type: "checkbox", checked: pin(), onchange: move |e| pin.set(e.checked()) }
                    "Pin model (exempt from LRU GC)"
                }
                button {
                    class: "btn btn-primary",
                    onclick: move |_| async move {
                        let split = |s: String| -> Vec<String> {
                            s.split(',').map(|x| x.trim().to_string()).filter(|x| !x.is_empty()).collect()
                        };
                        let req = CreateSyncJobRequest {
                            job_type: JobType::Prewarm,
                            repo_type: RepoKind::Model,
                            namespace: ns(),
                            repo: repo(),
                            revision: rev(),
                            allow_patterns: split(allow()),
                            ignore_patterns: split(ignore()),
                            pin: pin(),
                            priority: 100,
                            source_upstream: None,
                            target_upstream: None,
                            bundle_path: None,
                        };
                        match trigger_prewarm(req).await {
                            Ok(j) => {
                                notice.set(format!("Queued job {}", j.id));
                                refresh += 1;
                            }
                            Err(e) => notice.set(format!("Error: {e}")),
                        }
                    },
                    "Queue Prewarm"
                }
                button { class: "btn", onclick: move |_| refresh += 1, "Refresh" }
            }
            if !notice().is_empty() {
                div { class: "kpi-meta", style: "margin-top:8px;", "{notice}" }
            }
        }

        div { class: "card",
            h3 { style: "margin-top:0;", "Job History" }
            match &*jobs_res.read_unchecked() {
                None => rsx! { div { "Loading jobs..." } },
                Some(Err(e)) => rsx! { div { class: "badge badge-err", "Error: {e}" } },
                Some(Ok(jobs)) if jobs.is_empty() => rsx! { div { class: "kpi-meta", "No jobs yet." } },
                Some(Ok(jobs)) => rsx! {
                    table {
                        thead {
                            tr { th { "Type" } th { "Target" } th { "Status" } th { "Progress" } th { "Actions" } }
                        }
                        tbody {
                            for j in jobs.iter() {
                                {
                                    let jid_cancel = j.id.to_string();
                                    let jid_retry = j.id.to_string();
                                    let target = format!(
                                        "{}/{}@{}",
                                        j.payload.namespace.as_deref().unwrap_or("-"),
                                        j.payload.repo.as_deref().unwrap_or("-"),
                                        j.target_revision.as_deref().unwrap_or("main")
                                    );
                                    let status_cls = match j.status {
                                        JobStatus::Succeeded => "badge badge-ok",
                                        JobStatus::Failed | JobStatus::Cancelled => "badge badge-err",
                                        JobStatus::Running => "badge badge-accent",
                                        JobStatus::Pending => "badge badge-warn",
                                    };
                                    rsx! {
                                        tr {
                                            td { "{j.job_type.as_str()}" }
                                            td { class: "mono", "{target}" }
                                            td { span { class: "{status_cls}", "{j.status.as_str()}" } }
                                            td { "{format_bytes(j.progress_bytes.max(0) as u64)} / {format_bytes(j.total_bytes.max(0) as u64)}" }
                                            td {
                                                if matches!(j.status, JobStatus::Pending | JobStatus::Running) {
                                                    button {
                                                        class: "btn btn-danger",
                                                        onclick: move |_| {
                                                            let id = jid_cancel.clone();
                                                            async move { let _ = cancel_sync_job(id).await; refresh += 1; }
                                                        },
                                                        "Cancel"
                                                    }
                                                }
                                                if matches!(j.status, JobStatus::Failed | JobStatus::Cancelled) {
                                                    button {
                                                        class: "btn",
                                                        onclick: move |_| {
                                                            let id = jid_retry.clone();
                                                            async move { let _ = retry_sync_job(id).await; refresh += 1; }
                                                        },
                                                        "Retry"
                                                    }
                                                }
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
    }
}
