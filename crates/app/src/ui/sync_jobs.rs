use super::i18n::{t, use_lang};
use super::timer_sleep;
use crate::rpc::{
    cancel_sync_job, fetch_audit_events, fetch_sync_jobs, retry_sync_job, trigger_prewarm,
};
use dioxus::prelude::*;
use neohub_types::{
    format_bytes, AuditEvent, CreateSyncJobRequest, JobStatus, JobType, RepoKind, SyncJob,
};
use std::collections::{HashMap, HashSet};
use std::time::Duration;

/// Max number of audit events rendered inside a job detail card.
const AUDIT_MAX_EVENTS: usize = 10;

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

/// Format a byte count in GiB with one decimal place, e.g. `132.6 GiB`.
/// Negative values clamp to `0.0 GiB` (progress counters never go below zero in the UI).
pub(crate) fn format_gib(bytes: i64) -> String {
    let gib = bytes.max(0) as f64 / (1024.0 * 1024.0 * 1024.0);
    format!("{gib:.1} GiB")
}

/// Humanize a relative duration given in seconds, e.g. `45s`, `2h 13m`, `3d 5h`.
/// Negative values are treated as zero.
pub(crate) fn humanize_duration(secs: i64) -> String {
    let s = secs.max(0);
    if s < 60 {
        format!("{s}s")
    } else if s < 3600 {
        format!("{}m {}s", s / 60, s % 60)
    } else if s < 86_400 {
        format!("{}h {}m", s / 3600, (s % 3600) / 60)
    } else {
        format!("{}d {}h", s / 86_400, (s % 86_400) / 3600)
    }
}

/// Client-side correlation of a single audit event with a sync job.
///
/// The server-side audit list only supports filtering by `action`, so repo-level
/// matching is done here. Repo-bound audit events (`repo.pull`, `repo.push`, ...)
/// carry `project_name`/`repo_name`; a job correlates when both match its payload
/// namespace and repo (case-insensitive, trimmed). Jobs without a payload repo
/// (GC, bundle import, ...) never correlate — use [`recent_repo_events`] fallback.
pub(crate) fn audit_event_matches_job(ev: &AuditEvent, job: &SyncJob) -> bool {
    if !ev.action.starts_with("repo.") {
        return false;
    }
    let ns = job
        .payload
        .namespace
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let repo = job
        .payload
        .repo
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let repo_ok = repo.is_some_and(|repo| {
        ev.repo_name
            .as_deref()
            .is_some_and(|r| r.eq_ignore_ascii_case(repo))
    });
    let ns_ok = match ns {
        Some(ns) => ev
            .project_name
            .as_deref()
            .is_some_and(|p| p.eq_ignore_ascii_case(ns)),
        None => true,
    };
    repo_ok && ns_ok
}

/// All audit events correlated with `job`, oldest first, capped at the latest
/// [`AUDIT_MAX_EVENTS`] entries.
pub(crate) fn audit_events_for_job(events: &[AuditEvent], job: &SyncJob) -> Vec<AuditEvent> {
    let matched: Vec<&AuditEvent> = events
        .iter()
        .filter(|ev| audit_event_matches_job(ev, job))
        .collect();
    let start = matched.len().saturating_sub(AUDIT_MAX_EVENTS);
    matched[start..].iter().map(|ev| (*ev).clone()).collect()
}

/// Fallback for jobs without a payload repo: the latest `max` repo-bound audit
/// events across the whole site, oldest first.
pub(crate) fn recent_repo_events(events: &[AuditEvent], max: usize) -> Vec<AuditEvent> {
    let matched: Vec<&AuditEvent> = events
        .iter()
        .filter(|ev| ev.action.starts_with("repo."))
        .collect();
    let start = matched.len().saturating_sub(max);
    matched[start..].iter().map(|ev| (*ev).clone()).collect()
}

