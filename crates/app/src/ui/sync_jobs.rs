use super::i18n::{t, use_lang};
use crate::rpc::{cancel_sync_job, fetch_sync_jobs, retry_sync_job, trigger_prewarm};
use dioxus::prelude::*;
use neohub_types::{format_bytes, CreateSyncJobRequest, JobStatus, JobType, RepoKind};

#[component]
pub fn SyncJobsPage() -> Element {
    let lang = use_lang();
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
        h1 { class: "page-title", "{t(lang, \"同步与预热任务\", \"Sync & Prewarm Jobs\")}" }
        p { class: "page-sub", "{t(lang, \"基于数据库原语的无 Redis 持久化任务队列，支持通配符过滤与自动重试\", \"Durable Redis-less job queue with glob filtering and automatic retries\")}" }

        div { class: "card",
            h3 { style: "margin-top:0;", "{t(lang, \"新建模型预热任务\", \"New Model Prewarm Job\")}" }
            div { class: "form-grid",
                input { class: "input", placeholder: t(lang, "命名空间", "Namespace"), value: "{ns}", oninput: move |e| ns.set(e.value()) }
                input { class: "input", placeholder: t(lang, "仓库名", "Repository"), value: "{repo}", oninput: move |e| repo.set(e.value()) }
                input { class: "input", placeholder: t(lang, "分支/版本", "Revision"), value: "{rev}", oninput: move |e| rev.set(e.value()) }
                input { class: "input", placeholder: t(lang, "包含通配符（逗号分隔）", "Allow globs (comma)"), value: "{allow}", oninput: move |e| allow.set(e.value()) }
                input { class: "input", placeholder: t(lang, "排除通配符（逗号分隔）", "Ignore globs (comma)"), value: "{ignore}", oninput: move |e| ignore.set(e.value()) }
            }
            div { class: "row", style: "margin-top:12px;",
                label { class: "row",
                    input { r#type: "checkbox", checked: pin(), onchange: move |e| pin.set(e.checked()) }
                    "{t(lang, \"固定模型（免除 LRU GC 驱逐）\", \"Pin model (exempt from LRU GC)\")}"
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
                                notice.set(format!("{}: {}", t(lang, "任务已入队", "Queued job"), j.id));
                                refresh += 1;
                            }
                            Err(e) => notice.set(format!("{}: {e}", t(lang, "错误", "Error"))),
                        }
                    },
                    "{t(lang, \"提交预热\", \"Queue Prewarm\")}"
                }
                button { class: "btn", onclick: move |_| refresh += 1, "{t(lang, \"刷新\", \"Refresh\")}" }
            }
            if !notice().is_empty() {
                div { class: "kpi-meta", style: "margin-top:8px;", "{notice}" }
            }
        }

        div { class: "card",
            h3 { style: "margin-top:0;", "{t(lang, \"任务历史\", \"Job History\")}" }
            match &*jobs_res.read_unchecked() {
                None => rsx! { div { "{t(lang, \"正在加载任务...\", \"Loading jobs...\")}" } },
                Some(Err(e)) => rsx! { div { class: "badge badge-err", "{t(lang, \"错误\", \"Error\")}: {e}" } },
                Some(Ok(jobs)) if jobs.is_empty() => rsx! { div { class: "kpi-meta", "{t(lang, \"暂无任务记录。\", \"No jobs yet.\")}" } },
                Some(Ok(jobs)) => rsx! {
                    table {
                        thead {
                            tr {
                                th { "{t(lang, \"类型\", \"Type\")}" }
                                th { "{t(lang, \"目标\", \"Target\")}" }
                                th { "{t(lang, \"状态\", \"Status\")}" }
                                th { "{t(lang, \"进度\", \"Progress\")}" }
                                th { "{t(lang, \"操作\", \"Actions\")}" }
                            }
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
                                                        class: "btn btn-sm btn-danger",
                                                        onclick: move |_| {
                                                            let id = jid_cancel.clone();
                                                            async move { let _ = cancel_sync_job(id).await; refresh += 1; }
                                                        },
                                                        "{t(lang, \"取消\", \"Cancel\")}"
                                                    }
                                                }
                                                if matches!(j.status, JobStatus::Failed | JobStatus::Cancelled) {
                                                    button {
                                                        class: "btn btn-sm",
                                                        onclick: move |_| {
                                                            let id = jid_retry.clone();
                                                            async move { let _ = retry_sync_job(id).await; refresh += 1; }
                                                        },
                                                        "{t(lang, \"重试\", \"Retry\")}"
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
