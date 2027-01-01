use super::i18n::{t, use_lang};
use super::timer_sleep;
use crate::rpc::{cancel_sync_job, fetch_sync_jobs, retry_sync_job, trigger_prewarm};
use dioxus::prelude::*;
use neohub_types::{format_bytes, CreateSyncJobRequest, JobStatus, JobType, RepoKind, SyncJob};
use std::time::Duration;

/// Empty by default: fetching all files avoids silently dropping non-standard files such as
/// `chat_template.jinja`, `LICENSE`, `.gitattributes`, or `.bin`/`.pt` weights required by some
/// models. Users can still narrow a prewarm with explicit globs.
pub(crate) fn split_globs(raw: &str) -> Vec<String> {
    raw.split(',')
        .map(|x| x.trim().to_string())
        .filter(|x| !x.is_empty())
        .collect()
}

/// Trim-based form validation: namespace and repository must both be non-empty.
pub(crate) fn form_fields_valid(namespace: &str, repository: &str) -> bool {
    !namespace.trim().is_empty() && !repository.trim().is_empty()
}

/// A Running job whose attempts are exhausted is considered stale (interrupted).
/// Additionally, a Running job whose heartbeat is older than 120s counts as stale.
pub(crate) fn is_job_stale(job: &SyncJob) -> bool {
    // web-time: std's SystemTime::now() panics ("time not implemented") on
    // wasm32-unknown-unknown, which aborted the whole client runtime the first
    // time a job row rendered (page freeze). web_time routes to JS Date on wasm
    // and delegates to std everywhere else.
    let now_ts = web_time::SystemTime::now()
        .duration_since(web_time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    is_job_stale_at(job, now_ts)
}

/// Testable core of [`is_job_stale`]; `now_ts` is the current unix timestamp in seconds.
pub(crate) fn is_job_stale_at(job: &SyncJob, now_ts: i64) -> bool {
    if !matches!(job.status, JobStatus::Running) {
        return false;
    }
    if job.max_attempts > 0 && job.attempts >= job.max_attempts {
        return true;
    }
    if let Some(hb) = job.heartbeat_at {
        if now_ts - hb.timestamp() > HEARTBEAT_STALE_SECS {
            return true;
        }
    }
    false
}

const HEARTBEAT_STALE_SECS: i64 = 120;

/// Client-side predicate for a single job; see [`filter_jobs`].
pub(crate) fn job_matches(job: &SyncJob, status_filter: &str, type_filter: &str) -> bool {
    let status_ok = match status_filter {
        "pending" => matches!(job.status, JobStatus::Pending),
        "running" => matches!(job.status, JobStatus::Running) && !is_job_stale(job),
        "succeeded" => matches!(job.status, JobStatus::Succeeded),
        "failed" => matches!(job.status, JobStatus::Failed),
        "cancelled" => matches!(job.status, JobStatus::Cancelled),
        "stale" => is_job_stale(job),
        _ => true,
    };
    let type_ok = type_filter == "all" || job.job_type.as_str() == type_filter;
    status_ok && type_ok
}

/// Client-side filtering of fetched jobs. `status_filter` supports a dedicated "stale"
/// bucket; "running" excludes stale jobs so each job appears in exactly one status bucket.
/// Returns owned clones so callers can hold the result across renders.
pub(crate) fn filter_jobs(
    jobs: &[SyncJob],
    status_filter: &str,
    type_filter: &str,
) -> Vec<SyncJob> {
    jobs.iter()
        .filter(|j| job_matches(j, status_filter, type_filter))
        .cloned()
        .collect()
}

/// Truncate an error message to at most `max_chars` characters (char-boundary safe).
pub(crate) fn truncate_chars(s: &str, max_chars: usize) -> String {
    if s.chars().count() <= max_chars {
        s.to_string()
    } else {
        s.chars().take(max_chars).collect()
    }
}

const ERR_TITLE_MAX_CHARS: usize = 200;

#[component]
pub fn SyncJobsPage() -> Element {
    let lang = use_lang();
    let mut ns = use_signal(|| "Qwen".to_string());
    let mut repo = use_signal(|| "Qwen2.5-0.5B-Instruct".to_string());
    let mut rev = use_signal(|| "main".to_string());
    let mut allow = use_signal(String::new);
    let mut ignore = use_signal(String::new);
    let mut pin = use_signal(|| true);
    let mut notice = use_signal(String::new);
    let mut refresh = use_signal(|| 0u32);
    let mut submitting = use_signal(|| false);
    let mut confirm_cancel = use_signal(|| Option::<uuid::Uuid>::None);
    let mut status_filter = use_signal(|| "all".to_string());
    let mut type_filter = use_signal(|| "all".to_string());

    let jobs_res = use_resource(move || {
        let _ = refresh();
        async move { fetch_sync_jobs().await }
    });

    // Auto-refresh: poll every 5s while any job is pending/running, otherwise every 15s.
    // Spawned once; the loop re-reads the resource each iteration, so no re-spawn flicker.
    use_effect(move || {
        let mut refresh = refresh;
        let jobs = jobs_res;
        spawn(async move {
            loop {
                let has_active = {
                    let guard = jobs.read_unchecked();
                    guard
                        .as_ref()
                        .and_then(|r| r.as_ref().ok())
                        .is_some_and(|js| {
                            js.iter().any(|j| {
                                matches!(j.status, JobStatus::Pending | JobStatus::Running)
                            })
                        })
                };
                let secs: u64 = if has_active { 5 } else { 15 };
                timer_sleep(Duration::from_secs(secs)).await;
                refresh += 1;
            }
        });
    });

    // Any list refresh invalidates a pending cancel confirmation.
    use_effect(move || {
        let _ = refresh();
        confirm_cancel.set(None);
    });

    rsx! {
        h1 { class: "page-title", "{t(lang, \"同步与预热任务\", \"Sync & Prewarm Jobs\")}" }
        p { class: "page-sub", "{t(lang, \"基于数据库原语的无 Redis 持久化任务队列，支持通配符过滤与自动重试\", \"Durable Redis-less job queue with glob filtering and automatic retries\")}" }

        div { class: "card",
            h3 { style: "margin-top:0;", "{t(lang, \"新建模型预热任务\", \"New Model Prewarm Job\")}" }
            p { class: "kpi-meta", style: "margin:0 0 12px;",
                "{t(lang, \"命名空间与仓库名对应 HF 的 owner/repo；包含/排除通配符留空即拉取全部文件，多个模式用逗号分隔。\", \"Namespace and Repository map to the HF owner/repo; leave Allow/Ignore globs empty to fetch every file (separate multiple patterns with commas).\")}"
            }
            div { class: "form-grid",
                div {
                    label { class: "kpi-label", "{t(lang, \"命名空间（owner）\", \"Namespace (owner)\")}" }
                    input {
                        class: "input", style: "width: 100%;",
                        placeholder: t(lang, "例如 zai-org", "e.g. zai-org"),
                        value: "{ns}", oninput: move |e| ns.set(e.value())
                    }
                }
                div {
                    label { class: "kpi-label", "{t(lang, \"仓库名（repo）\", \"Repository (repo)\")}" }
                    input {
                        class: "input", style: "width: 100%;",
                        placeholder: t(lang, "例如 GLM-5.4", "e.g. GLM-5.4"),
                        value: "{repo}", oninput: move |e| repo.set(e.value())
                    }
                }
                div {
                    label { class: "kpi-label", "{t(lang, \"分支 / 版本\", \"Revision\")}" }
                    input {
                        class: "input", style: "width: 100%;",
                        placeholder: "main",
                        value: "{rev}", oninput: move |e| rev.set(e.value())
                    }
                }
                div {
                    label { class: "kpi-label", "{t(lang, \"包含通配符（留空 = 全部文件）\", \"Allow globs (empty = all files)\")}" }
                    input {
                        class: "input", style: "width: 100%;",
                        placeholder: t(lang, "可选，如 *.safetensors,*.json", "Optional, e.g. *.safetensors,*.json"),
                        value: "{allow}", oninput: move |e| allow.set(e.value())
                    }
                }
                div {
                    label { class: "kpi-label", "{t(lang, \"排除通配符（可选）\", \"Ignore globs (optional)\")}" }
                    input {
                        class: "input", style: "width: 100%;",
                        placeholder: t(lang, "可选，逗号分隔", "Optional, comma-separated"),
                        value: "{ignore}", oninput: move |e| ignore.set(e.value())
                    }
                }
            }
            div { class: "row", style: "margin-top:12px;",
                label { class: "row",
                    input { r#type: "checkbox", checked: pin(), onchange: move |e| pin.set(e.checked()) }
                    "{t(lang, \"固定模型（免除 LRU GC 驱逐）\", \"Pin model (exempt from LRU GC)\")}"
                }
                button {
                    class: "btn btn-primary",
                    disabled: !form_fields_valid(&ns(), &repo()) || submitting(),
                    onclick: move |_| {
                        if !form_fields_valid(&ns(), &repo()) || submitting() {
                            return;
                        }
                        submitting.set(true);
                        spawn(async move {
                            let req = CreateSyncJobRequest {
                                job_type: JobType::Prewarm,
                                repo_type: RepoKind::Model,
                                namespace: ns(),
                                repo: repo(),
                                revision: rev(),
                                allow_patterns: split_globs(&allow()),
                                ignore_patterns: split_globs(&ignore()),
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
                            submitting.set(false);
                        });
                    },
                    if submitting() {
                        "{t(lang, \"提交中...\", \"Submitting...\")}"
                    } else {
                        "{t(lang, \"提交预热\", \"Queue Prewarm\")}"
                    }
                }
                button { class: "btn", onclick: move |_| refresh += 1, "{t(lang, \"刷新\", \"Refresh\")}" }
                if !form_fields_valid(&ns(), &repo()) {
                    span { class: "kpi-meta",
                        "{t(lang, \"请填写命名空间与仓库名\", \"Fill in namespace and repository\")}"
                    }
                }
            }
            if !notice().is_empty() {
                div { class: "kpi-meta", role: "status", style: "margin-top:8px;", "{notice}" }
            }
        }

        div { class: "card",
            h3 { style: "margin-top:0;", "{t(lang, \"任务历史\", \"Job History\")}" }
            match &*jobs_res.read_unchecked() {
                None => rsx! { div { "{t(lang, \"正在加载任务...\", \"Loading jobs...\")}" } },
                Some(Err(e)) => rsx! { div { class: "badge badge-err", "{t(lang, \"错误\", \"Error\")}: {e}" } },
                Some(Ok(jobs)) if jobs.is_empty() => rsx! { div { class: "kpi-meta", "{t(lang, \"暂无任务记录。\", \"No jobs yet.\")}" } },
                Some(Ok(jobs)) => {
                    let count = filter_jobs(jobs, &status_filter(), &type_filter()).len();
                    rsx! {
                        div { class: "row", style: "margin:0 0 12px; flex-wrap:wrap; gap:8px; align-items:center;",
                            select {
                                class: "input",
                                value: "{status_filter}",
                                onchange: move |e| status_filter.set(e.value()),
                                option { value: "all", "{t(lang, \"全部状态\", \"All statuses\")}" }
                                option { value: "pending", "{t(lang, \"等待\", \"Pending\")}" }
                                option { value: "running", "{t(lang, \"运行中\", \"Running\")}" }
                                option { value: "succeeded", "{t(lang, \"成功\", \"Succeeded\")}" }
                                option { value: "failed", "{t(lang, \"失败\", \"Failed\")}" }
                                option { value: "cancelled", "{t(lang, \"已取消\", \"Cancelled\")}" }
                                option { value: "stale", "{t(lang, \"已中断\", \"Stale\")}" }
                            }
                            select {
                                class: "input",
                                value: "{type_filter}",
                                onchange: move |e| type_filter.set(e.value()),
                                option { value: "all", "{t(lang, \"全部类型\", \"All types\")}" }
                                option { value: JobType::Prewarm.as_str(), "{t(lang, \"预热\", \"Prewarm\")}" }
                                option { value: JobType::ReplicatePull.as_str(), "{t(lang, \"同步拉取\", \"Replicate Pull\")}" }
                                option { value: JobType::ReplicatePush.as_str(), "{t(lang, \"同步推送\", \"Replicate Push\")}" }
                                option { value: JobType::BundleImport.as_str(), "{t(lang, \"包导入\", \"Bundle Import\")}" }
                                option { value: JobType::Gc.as_str(), "GC" }
                            }
                            span { class: "kpi-meta",
                                "{t(lang, \"共 \", \"Total \")}{count} {t(lang, \"条\", \"jobs\")}"
                            }
                        }
                        div { class: "table-wrap",
                            table {
                                thead {
                                    tr {
                                        th { "{t(lang, \"类型\", \"Type\")}" }
                                        th { "{t(lang, \"目标\", \"Target\")}" }
                                        th { "{t(lang, \"状态\", \"Status\")}" }
                                        th { "{t(lang, \"尝试\", \"Attempts\")}" }
                                        th { "{t(lang, \"进度\", \"Progress\")}" }
                                        th { "{t(lang, \"操作\", \"Actions\")}" }
                                    }
                                }
                                tbody {
                                    for j in jobs
                                        .iter()
                                        .filter(|j| job_matches(j, &status_filter(), &type_filter()))
                                    {
                                        {
                                            let jid_cancel = j.id.to_string();
                                            let jid_retry = j.id.to_string();
                                            let jid_uuid = j.id;
                                            let target = format!(
                                                "{}/{}@{}",
                                                j.payload.namespace.as_deref().unwrap_or("-"),
                                                j.payload.repo.as_deref().unwrap_or("-"),
                                                j.target_revision.as_deref().unwrap_or("main")
                                            );
                                            let stale = is_job_stale(j);
                                            let err_title = j
                                                .last_error
                                                .as_deref()
                                                .map(|e| truncate_chars(e, ERR_TITLE_MAX_CHARS))
                                                .unwrap_or_default();
                                            let status_cls = if stale {
                                                "badge badge-err"
                                            } else {
                                                match j.status {
                                                    JobStatus::Succeeded => "badge badge-ok",
                                                    JobStatus::Failed | JobStatus::Cancelled => "badge badge-err",
                                                    JobStatus::Running => "badge badge-accent",
                                                    JobStatus::Pending => "badge badge-warn",
                                                }
                                            };
                                            let status_text: String = if stale {
                                                t(lang, "已中断 (attempts 耗尽)", "Stale (attempts exhausted)").to_string()
                                            } else {
                                                j.status.as_str().to_string()
                                            };
                                            let total = j.total_bytes.max(0) as u64;
                                            let done = j.progress_bytes.max(0) as u64;
                                            let pct = if total > 0 {
                                                (done as f64 / total as f64 * 100.0).clamp(0.0, 100.0)
                                            } else {
                                                0.0
                                            };
                                            rsx! {
                                                tr {
                                                    td { "{j.job_type.as_str()}" }
                                                    td { class: "mono", "{target}" }
                                                    td {
                                                        span {
                                                            class: "{status_cls}",
                                                            title: "{err_title}",
                                                            "{status_text}"
                                                        }
                                                    }
                                                    td { "{j.attempts}/{j.max_attempts}" }
                                                    td {
                                                        if total > 0 {
                                                            div { class: "bar-wrap",
                                                                div { class: "bar-fill", style: "width: {pct:.1}%;" }
                                                            }
                                                            span { class: "kpi-meta", "{pct:.0}%" }
                                                        }
                                                        "{format_bytes(done)} / {format_bytes(total)}"
                                                    }
                                                    td {
                                                        if matches!(j.status, JobStatus::Pending | JobStatus::Running) {
                                                            if confirm_cancel() == Some(j.id) {
                                                                button {
                                                                    class: "btn btn-sm btn-danger",
                                                                    onclick: move |_| {
                                                                        confirm_cancel.set(None);
                                                                        let id = jid_cancel.clone();
                                                                        spawn(async move {
                                                                            let _ = cancel_sync_job(id).await;
                                                                            refresh += 1;
                                                                        });
                                                                    },
                                                                    "{t(lang, \"确认取消?\", \"Confirm cancel?\")}"
                                                                }
                                                            } else {
                                                                button {
                                                                    class: "btn btn-sm btn-danger",
                                                                    onclick: move |_| {
                                                                        confirm_cancel.set(Some(jid_uuid));
                                                                        let mut cc = confirm_cancel;
                                                                        let jid = jid_uuid;
                                                                        spawn(async move {
                                                                            timer_sleep(Duration::from_secs(4)).await;
                                                                            if cc() == Some(jid) {
                                                                                cc.set(None);
                                                                            }
                                                                        });
                                                                    },
                                                                    "{t(lang, \"取消\", \"Cancel\")}"
                                                                }
                                                            }
                                                        }
                                                        if matches!(j.status, JobStatus::Failed | JobStatus::Cancelled) || stale {
                                                            button {
                                                                class: "btn btn-sm",
                                                                onclick: move |_| {
                                                                    let id = jid_retry.clone();
                                                                    spawn(async move {
                                                                        let _ = retry_sync_job(id).await;
                                                                        refresh += 1;
                                                                    });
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
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::DateTime;

    fn dummy_job() -> SyncJob {
        SyncJob {
            id: uuid::Uuid::nil(),
            job_type: JobType::Prewarm,
            repository_id: None,
            target_revision: Some("main".to_string()),
            payload: Default::default(),
            status: JobStatus::Pending,
            priority: 100,
            progress_bytes: 0,
            total_bytes: 0,
            worker_id: None,
            attempts: 0,
            max_attempts: 3,
            next_run_at: DateTime::from_timestamp(0, 0).unwrap(),
            started_at: None,
            heartbeat_at: None,
            finished_at: None,
            last_error: None,
            created_at: DateTime::from_timestamp(0, 0).unwrap(),
            updated_at: DateTime::from_timestamp(0, 0).unwrap(),
        }
    }

    #[test]
    fn empty_globs_allow_every_file() {
        assert!(split_globs("").is_empty());
        assert!(split_globs("  ,  ").is_empty());
    }

    #[test]
    fn splits_and_trims_comma_separated_globs() {
        assert_eq!(
            split_globs(" *.safetensors , *.json , , *.jinja "),
            vec!["*.safetensors", "*.json", "*.jinja"]
        );
    }

    #[test]
    fn form_validation_requires_trimmed_namespace_and_repo() {
        assert!(form_fields_valid("Qwen", "GLM-5.4"));
        assert!(form_fields_valid(" Qwen ", " GLM-5.4 "));
        assert!(!form_fields_valid("", "GLM-5.4"));
        assert!(!form_fields_valid("Qwen", "   "));
        assert!(!form_fields_valid("  ", ""));
    }

    #[test]
    fn stale_only_applies_to_running_jobs() {
        let mut j = dummy_job();
        j.status = JobStatus::Succeeded;
        j.attempts = 5;
        j.max_attempts = 3;
        assert!(!is_job_stale_at(&j, 10_000));
        j.status = JobStatus::Failed;
        assert!(!is_job_stale_at(&j, 10_000));
    }

    #[test]
    fn running_job_with_exhausted_attempts_is_stale() {
        let mut j = dummy_job();
        j.status = JobStatus::Running;
        j.attempts = 3;
        j.max_attempts = 3;
        assert!(is_job_stale_at(&j, 10_000));
        j.attempts = 4;
        assert!(is_job_stale_at(&j, 10_000));
        j.attempts = 2;
        assert!(!is_job_stale_at(&j, 10_000));
    }

    #[test]
    fn running_job_with_old_heartbeat_is_stale() {
        let mut j = dummy_job();
        j.status = JobStatus::Running;
        j.attempts = 1;
        j.max_attempts = 3;
        j.heartbeat_at = Some(DateTime::from_timestamp(10_000, 0).unwrap());
        assert!(is_job_stale_at(&j, 10_000 + 121));
        assert!(!is_job_stale_at(&j, 10_000 + 120));
        assert!(!is_job_stale_at(&j, 10_000 + 60));
        j.heartbeat_at = None;
        assert!(!is_job_stale_at(&j, 10_000 + 121));
    }

    #[test]
    fn max_attempts_zero_never_flags_exhaustion() {
        let mut j = dummy_job();
        j.status = JobStatus::Running;
        j.attempts = 0;
        j.max_attempts = 0;
        assert!(!is_job_stale_at(&j, 10_000));
    }

    fn job_with(status: JobStatus, job_type: JobType, stale_attempts: i32) -> SyncJob {
        let mut j = dummy_job();
        j.status = status;
        j.job_type = job_type;
        j.attempts = stale_attempts;
        j.max_attempts = if stale_attempts > 0 {
            stale_attempts
        } else {
            3
        };
        j
    }

    #[test]
    fn filter_jobs_by_status_including_stale_bucket() {
        let jobs = vec![
            job_with(JobStatus::Running, JobType::Prewarm, 0),
            job_with(JobStatus::Running, JobType::Gc, 3),
            job_with(JobStatus::Pending, JobType::Prewarm, 0),
            job_with(JobStatus::Succeeded, JobType::BundleImport, 0),
            job_with(JobStatus::Failed, JobType::Prewarm, 0),
            job_with(JobStatus::Cancelled, JobType::ReplicatePush, 0),
        ];
        assert_eq!(filter_jobs(&jobs, "all", "all").len(), 6);
        assert_eq!(filter_jobs(&jobs, "running", "all").len(), 1);
        assert_eq!(filter_jobs(&jobs, "stale", "all").len(), 1);
        assert_eq!(filter_jobs(&jobs, "pending", "all").len(), 1);
        assert_eq!(filter_jobs(&jobs, "succeeded", "all").len(), 1);
        assert_eq!(filter_jobs(&jobs, "failed", "all").len(), 1);
        assert_eq!(filter_jobs(&jobs, "cancelled", "all").len(), 1);
    }

    #[test]
    fn filter_jobs_by_type_and_combined_filters() {
        let jobs = vec![
            job_with(JobStatus::Pending, JobType::Prewarm, 0),
            job_with(JobStatus::Failed, JobType::Prewarm, 0),
            job_with(JobStatus::Failed, JobType::Gc, 0),
        ];
        assert_eq!(filter_jobs(&jobs, "all", "prewarm").len(), 2);
        assert_eq!(filter_jobs(&jobs, "all", "gc").len(), 1);
        assert_eq!(filter_jobs(&jobs, "all", "bundle_import").len(), 0);
        assert_eq!(filter_jobs(&jobs, "failed", "prewarm").len(), 1);
        assert_eq!(filter_jobs(&jobs, "pending", "gc").len(), 0);
    }

    #[test]
    fn unknown_filter_values_pass_everything_through() {
        let jobs = vec![job_with(JobStatus::Pending, JobType::Prewarm, 0)];
        assert_eq!(filter_jobs(&jobs, "bogus", "all").len(), 1);
        assert_eq!(filter_jobs(&jobs, "all", "bogus").len(), 0);
    }

    #[test]
    fn truncate_chars_is_char_boundary_safe() {
        assert_eq!(truncate_chars("abcdef", 3), "abc");
        assert_eq!(truncate_chars("abc", 10), "abc");
        assert_eq!(truncate_chars("", 5), "");
        let s = truncate_chars("错误：模型下载失败", 2);
        assert_eq!(s, "错误");
        assert!(s.chars().count() <= 2);
    }
}