/// Cache state for the lazy-loaded audit events of one expanded job.
#[derive(Clone)]
enum JobAuditState {
    Loading,
    Loaded(Vec<AuditEvent>),
    Failed(String),
}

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
    // Expanded job rows for the detail panel.
    let mut expanded = use_signal(HashSet::<uuid::Uuid>::new);
    // Lazy-loaded audit events per expanded job, cached to avoid repeat requests.
    let mut audit_cache = use_signal(HashMap::<uuid::Uuid, JobAuditState>::new);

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
                                            // ── Detail panel state ──
                                            let show_detail = expanded.read().contains(&j.id);
                                            let audit_state = audit_cache
                                                .read()
                                                .get(&j.id)
                                                .cloned()
                                                .unwrap_or(JobAuditState::Loading);
                                            let has_repo = j
                                                .payload
                                                .repo
                                                .as_deref()
                                                .is_some_and(|r| !r.trim().is_empty());
                                            let audit_display: Vec<AuditEvent> = match &audit_state
                                            {
                                                JobAuditState::Loaded(evts) => {
                                                    if has_repo {
                                                        audit_events_for_job(evts, j)
                                                    } else {
                                                        recent_repo_events(evts, AUDIT_MAX_EVENTS)
                                                    }
                                                }
                                                _ => Vec::new(),
                                            };
                                            let audit_title = if has_repo {
                                                t(
                                                    lang,
                                                    "相关事件（本仓库，最近 10 条）",
                                                    "Related events (this repo, latest 10)",
                                                )
                                            } else {
                                                t(lang, "最近相关事件（全站）", "Recent related events (site-wide)")
                                            };
                                            let payload_rows: Vec<(&str, String)> = {
                                                let mut v: Vec<(&str, String)> = Vec::new();
                                                if let Some(rt) = j.payload.repo_type {
                                                    v.push((
                                                        t(lang, "仓库类型", "Repo type"),
                                                        rt.as_db_str().to_string(),
                                                    ));
                                                }
                                                if !j.payload.allow_patterns.is_empty() {
                                                    v.push((
                                                        t(lang, "包含通配符", "Allow globs"),
                                                        j.payload.allow_patterns.join(", "),
                                                    ));
                                                }
                                                if !j.payload.ignore_patterns.is_empty() {
                                                    v.push((
                                                        t(lang, "排除通配符", "Ignore globs"),
                                                        j.payload.ignore_patterns.join(", "),
                                                    ));
                                                }
                                                v.push((
                                                    t(lang, "固定模型", "Pinned"),
                                                    if j.payload.pin { "✓" } else { "-" }.to_string(),
                                                ));
                                                if let Some(s) = &j.payload.source_upstream {
                                                    v.push((
                                                        t(lang, "源上游", "Source upstream"),
                                                        s.clone(),
                                                    ));
                                                }
                                                if let Some(tu) = &j.payload.target_upstream {
                                                    v.push((
                                                        t(lang, "目标上游", "Target upstream"),
                                                        tu.clone(),
                                                    ));
                                                }
                                                if let Some(bp) = &j.payload.bundle_path {
                                                    v.push((
                                                        t(lang, "包路径", "Bundle path"),
                                                        bp.clone(),
                                                    ));
                                                }
                                                v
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
                                                        button {
                                                            class: "btn btn-sm",
                                                            onclick: move |_| {
                                                                let jid = jid_uuid;
                                                                let is_open = expanded.read().contains(&jid);
                                                                let mut hs = expanded();
                                                                if is_open {
                                                                    hs.remove(&jid);
                                                                } else {
                                                                    hs.insert(jid);
                                                                }
                                                                expanded.set(hs);
                                                                if !is_open {
                                                                    let missing =
                                                                        !audit_cache.read().contains_key(&jid);
                                                                    if missing {
                                                                        audit_cache
                                                                            .with_mut(|m| {
                                                                                m.insert(jid, JobAuditState::Loading);
                                                                            });
                                                                        let mut cache = audit_cache;
                                                                        spawn(async move {
                                                                            let state = match fetch_audit_events(Some("repo.".into()), None, Some(1), Some(50)).await {
                                                                                Ok(dto) => JobAuditState::Loaded(dto.items),
                                                                                Err(e) => JobAuditState::Failed(e.to_string()),
                                                                            };
                                                                            cache.with_mut(|m| {
                                                                                m.insert(jid, state);
                                                                            });
                                                                        });
                                                                    }
                                                                }
                                                            },
                                                            if show_detail {
                                                                "{t(lang, \"收起\", \"Collapse\")}"
                                                            } else {
                                                                "{t(lang, \"详情\", \"Details\")}"
                                                            }
                                                        }
                                                    }
                                                }
                                                if show_detail {
                                                    tr { class: "detail-row",
                                                        td { colspan: 6,
                                                            div { class: "detail-cell",
                                                                div { class: "detail-section-title",
                                                                    "{t(lang, \"时间线\", \"Timeline\")}"
                                                                }
                                                                div { class: "detail-grid",
                                                                    {
                                                                        let run_base = j
                                                                            .started_at
                                                                            .as_ref()
                                                                            .map(|d| d.timestamp())
                                                                            .unwrap_or_else(|| j.created_at.timestamp());
                                                                        let next_rel = format!(
                                                                            "{} {}",
                                                                            t(lang, "距创建", "Since created"),
                                                                            humanize_duration(
                                                                                j.next_run_at.timestamp() - j.created_at.timestamp()
                                                                            )
                                                                        );
                                                                        let started_rel = j.started_at.as_ref().map(|d| {
                                                                            format!(
                                                                                "{} {}",
                                                                                t(lang, "排队", "Queued"),
                                                                                humanize_duration(d.timestamp() - j.created_at.timestamp())
                                                                            )
                                                                        });
                                                                        let hb_rel = j.heartbeat_at.as_ref().map(|d| {
                                                                            format!(
                                                                                "{} {}",
                                                                                t(lang, "运行", "Ran"),
                                                                                humanize_duration(d.timestamp() - run_base)
                                                                            )
                                                                        });
                                                                        let fin_rel = j.finished_at.as_ref().map(|d| {
                                                                            format!(
                                                                                "{} {}",
                                                                                t(lang, "运行", "Ran"),
                                                                                humanize_duration(d.timestamp() - run_base)
                                                                            )
                                                                        });
                                                                        let ts_created =
                                                                            j.created_at.format("%Y-%m-%d %H:%M:%S UTC").to_string();
                                                                        let ts_next =
                                                                            j.next_run_at.format("%Y-%m-%d %H:%M:%S UTC").to_string();
                                                                        let ts_started = j
                                                                            .started_at
                                                                            .as_ref()
                                                                            .map(|d| d.format("%Y-%m-%d %H:%M:%S UTC").to_string())
                                                                            .unwrap_or_else(|| "-".to_string());
                                                                        let ts_hb = j
                                                                            .heartbeat_at
                                                                            .as_ref()
                                                                            .map(|d| d.format("%Y-%m-%d %H:%M:%S UTC").to_string())
                                                                            .unwrap_or_else(|| "-".to_string());
                                                                        let ts_fin = j
                                                                            .finished_at
                                                                            .as_ref()
                                                                            .map(|d| d.format("%Y-%m-%d %H:%M:%S UTC").to_string())
                                                                            .unwrap_or_else(|| "-".to_string());
                                                                        let timeline: Vec<(&str, String, String)> = vec![
                                                                            (t(lang, "创建", "Created"), ts_created, "-".to_string()),
                                                                            (t(lang, "下次调度", "Next run"), ts_next, next_rel),
                                                                            (
                                                                                t(lang, "开始", "Started"),
                                                                                ts_started,
                                                                                started_rel.unwrap_or_else(|| "-".to_string()),
                                                                            ),
                                                                            (
                                                                                t(lang, "心跳", "Heartbeat"),
                                                                                ts_hb,
                                                                                hb_rel.unwrap_or_else(|| "-".to_string()),
                                                                            ),
                                                                            (
                                                                                t(lang, "结束", "Finished"),
                                                                                ts_fin,
                                                                                fin_rel.unwrap_or_else(|| "-".to_string()),
                                                                            ),
                                                                        ];
                                                                        rsx! {
                                                                            for (label, ts, rel) in timeline {
                                                                                div { class: "detail-label", "{label}" }
                                                                                div { class: "detail-value mono", "{ts}" }
                                                                                div { class: "detail-rel", "{rel}" }
                                                                            }
                                                                        }
                                                                    }
                                                                }
                                                                div { class: "detail-grid detail-grid-meta",
                                                                    {
                                                                        let meta: Vec<(&str, String)> = vec![
                                                                            (
                                                                                t(lang, "尝试 / 上限", "Attempts / max"),
                                                                                format!("{} / {}", j.attempts, j.max_attempts),
                                                                            ),
                                                                            (t(lang, "优先级", "Priority"), j.priority.to_string()),
                                                                            (
                                                                                t(lang, "工作节点", "Worker"),
                                                                                j.worker_id.clone().unwrap_or_else(|| "-".to_string()),
                                                                            ),
                                                                            (
                                                                                t(lang, "仓库", "Repo"),
                                                                                format!(
                                                                                    "{}/{}",
                                                                                    j.payload.namespace.as_deref().unwrap_or("-"),
                                                                                    j.payload.repo.as_deref().unwrap_or("-")
                                                                                ),
                                                                            ),
                                                                            (
                                                                                t(lang, "目标版本", "Revision"),
                                                                                j.target_revision.clone().unwrap_or_else(|| "-".to_string()),
                                                                            ),
                                                                        ];
                                                                        rsx! {
                                                                            for (label, val) in meta {
                                                                                div { class: "detail-label", "{label}" }
                                                                                div { class: "detail-value mono", "{val}" }
                                                                            }
                                                                        }
                                                                    }
                                                                }
                                                                if let Some(err) = &j.last_error {
                                                                    div { class: "detail-section-title",
                                                                        "{t(lang, \"最近错误\", \"Last error\")}"
                                                                    }
                                                                    div { class: "detail-full mono", "{err}" }
                                                                }
                                                                div { class: "detail-section-title",
                                                                    "{t(lang, \"进度明细\", \"Progress detail\")}"
                                                                }
                                                                div { class: "row", style: "gap:12px; align-items:center; flex-wrap:wrap;",
                                                                    div { class: "bar-wrap", style: "flex:1; min-width:160px;",
                                                                        div { class: "bar-fill", style: "width: {pct:.1}%;" }
                                                                    }
                                                                    span { class: "mono",
                                                                        "{format_gib(j.progress_bytes)} / {format_gib(j.total_bytes)} ({pct:.0}%)"
                                                                    }
                                                                }
                                                                if !payload_rows.is_empty() {
                                                                    div { class: "detail-section-title",
                                                                        "{t(lang, \"任务参数\", \"Job parameters\")}"
                                                                    }
                                                                    div { class: "detail-grid detail-grid-meta",
                                                                        for (label, val) in payload_rows {
                                                                            div { class: "detail-label", "{label}" }
                                                                            div { class: "detail-value mono", "{val}" }
                                                                        }
                                                                    }
                                                                }
                                                                div { class: "detail-section-title", "{audit_title}" }
                                                                { match &audit_state {
                                                                    JobAuditState::Loading => rsx! {
                                                                        div { class: "detail-events",
                                                                            div { class: "skeleton-line" }
                                                                            div { class: "skeleton-line" }
                                                                            div { class: "skeleton-line" }
                                                                        }
                                                                    },
                                                                    JobAuditState::Failed(e) => rsx! {
                                                                        div { class: "badge badge-err",
                                                                            "{t(lang, \"加载失败\", \"Load failed\")}: {e}"
                                                                        }
                                                                    },
                                                                    JobAuditState::Loaded(_) => rsx! {
                                                                        if audit_display.is_empty() {
                                                                            div { class: "kpi-meta",
                                                                                "{t(lang, \"最近事件中无匹配记录。\", \"No matching events in recent history.\")}"
                                                                            }
                                                                        } else {
                                                                            div { class: "detail-events",
                                                                                for ev in &audit_display {
                                                                                    div { class: "detail-event mono",
                                                                                        span { class: "detail-event-action", "{ev.action}" }
                                                                                        span {
                                                                                            "{ev.project_name.clone().unwrap_or_default()}/{ev.repo_name.clone().unwrap_or_default()}"
                                                                                        }
                                                                                        span { "{ev.status_code}" }
                                                                                        span { "{format_bytes(ev.bytes_transferred.max(0) as u64)}" }
                                                                                        span { "{ev.duration_ms} ms" }
                                                                                        span { class: "detail-event-ts",
                                                                                            {ev.created_at.format("%m-%d %H:%M:%S").to_string()}
                                                                                        }
                                                                                    }
                                                                                }
                                                                            }
                                                                        }
                                                                    },
                                                                } }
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

    #[test]
    fn format_gib_zero_negative_and_boundaries() {
        assert_eq!(format_gib(0), "0.0 GiB");
        assert_eq!(format_gib(-100), "0.0 GiB");
        assert_eq!(format_gib(1_073_741_824), "1.0 GiB"); // exactly 1 GiB
        assert_eq!(format_gib(536_870_912), "0.5 GiB"); // half a GiB
        assert_eq!(
            format_gib(132 * 1024 * 1024 * 1024 + 614_978_032),
            "132.6 GiB"
        );
        assert_eq!(format_gib(1_099_511_627_776), "1024.0 GiB"); // 1 TiB boundary
    }

    #[test]
    fn humanize_duration_units() {
        assert_eq!(humanize_duration(0), "0s");
        assert_eq!(humanize_duration(-5), "0s");
        assert_eq!(humanize_duration(45), "45s");
        assert_eq!(humanize_duration(60), "1m 0s");
        assert_eq!(humanize_duration(125), "2m 5s");
        assert_eq!(humanize_duration(3600), "1h 0m");
        assert_eq!(humanize_duration(2 * 3600 + 13 * 60), "2h 13m");
        assert_eq!(humanize_duration(86_400), "1d 0h");
        assert_eq!(humanize_duration(3 * 86_400 + 5 * 3600), "3d 5h");
    }

    fn dummy_event(action: &str, project: Option<&str>, repo: Option<&str>) -> AuditEvent {
        AuditEvent {
            id: uuid::Uuid::nil(),
            actor_user_id: None,
            actor_token_prefix: None,
            client_ip: None,
            action: action.to_string(),
            project_name: project.map(|s| s.to_string()),
            repo_name: repo.map(|s| s.to_string()),
            revision_ref: None,
            bytes_transferred: 0,
            cache_hit_mode: None,
            status_code: 200,
            duration_ms: 0,
            detail: serde_json::Value::Null,
            created_at: chrono::DateTime::from_timestamp(0, 0).unwrap(),
        }
    }

    fn job_with_payload(ns: Option<&str>, repo: Option<&str>) -> SyncJob {
        let mut j = dummy_job();
        j.payload.namespace = ns.map(|s| s.to_string());
        j.payload.repo = repo.map(|s| s.to_string());
        j
    }

    #[test]
    fn audit_event_matches_job_requires_repo_and_namespace() {
        let job = job_with_payload(Some("Qwen"), Some("Qwen2.5-0.5B"));
        // Matching event (case-insensitive).
        assert!(audit_event_matches_job(
            &dummy_event("repo.pull", Some("qwen"), Some("qwen2.5-0.5b")),
            &job
        ));
        // Repo mismatch.
        assert!(!audit_event_matches_job(
            &dummy_event("repo.pull", Some("Qwen"), Some("other-repo")),
            &job
        ));
        // Namespace mismatch.
        assert!(!audit_event_matches_job(
            &dummy_event("repo.pull", Some("zai-org"), Some("Qwen2.5-0.5B")),
            &job
        ));
        // Missing repo/project on the event.
        assert!(!audit_event_matches_job(
            &dummy_event("repo.pull", None, None),
            &job
        ));
        // Non repo-bound actions never match.
        assert!(!audit_event_matches_job(
            &dummy_event("token.issue", Some("Qwen"), Some("Qwen2.5-0.5B")),
            &job
        ));
        // Job without namespace still matches on repo alone.
        let ns_less = job_with_payload(None, Some("Qwen2.5-0.5B"));
        assert!(audit_event_matches_job(
            &dummy_event("repo.pull", Some("anything"), Some("Qwen2.5-0.5B")),
            &ns_less
        ));
    }

    #[test]
    fn audit_events_for_job_keeps_latest_matches_only() {
        let job = job_with_payload(Some("Qwen"), Some("GLM"));
        let events = vec![
            dummy_event("repo.pull", Some("Qwen"), Some("GLM")),
            dummy_event("repo.push", Some("Other"), Some("GLM")),
            dummy_event("repo.pull", Some("Qwen"), Some("Other")),
            dummy_event("repo.pull", Some("Qwen"), Some("GLM")),
        ];
        let got = audit_events_for_job(&events, &job);
        assert_eq!(got.len(), 2);
        assert!(got.iter().all(|ev| ev.action == "repo.pull"));
    }

    #[test]
    fn audit_events_for_job_empty_when_job_has_no_repo() {
        let job = job_with_payload(Some("Qwen"), None);
        let events = vec![dummy_event("repo.pull", Some("Qwen"), Some("GLM"))];
        assert!(audit_events_for_job(&events, &job).is_empty());
    }

    #[test]
    fn recent_repo_events_falls_back_to_site_wide_tail() {
        let events = vec![
            dummy_event("token.issue", None, None),
            dummy_event("repo.pull", Some("a"), Some("x")),
            dummy_event("repo.create", Some("b"), Some("y")),
            dummy_event("repo.push", Some("c"), Some("z")),
        ];
        let got = recent_repo_events(&events, 10);
        assert_eq!(got.len(), 3);
        assert_eq!(got[0].action, "repo.pull");
        assert_eq!(got[2].action, "repo.push");
        assert_eq!(recent_repo_events(&events, 2).len(), 2);
        assert_eq!(recent_repo_events(&events, 2)[0].action, "repo.create");
    }
}
