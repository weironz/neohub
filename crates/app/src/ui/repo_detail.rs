use super::i18n::{t, use_lang, Lang};
use super::use_model::{
    format_endpoint, CommandDialog, CommandKind, UseModelDrawer, DATA_ENDPOINT_FALLBACK,
};
use super::Route;
use crate::rpc::{
    delete_repo_rpc, fetch_repo_detail, toggle_repo_pin, trigger_prewarm, ModelCardMeta,
    RepoFileDto,
};
use dioxus::prelude::*;
use neohub_types::{format_bytes, CreateSyncJobRequest, JobType, ModelInspectMeta, RepoKind};

/// Number of file rows shown per page in the file list.
const FILE_PAGE_SIZE: usize = 50;

/// Operation result shown as a colored notice banner at the top of the page.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Notice {
    Ok(String),
    Err(String),
}

impl Notice {
    fn text(&self) -> &str {
        match self {
            Notice::Ok(s) | Notice::Err(s) => s,
        }
    }

    fn card_class(&self) -> &'static str {
        match self {
            Notice::Ok(_) => "card badge-ok",
            Notice::Err(_) => "card badge-err",
        }
    }
}

/// Sort order for the repository file list.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum FileSort {
    #[default]
    DefaultOrder,
    SizeDesc,
    NameAsc,
}

impl FileSort {
    fn as_str(self) -> &'static str {
        match self {
            FileSort::DefaultOrder => "default",
            FileSort::SizeDesc => "size-desc",
            FileSort::NameAsc => "name-asc",
        }
    }

    fn from_str(s: &str) -> Self {
        match s {
            "size-desc" => FileSort::SizeDesc,
            "name-asc" => FileSort::NameAsc,
            _ => FileSort::DefaultOrder,
        }
    }
}

/// Active tab on the repository detail page (MatrixHub-style: Intro / Files / Settings).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum DetailTab {
    #[default]
    Intro,
    Files,
    Settings,
}

impl DetailTab {
    fn button_class(self, active: Self) -> &'static str {
        if self == active {
            "detail-tab active"
        } else {
            "detail-tab"
        }
    }
}

/// Pre-rendered file table row (owned so rsx loops need no `let` bindings).
struct FileRow {
    file_path: String,
    display_name: String,
    size_label: String,
    ready: bool,
    is_lfs: bool,
    sha_short: String,
    href: Option<String>,
}

/// Case-insensitive substring filter over file paths. Empty query keeps all rows.
fn filter_files<'a>(
    files: impl IntoIterator<Item = &'a RepoFileDto>,
    query: &str,
) -> Vec<&'a RepoFileDto> {
    let q = query.trim().to_lowercase();
    files
        .into_iter()
        .filter(|f| q.is_empty() || f.file_path.to_lowercase().contains(&q))
        .collect()
}

/// Sort filtered rows; `DefaultOrder` preserves the upstream listing order.
fn sort_files<'a>(mut files: Vec<&'a RepoFileDto>, sort: FileSort) -> Vec<&'a RepoFileDto> {
    match sort {
        FileSort::DefaultOrder => {}
        FileSort::SizeDesc => files.sort_by_key(|f| std::cmp::Reverse(f.size_bytes)),
        FileSort::NameAsc => {
            files.sort_by(|a, b| a.file_path.to_lowercase().cmp(&b.file_path.to_lowercase()))
        }
    }
    files
}

/// Take the first `visible` rows for pagination (safe when visible > len).
fn page_slice<'a>(files: &[&'a RepoFileDto], visible: usize) -> Vec<&'a RepoFileDto> {
    files.iter().take(visible).copied().collect()
}

/// One navigation level of the file tree: the immediate child directories and
/// the files directly inside `current_dir`.
struct TreeView<'a> {
    dirs: Vec<String>,
    files: Vec<&'a RepoFileDto>,
}

/// Normalize a directory path: trim surrounding slashes / whitespace.
fn normalized_dir(dir: &str) -> String {
    dir.trim().trim_matches('/').to_string()
}

/// Group `files` for directory navigation. Only entries directly inside
/// `current_dir` are returned: files as-is, deeper paths collapsed into their
/// first path segment (deduped, sorted). `""` means the repo root.
fn build_tree_view<'a>(files: &'a [RepoFileDto], current_dir: &str) -> TreeView<'a> {
    let dir = normalized_dir(current_dir);
    let prefix = if dir.is_empty() {
        String::new()
    } else {
        format!("{dir}/")
    };
    let mut dirs: Vec<String> = Vec::new();
    let mut out_files: Vec<&RepoFileDto> = Vec::new();
    for f in files {
        let p = f.file_path.as_str();
        if !p.starts_with(&prefix) || p.len() == prefix.len() {
            continue;
        }
        let rest = &p[prefix.len()..];
        match rest.find('/') {
            None => out_files.push(f),
            Some(idx) => {
                let d = format!("{prefix}{}", &rest[..idx]);
                if !dirs.contains(&d) {
                    dirs.push(d);
                }
            }
        }
    }
    dirs.sort();
    TreeView {
        dirs,
        files: out_files,
    }
}

/// Breadcrumb trail for `current_dir`: `(label, target_dir)` pairs, excluding
/// the root entry which is always rendered first.
fn breadcrumb_parts(current_dir: &str) -> Vec<(String, String)> {
    let dir = normalized_dir(current_dir);
    let mut out = Vec::new();
    let mut acc = String::new();
    for seg in dir.split('/') {
        if seg.is_empty() {
            continue;
        }
        if !acc.is_empty() {
            acc.push('/');
        }
        acc.push_str(seg);
        out.push((seg.to_string(), acc.clone()));
    }
    out
}

/// Show `path` relative to `current_dir` (falls back to the full path).
fn relative_name<'a>(path: &'a str, current_dir: &str) -> &'a str {
    let dir = normalized_dir(current_dir);
    if dir.is_empty() {
        return path;
    }
    path.strip_prefix(&format!("{dir}/")).unwrap_or(path)
}

/// Truncate to `max_chars` characters (char-boundary safe), appending an ellipsis.
pub(crate) fn truncate_chars(s: &str, max_chars: usize) -> String {
    if s.chars().count() <= max_chars {
        s.to_string()
    } else if max_chars == 0 {
        String::new()
    } else {
        let mut out: String = s.chars().take(max_chars - 1).collect();
        out.push('…');
        out
    }
}

fn is_unreserved_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_' | b'~')
}

/// Percent-encode every byte that is not an RFC 3986 unreserved character.
/// When `keep_slash` is true, `/` is preserved (for multi-segment file paths).
pub(crate) fn percent_encode_path(s: &str, keep_slash: bool) -> String {
    let mut out = String::with_capacity(s.len());
    for &b in s.as_bytes() {
        if is_unreserved_byte(b) || (keep_slash && b == b'/') {
            out.push(b as char);
        } else if b == b'/' {
            out.push_str("%2F");
        } else {
            out.push('%');
            out.push_str(&format!("{b:02X}"));
        }
    }
    out
}

/// Encode a repository-relative file path for URL path segments (keeps `/`).
pub(crate) fn encode_file_path(path: &str) -> String {
    percent_encode_path(path.trim_start_matches('/'), true)
}

/// Build the data-plane download URL for one file on a given revision:
/// `{endpoint}/{prefix}{ns}/{repo}/resolve/{rev}/{encoded_path}`.
pub(crate) fn build_download_href(
    endpoint: &str,
    is_dataset: bool,
    ns: &str,
    repo: &str,
    rev: &str,
    file_path: &str,
) -> String {
    let prefix = if is_dataset { "datasets/" } else { "" };
    format!(
        "{}/{}{}/{}/resolve/{}/{}",
        endpoint.trim_end_matches('/'),
        prefix,
        percent_encode_path(ns, false),
        percent_encode_path(repo, false),
        percent_encode_path(rev, false),
        encode_file_path(file_path),
    )
}

/// Ordered, de-duplicated list of badge labels shown under the page title:
/// card front-matter metadata first, then model-inspection tags.
pub(crate) fn collect_tag_badges(card: &ModelCardMeta, meta: &ModelInspectMeta) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let mut push = |v: Option<&str>| {
        if let Some(s) = v {
            let s = s.trim();
            if !s.is_empty() && !out.iter().any(|x| x == s) {
                out.push(s.to_string());
            }
        }
    };
    push(card.pipeline_tag.as_deref());
    push(meta.parameter_label.as_deref());
    push(card.library_name.as_deref());
    push(card.license.as_deref());
    for tag in &card.tags {
        push(Some(tag.as_str()));
    }
    push(meta.format.as_deref());
    push(meta.dominant_dtype.as_deref());
    push(card.base_model.as_deref());
    out
}

/// Days since 1970-01-01 for a proleptic Gregorian civil date (Howard Hinnant).
fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let mp = (m + 9) % 12;
    let doy = (153 * mp + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// Parse an RFC 3339 / ISO-8601 timestamp (`YYYY-MM-DD[T ]HH:MM:SS[.fff][Z|±HH:MM]`)
/// into unix epoch seconds. Pure Rust so it works in wasm without `chrono`.
pub(crate) fn parse_rfc3339_epoch_secs(s: &str) -> Option<i64> {
    let s = s.trim();
    let (date_part, rest) = s.split_once('T').or_else(|| s.split_once(' '))?;
    let mut d_it = date_part.split('-');
    let y: i64 = d_it.next()?.parse().ok()?;
    let mo: i64 = d_it.next()?.parse().ok()?;
    let d: i64 = d_it.next()?.parse().ok()?;
    if !(1..=12).contains(&mo) || !(1..=31).contains(&d) {
        return None;
    }
    let time_and_zone = rest.trim_end_matches(['Z', 'z']);
    let (time_part, offset_secs) = match time_and_zone.rfind(['+', '-']) {
        Some(idx) => {
            let (tp, off) = time_and_zone.split_at(idx);
            let sign = if off.starts_with('-') { -1 } else { 1 };
            let off = &off[1..];
            let (oh, om) = off.split_once(':')?;
            let oh: i64 = oh.parse().ok()?;
            let om: i64 = om.parse().ok()?;
            (tp, sign * (oh * 3600 + om * 60))
        }
        None => (time_and_zone, 0),
    };
    let mut t_it = time_part.split(':');
    let h: i64 = t_it.next()?.parse().ok()?;
    let mi: i64 = t_it.next()?.parse().ok()?;
    let sec_str = t_it.next().unwrap_or("0");
    let sec_whole = sec_str.split('.').next().unwrap_or("0");
    let se: i64 = sec_whole.parse().ok()?;
    let days = days_from_civil(y, mo, d);
    Some(days * 86_400 + h * 3600 + mi * 60 + se - offset_secs)
}

fn plural_en(n: i64) -> &'static str {
    if n == 1 {
        ""
    } else {
        "s"
    }
}

/// Render a timestamp as a localized relative time (`刚刚` / `N 分钟前` / ...).
/// Falls back to the raw timestamp when parsing fails.
pub(crate) fn humanize_relative_time(updated_at: &str, now_secs: i64, lang: Lang) -> String {
    let Some(ts) = parse_rfc3339_epoch_secs(updated_at) else {
        return updated_at.to_string();
    };
    let diff = (now_secs - ts).max(0);
    if diff < 60 {
        return t(lang, "刚刚", "just now").to_string();
    }
    let minutes = diff / 60;
    if minutes < 60 {
        return match lang {
            Lang::Zh => format!("{minutes} 分钟前"),
            Lang::En => format!("{minutes} minute{} ago", plural_en(minutes)),
        };
    }
    let hours = minutes / 60;
    if hours < 24 {
        return match lang {
            Lang::Zh => format!("{hours} 小时前"),
            Lang::En => format!("{hours} hour{} ago", plural_en(hours)),
        };
    }
    let days = hours / 24;
    if days < 30 {
        return match lang {
            Lang::Zh => format!("{days} 天前"),
            Lang::En => format!("{days} day{} ago", plural_en(days)),
        };
    }
    if days < 365 {
        let months = (days / 30).max(1);
        return match lang {
            Lang::Zh => format!("{months} 个月前"),
            Lang::En => format!("{months} month{} ago", plural_en(months)),
        };
    }
    let years = (days / 365).max(1);
    match lang {
        Lang::Zh => format!("{years} 年前"),
        Lang::En => format!("{years} year{} ago", plural_en(years)),
    }
}

#[component]
pub fn RepoDetailPage(repo_type: String, ns: String, repo: String) -> Element {
    let lang = use_lang();
    let nav = use_navigator();
    let mut msg: Signal<Option<Notice>> = use_signal(|| None);
    let mut refresh = use_signal(|| 0u32);
    let mut file_query = use_signal(String::new);
    let mut file_sort = use_signal(FileSort::default);
    let mut visible_count = use_signal(|| FILE_PAGE_SIZE);
    let mut current_dir = use_signal(String::new);
    let mut use_model_open = use_signal(|| false);
    let mut upload_open = use_signal(|| false);
    let mut download_open = use_signal(|| false);
    let mut active_tab = use_signal(|| DetailTab::Intro);
    let mut selected_rev = use_signal(|| None::<String>);
    let mut endpoint = use_signal(|| DATA_ENDPOINT_FALLBACK.to_string());
    let mut delete_confirm = use_signal(String::new);
    let mut deleting = use_signal(|| false);
    let is_dataset = repo_type == "datasets";

    // Resolve the data-plane endpoint once from the browser host (kept as the
    // placeholder on SSR / blocked eval, in which case download links hide).
    use_effect(move || {
        spawn(async move {
            if let Ok(val) = document::eval(
                "return (window.location && window.location.host) ? window.location.host : '';",
            )
            .await
            {
                if let Some(host) = val.as_str() {
                    endpoint.set(format_endpoint(host));
                }
            }
        });
    });

    let rt_c = repo_type.clone();
    let ns_c = ns.clone();
    let repo_c = repo.clone();
    let detail_res = use_resource(move || {
        let _ = refresh();
        let rev = selected_rev();
        let rt = rt_c.clone();
        let n = ns_c.clone();
        let r = repo_c.clone();
        async move { fetch_repo_detail(rt, n, r, rev).await }
    });

    let repo_path = format!("{ns}/{repo}");
    let upload_zh = if is_dataset {
        "上传数据集文件"
    } else {
        "上传模型文件"
    };
    let upload_en = if is_dataset {
        "Upload dataset files"
    } else {
        "Upload model files"
    };
    let download_zh = if is_dataset {
        "下载数据集文件"
    } else {
        "下载模型文件"
    };
    let download_en = if is_dataset {
        "Download dataset files"
    } else {
        "Download model files"
    };
    let use_zh = if is_dataset {
        "使用此数据集"
    } else {
        "使用此模型"
    };
    let use_en = if is_dataset {
        "Use this dataset"
    } else {
        "Use this model"
    };
    let intro_zh = if is_dataset {
        "数据集介绍"
    } else {
        "模型介绍"
    };
    let intro_en = if is_dataset {
        "Dataset Intro"
    } else {
        "Model Intro"
    };
    let files_zh = if is_dataset {
        "数据集文件"
    } else {
        "模型文件"
    };
    let settings_zh = if is_dataset {
        "数据集设置"
    } else {
        "模型设置"
    };

    rsx! {
        UseModelDrawer {
            repo_path: repo_path.clone(),
            open_signal: use_model_open,
        }
        CommandDialog {
            kind: CommandKind::Upload,
            repo_path: repo_path.clone(),
            is_dataset,
            open_signal: upload_open,
        }
        CommandDialog {
            kind: CommandKind::Download,
            repo_path: repo_path.clone(),
            is_dataset,
            open_signal: download_open,
        }
        h1 { class: "page-title", "{ns}/{repo}" }
        match msg() {
            Some(n) => rsx! { div { class: "{n.card_class()}", role: "status", "{n.text()}" } },
            None => rsx! {},
        }

        match &*detail_res.read_unchecked() {
            None => rsx! {
                div { class: "card",
                    div { class: "skeleton-line", style: "width: 50%;" }
                    div { class: "skeleton-line", style: "width: 80%;" }
                    div { class: "skeleton-line", style: "width: 35%;" }
                }
            },
            Some(Err(e)) => rsx! { div { class: "card badge-err", "{t(lang, \"错误\", \"Error\")}: {e}" } },
            Some(Ok(detail)) => {
                let r = &detail.repo;
                let meta = &r.model_meta;
                let is_pinned = r.is_pinned;
                let repo_id_action = r.id.to_string();
                let repo_id_setting = r.id.to_string();
                let updated_label = r.updated_at.format("%Y-%m-%d %H:%M UTC").to_string();
                let ns_btn = ns.clone();
                let repo_btn = repo.clone();
                let rt_btn = repo_type.clone();
                let ns_del = ns.clone();
                let repo_del = repo.clone();
                let rt_del = repo_type.clone();
                let full_path = format!("{ns}/{repo}");
                let nav_target = if is_dataset { Route::Datasets {} } else { Route::Models {} };
                let in_dir_mode = file_query().trim().is_empty();
                let cur_dir = current_dir();
                let (dirs_here, filtered) = if in_dir_mode {
                    let v = build_tree_view(&detail.files, &cur_dir);
                    (v.dirs, sort_files(v.files, file_sort()))
                } else {
                    let q = file_query();
                    (
                        Vec::new(),
                        sort_files(filter_files(detail.files.iter(), &q), file_sort()),
                    )
                };
                let shown = page_slice(&filtered, visible_count());
                let total_rows = dirs_here.len() + filtered.len();
                let shown_rows = dirs_here.len() + shown.len();
                let crumbs = breadcrumb_parts(&cur_dir);
                let badges = collect_tag_badges(&detail.card_meta, meta);
                let now_secs = web_time::SystemTime::now()
                    .duration_since(web_time::UNIX_EPOCH)
                    .map(|d| d.as_secs() as i64)
                    .unwrap_or(0);
                let current_ref = selected_rev()
                    .unwrap_or_else(|| r.default_branch.clone());
                let ep = endpoint();
                let ep_ok = ep != DATA_ENDPOINT_FALLBACK;

                let commit_info: Option<(String, String, String, String)> =
                    detail.commit.as_ref().map(|c| {
                        let first_line = c.message.lines().next().unwrap_or("").trim();
                        let msg_line = if first_line.is_empty() {
                            t(lang, "无提交说明", "No commit message").to_string()
                        } else {
                            truncate_chars(first_line, 60)
                        };
                        let short_oid: String = c.oid.chars().take(12).collect();
                        (
                            c.author.clone(),
                            msg_line,
                            short_oid,
                            humanize_relative_time(&c.updated_at, now_secs, lang),
                        )
                    });
                let commit_msg_cell = commit_info
                    .as_ref()
                    .map(|x| x.1.clone())
                    .unwrap_or_else(|| "—".to_string());
                let commit_rel_cell = commit_info
                    .as_ref()
                    .map(|x| x.3.clone())
                    .unwrap_or_else(|| "—".to_string());
                let rev_count = detail.revisions.len();
                let rev_count_label = match lang {
                    Lang::Zh => format!("{rev_count} 条提交"),
                    Lang::En => format!("{rev_count} commit{}", plural_en(rev_count as i64)),
                };

                let file_rows: Vec<FileRow> = shown
                    .iter()
                    .map(|f| {
                        let display_name = if in_dir_mode {
                            relative_name(&f.file_path, &cur_dir).to_string()
                        } else {
                            f.file_path.clone()
                        };
                        let href = if ep_ok {
                            Some(build_download_href(
                                &ep,
                                is_dataset,
                                &ns,
                                &repo,
                                &current_ref,
                                &f.file_path,
                            ))
                        } else {
                            None
                        };
                        FileRow {
                            file_path: f.file_path.clone(),
                            display_name,
                            size_label: format_bytes(f.size_bytes.max(0) as u64),
                            ready: f.ready,
                            is_lfs: f.is_lfs,
                            sha_short: f.sha256.chars().take(12).collect(),
                            href,
                        }
                    })
                    .collect();

                let model_word_zh = if is_dataset { "数据集" } else { "模型" };
                let model_word_en = if is_dataset { "dataset" } else { "model" };
                let hot_title_zh = if is_dataset { "热门数据集" } else { "热门模型" };
                let hot_title_en = if is_dataset { "Featured dataset" } else { "Featured model" };
                let hot_label_zh = if is_dataset { "设为热门数据集" } else { "设为热门模型" };
                let hot_label_en = if is_dataset { "Set as featured dataset" } else { "Set as featured model" };
                let hot_hint = match lang {
                    Lang::Zh => format!(
                        "热门（固定）{model_word_zh}不会被 GC 驱逐，可随时取消；取消后恢复自动清理。"
                    ),
                    Lang::En => format!(
                        "Featured (pinned) {model_word_en}s are exempt from GC eviction. Uncheck to allow automatic cleanup again."
                    ),
                };
                let delete_title_zh = if is_dataset { "删除数据集" } else { "删除模型" };
                let delete_title_en = if is_dataset { "Delete dataset" } else { "Delete model" };
                let delete_warning = match lang {
                    Lang::Zh => format!(
                        "此操作无法撤销。这将永久删除 {full_path} {model_word_zh}仓库及其所有文件，包括权重。"
                    ),
                    Lang::En => format!(
                        "This action cannot be undone. This will permanently delete the {model_word_en} repository {full_path} and all of its files, including weights."
                    ),
                };
                let delete_placeholder = match lang {
                    Lang::Zh => format!("请输入 {full_path}"),
                    Lang::En => format!("Type {full_path} to confirm"),
                };
                let download_label = t(lang, "下载", "Download");

                rsx! {
                    if !badges.is_empty() {
                        div { class: "tag-row",
                            for b in badges.iter().cloned() {
                                span { class: "badge", key: "{b}", "{b}" }
                            }
                        }
                    }

                    div { class: "row", style: "margin-bottom: 12px;",
                        button {
                            r#type: "button",
                            class: "btn",
                            onclick: move |_| upload_open.set(true),
                            "{t(lang, upload_zh, upload_en)}"
                        }
                        button {
                            r#type: "button",
                            class: "btn",
                            onclick: move |_| download_open.set(true),
                            "{t(lang, download_zh, download_en)}"
                        }
                        button {
                            r#type: "button",
                            class: "btn btn-primary",
                            onclick: move |_| use_model_open.set(true),
                            "{t(lang, use_zh, use_en)}"
                        }
                        span { class: "badge", "{r.sync_mode.as_str()}" }
                        if is_pinned {
                            span { class: "badge badge-ok", "{t(lang, \"已固定（免 GC 驱逐）\", \"Pinned (GC Exempt)\")}" }
                        }
                        if let Some(c) = &detail.commit_oid {
                            span { class: "badge mono", "OID: {&c[..12.min(c.len())]}" }
                        }
                        button {
                            r#type: "button",
                            class: "btn",
                            onclick: move |_| {
                                let id = repo_id_action.clone();
                                async move {
                                    if toggle_repo_pin(id, !is_pinned).await.is_ok() {
                                        msg.set(Some(if !is_pinned {
                                            Notice::Ok(t(lang, "已固定仓库", "Pinned repository").to_string())
                                        } else {
                                            Notice::Ok(t(lang, "已取消固定", "Unpinned repository").to_string())
                                        }));
                                        refresh += 1;
                                    } else {
                                        msg.set(Some(Notice::Err(
                                            t(lang, "固定状态切换失败", "Failed to toggle pin").to_string(),
                                        )));
                                    }
                                }
                            },
                            if is_pinned {
                                "{t(lang, \"取消固定\", \"Unpin\")}"
                            } else {
                                "{t(lang, \"固定模型\", \"Pin Model\")}"
                            }
                        }
                        button {
                            r#type: "button",
                            class: "btn",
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
                                        allow_patterns: vec![],
                                        ignore_patterns: vec![],
                                        pin: true,
                                        priority: 50,
                                        source_upstream: None,
                                        target_upstream: None,
                                        bundle_path: None,
                                    };
                                    match trigger_prewarm(req).await {
                                        Ok(j) => msg.set(Some(Notice::Ok(format!(
                                            "{}: {}",
                                            t(lang, "预热任务已入队", "Prewarm job queued"),
                                            j.id
                                        )))),
                                        Err(e) => msg.set(Some(Notice::Err(format!(
                                            "{}: {e}",
                                            t(lang, "失败", "Failed")
                                        )))),
                                    }
                                }
                            },
                            "{t(lang, \"预热并固定\", \"Prewarm & Pin\")}"
                        }
                    }

                    div { class: "detail-meta",
                        span {
                            "{t(lang, \"所属项目\", \"Project\")}: "
                            b { "{r.project_name}" }
                        }
                        span {
                            "{t(lang, \"仓库大小\", \"Repo size\")}: "
                            b { "{format_bytes(r.total_size_bytes.max(0) as u64)}" }
                        }
                        span {
                            "{t(lang, \"更新时间\", \"Updated\")}: "
                            b { "{updated_label}" }
                        }
                    }
                    div { class: "detail-tabs", role: "tablist",
                        "aria-label": t(lang, "详情分区", "Repository detail sections"),
                        button {
                            class: active_tab().button_class(DetailTab::Intro),
                            r#type: "button",
                            role: "tab",
                            "aria-selected": if active_tab() == DetailTab::Intro { "true" } else { "false" },
                            onclick: move |_| active_tab.set(DetailTab::Intro),
                            "{t(lang, intro_zh, intro_en)}"
                        }
                        button {
                            class: active_tab().button_class(DetailTab::Files),
                            r#type: "button",
                            role: "tab",
                            "aria-selected": if active_tab() == DetailTab::Files { "true" } else { "false" },
                            onclick: move |_| active_tab.set(DetailTab::Files),
                            "{t(lang, files_zh, \"Files\")} ({detail.files.len()})"
                        }
                        button {
                            class: active_tab().button_class(DetailTab::Settings),
                            r#type: "button",
                            role: "tab",
                            "aria-selected": if active_tab() == DetailTab::Settings { "true" } else { "false" },
                            onclick: move |_| active_tab.set(DetailTab::Settings),
                            "{t(lang, settings_zh, \"Settings\")}"
                        }
                    }

                    match active_tab() {
                        DetailTab::Intro => rsx! {
                            if let Some(desc) = r.description.as_deref().filter(|s| !s.trim().is_empty()) {
                                div { class: "card", p { style: "margin: 0;", "{desc}" } }
                            }
                            if meta.format.is_some() || meta.recommended_vram_gb.is_some() {
                                div { class: "card",
                                    h3 { style: "margin-top:0;", "{t(lang, \"硬件与张量画像\", \"Hardware & Tensor Profile\")}" }
                                    div { class: "grid-4",
                                        div {
                                            div { class: "kpi-label", "{t(lang, \"格式 / 架构\", \"Format / Arch\")}" }
                                            div { "{meta.format.as_deref().unwrap_or(\"-\")} / {meta.architecture.as_deref().unwrap_or(\"-\")}" }
                                        }
                                        div {
                                            div { class: "kpi-label", "{t(lang, \"参数量 / 精度\", \"Parameters / Dtype\")}" }
                                            div { "{meta.parameter_label.as_deref().unwrap_or(\"-\")} · {meta.dominant_dtype.as_deref().unwrap_or(\"-\")}" }
                                        }
                                        div {
                                            div { class: "kpi-label", "{t(lang, \"推荐显存\", \"Recommended VRAM\")}" }
                                            div { "{meta.recommended_vram_gb.unwrap_or(0)} GiB" }
                                        }
                                        div {
                                            div { class: "kpi-label", "{t(lang, \"推荐 GPU 规格\", \"Suggested GPU Spec\")}" }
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
                            if let Some(html) = &detail.readme_html {
                                div { class: "card md-body",
                                    h3 { style: "margin-top:0;", "{t(lang, \"模型介绍 (README.md)\", \"Model Card (README.md)\")}" }
                                    div { dangerous_inner_html: "{html}" }
                                }
                            } else {
                                div { class: "card",
                                    h3 { style: "margin-top:0;", "{t(lang, intro_zh, intro_en)}" }
                                    div { class: "detail-empty", "{t(lang, \"该仓库暂无 README.md 模型介绍。\", \"No README.md model card in this repository yet.\")}" }
                                }
                            }
                        },
                        DetailTab::Files => rsx! {
                            div { class: "card",
                                h3 { style: "margin-top:0;", "{t(lang, files_zh, \"Files\")} ({detail.files.len()})" }
                                div { class: "row crumb-bar", style: "margin-bottom: 12px;",
                                    if !detail.revisions.is_empty() {
                                        select {
                                            class: "input",
                                            "aria-label": t(lang, "选择版本", "Select revision"),
                                            value: "{current_ref}",
                                            onchange: move |e| {
                                                selected_rev.set(Some(e.value()));
                                                current_dir.set(String::new());
                                                visible_count.set(FILE_PAGE_SIZE);
                                            },
                                            for rv in detail.revisions.iter().cloned() {
                                                option {
                                                    key: "{rv.ref_name}",
                                                    value: "{rv.ref_name}",
                                                    "{rv.ref_name}"
                                                }
                                            }
                                        }
                                    }
                                    nav {
                                        class: "crumbs",
                                        "aria-label": t(lang, "目录导航", "Directory navigation"),
                                        button {
                                            class: "crumb-btn",
                                            r#type: "button",
                                            "aria-current": if in_dir_mode && cur_dir.is_empty() { "page" } else { "false" },
                                            onclick: move |_| {
                                                current_dir.set(String::new());
                                                visible_count.set(FILE_PAGE_SIZE);
                                            },
                                            "🏠 {t(lang, \"根目录\", \"Root\")}"
                                        }
                                        for (label, target) in crumbs.iter().cloned() {
                                            span { class: "crumb-sep", "/" }
                                            button {
                                                class: "crumb-btn",
                                                r#type: "button",
                                                onclick: move |_| {
                                                    current_dir.set(target.clone());
                                                    visible_count.set(FILE_PAGE_SIZE);
                                                },
                                                "{label}"
                                            }
                                        }
                                    }
                                    if let Some(c) = &detail.commit_oid {
                                        span { class: "kpi-meta", style: "margin-top: 0;",
                                            "rev: {&c[..12.min(c.len())]}"
                                        }
                                    }
                                    span { class: "crumb-spacer" }
                                    input {
                                        class: "input",
                                        placeholder: t(lang, "搜索全部文件...", "Search all files..."),
                                        "aria-label": t(lang, "搜索全部文件", "Search all files"),
                                        value: "{file_query}",
                                        oninput: move |e| {
                                            file_query.set(e.value());
                                            visible_count.set(FILE_PAGE_SIZE);
                                        },
                                    }
                                    select {
                                        class: "input",
                                        "aria-label": t(lang, "排序方式", "Sort order"),
                                        value: "{file_sort().as_str()}",
                                        onchange: move |e| file_sort.set(FileSort::from_str(&e.value())),
                                        option { value: "default", "{t(lang, \"默认顺序\", \"Default order\")}" }
                                        option { value: "size-desc", "{t(lang, \"大小降序\", \"Size (largest first)\")}" }
                                        option { value: "name-asc", "{t(lang, \"文件名升序\", \"Name (A→Z)\")}" }
                                    }
                                }
                                div { class: "row", style: "margin: 2px 0 10px; gap: 8px;",
                                    if let Some((author, msg_line, oid_short, rel)) = &commit_info {
                                        span { class: "badge badge-accent", "{author}" }
                                        span { class: "mono", "{msg_line}" }
                                        span { class: "badge mono", "{oid_short}" }
                                        span { class: "kpi-meta", style: "margin-top: 0;", "{rel}" }
                                    }
                                    span { class: "badge", "{rev_count_label}" }
                                }
                                div { class: "table-wrap",
                                    table {
                                        thead {
                                            tr {
                                                th { "{t(lang, \"路径\", \"Path\")}" }
                                                th { "{t(lang, \"大小\", \"Size\")}" }
                                                th { "{t(lang, \"状态\", \"Status\")}" }
                                                th { "{t(lang, \"修改说明\", \"Commit\")}" }
                                                th { "{t(lang, \"更新时间\", \"Updated\")}" }
                                                th { "SHA-256" }
                                                th { "{download_label}" }
                                            }
                                        }
                                        tbody {
                                            if in_dir_mode {
                                                for d in dirs_here.iter().cloned() {
                                                    tr { key: "dir:{d}",
                                                        td { colspan: "7",
                                                            button {
                                                                class: "crumb-btn dir-btn",
                                                                r#type: "button",
                                                                onclick: move |_| {
                                                                    current_dir.set(d.clone());
                                                                    visible_count.set(FILE_PAGE_SIZE);
                                                                },
                                                                "📁 {relative_name(&d, &cur_dir)}/"
                                                            }
                                                        }
                                                    }
                                                }
                                            }
                                            for row in file_rows.into_iter() {
                                                tr { key: "{row.file_path}",
                                                    td { class: "mono", "{row.display_name}" }
                                                    td { "{row.size_label}" }
                                                    td {
                                                        if row.ready {
                                                            span { class: "badge badge-ok", "{t(lang, \"已缓存\", \"Cached\")}" }
                                                        } else {
                                                            span { class: "badge badge-warn", "{t(lang, \"未缓存\", \"Not Cached\")}" }
                                                        }
                                                        if row.is_lfs {
                                                            span { class: "badge", "LFS" }
                                                        }
                                                    }
                                                    td { class: "kpi-meta", style: "margin-top: 0;", "{commit_msg_cell}" }
                                                    td { class: "kpi-meta", style: "margin-top: 0;", "{commit_rel_cell}" }
                                                    td { class: "mono", "{row.sha_short}" }
                                                    td {
                                                        if let Some(href) = row.href.clone() {
                                                            a {
                                                                class: "link-btn",
                                                                href: "{href}",
                                                                target: "_blank",
                                                                rel: "noopener",
                                                                "{download_label}"
                                                            }
                                                        } else {
                                                            span { class: "kpi-meta", style: "margin-top: 0;", "—" }
                                                        }
                                                    }
                                                }
                                            }
                                        }
                                    }
                                }
                                if visible_count() < filtered.len() {
                                    div { class: "row", style: "margin-top: 12px;",
                                        button {
                                            r#type: "button",
                                            class: "btn",
                                            onclick: move |_| {
                                                let c = visible_count();
                                                visible_count.set(c + FILE_PAGE_SIZE);
                                            },
                                            "{t(lang, \"显示更多\", \"Show more\")}"
                                        }
                                        span { class: "kpi-meta",
                                            "{t(lang, \"已显示\", \"Showing\")} {shown_rows} / {total_rows}"
                                        }
                                    }
                                }
                            }
                        },
                        DetailTab::Settings => rsx! {
                            div { class: "card",
                                h3 { style: "margin-top: 0;", "{t(lang, hot_title_zh, hot_title_en)}" }
                                label { class: "check-row",
                                    input {
                                        r#type: "checkbox",
                                        checked: is_pinned,
                                        onchange: move |e| {
                                            let new_val = e.checked();
                                            let id = repo_id_setting.clone();
                                            async move {
                                                if new_val == is_pinned {
                                                    return;
                                                }
                                                match toggle_repo_pin(id, new_val).await {
                                                    Ok(()) => {
                                                        msg.set(Some(Notice::Ok(if new_val {
                                                            t(lang, "已设为热门", "Added to featured").to_string()
                                                        } else {
                                                            t(lang, "已取消热门", "Removed from featured").to_string()
                                                        })));
                                                        refresh += 1;
                                                    }
                                                    Err(_) => msg.set(Some(Notice::Err(
                                                        t(lang, "热门状态切换失败", "Failed to toggle featured").to_string(),
                                                    ))),
                                                }
                                            }
                                        },
                                    }
                                    span { "{t(lang, hot_label_zh, hot_label_en)}" }
                                }
                                p { class: "role-hint", style: "margin: 4px 0 0;", "{hot_hint}" }
                            }
                            div { class: "card",
                                h3 { style: "margin-top: 0;", "{t(lang, delete_title_zh, delete_title_en)}" }
                                div { class: "warn-box", "{delete_warning}" }
                                label { class: "field-label", r#for: "delete-repo-confirm",
                                    "{t(lang, \"确认删除（请输入完整仓库名）\", \"Confirm deletion (type the full repository name)\")}"
                                }
                                input {
                                    id: "delete-repo-confirm",
                                    class: "input",
                                    style: "width: 100%;",
                                    placeholder: "{delete_placeholder}",
                                    value: "{delete_confirm}",
                                    oninput: move |e| delete_confirm.set(e.value()),
                                }
                                div { class: "modal-actions",
                                    button {
                                        r#type: "button",
                                        class: "btn btn-danger",
                                        disabled: deleting() || delete_confirm().trim() != full_path.as_str(),
                                        onclick: move |_| {
                                            let rt = rt_del.clone();
                                            let n = ns_del.clone();
                                            let rp = repo_del.clone();
                                            let target = nav_target.clone();
                                            deleting.set(true);
                                            async move {
                                                match delete_repo_rpc(rt, n, rp).await {
                                                    Ok(()) => {
                                                        deleting.set(false);
                                                        msg.set(Some(Notice::Ok(
                                                            t(lang, "仓库已删除", "Repository deleted").to_string(),
                                                        )));
                                                        nav.push(target);
                                                    }
                                                    Err(e) => {
                                                        deleting.set(false);
                                                        msg.set(Some(Notice::Err(format!(
                                                            "{}: {e}",
                                                            t(lang, "删除失败", "Delete failed")
                                                        ))));
                                                    }
                                                }
                                            }
                                        },
                                        if deleting() {
                                            "{t(lang, \"删除中...\", \"Deleting...\")}"
                                        } else {
                                            "{t(lang, delete_title_zh, delete_title_en)}"
                                        }
                                    }
                                }
                            }
                        },
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn file(path: &str, size: i64) -> RepoFileDto {
        RepoFileDto {
            file_path: path.into(),
            size_bytes: size,
            sha256: "deadbeef".into(),
            is_lfs: false,
            ready: true,
        }
    }

    fn fixture() -> Vec<RepoFileDto> {
        vec![
            file("config.json", 1200),
            file("MODEL.SAFETENSORS", 9_000_000),
            file("sub/dir/tokenizer.json", 500),
            file("readme.md", 300),
        ]
    }

    #[test]
    fn detail_tab_defaults_to_intro_and_marks_active() {
        assert_eq!(DetailTab::default(), DetailTab::Intro);
        assert_eq!(
            DetailTab::Intro.button_class(DetailTab::Intro),
            "detail-tab active"
        );
        assert_eq!(
            DetailTab::Files.button_class(DetailTab::Intro),
            "detail-tab"
        );
        assert_eq!(
            DetailTab::Files.button_class(DetailTab::Files),
            "detail-tab active"
        );
        assert_eq!(
            DetailTab::Settings.button_class(DetailTab::Settings),
            "detail-tab active"
        );
        assert_eq!(
            DetailTab::Settings.button_class(DetailTab::Files),
            "detail-tab"
        );
    }

    #[test]
    fn filter_files_is_case_insensitive_substring() {
        let files = fixture();
        let hit = filter_files(files.iter(), "safetensor");
        assert_eq!(hit.len(), 1);
        assert_eq!(hit[0].file_path, "MODEL.SAFETENSORS");

        let hit = filter_files(files.iter(), "  .JSON ");
        assert_eq!(hit.len(), 2);

        assert_eq!(filter_files(files.iter(), "").len(), files.len());
        assert!(filter_files(files.iter(), "no-such-path").is_empty());
    }

    #[test]
    fn sort_files_orders_by_size_desc_and_name_asc() {
        let files = fixture();
        let by_size = sort_files(filter_files(files.iter(), ""), FileSort::SizeDesc);
        assert_eq!(by_size[0].file_path, "MODEL.SAFETENSORS");
        assert_eq!(by_size.last().unwrap().file_path, "readme.md");

        let by_name = sort_files(filter_files(files.iter(), ""), FileSort::NameAsc);
        let names: Vec<&str> = by_name.iter().map(|f| f.file_path.as_str()).collect();
        assert_eq!(
            names,
            vec![
                "config.json",
                "MODEL.SAFETENSORS",
                "readme.md",
                "sub/dir/tokenizer.json"
            ]
        );
    }

    #[test]
    fn sort_files_default_preserves_order() {
        let files = fixture();
        let ordered = sort_files(filter_files(files.iter(), ""), FileSort::DefaultOrder);
        let names: Vec<&str> = ordered.iter().map(|f| f.file_path.as_str()).collect();
        assert_eq!(
            names,
            vec![
                "config.json",
                "MODEL.SAFETENSORS",
                "sub/dir/tokenizer.json",
                "readme.md"
            ]
        );
    }

    #[test]
    fn file_sort_roundtrips_select_values() {
        for s in [
            FileSort::DefaultOrder,
            FileSort::SizeDesc,
            FileSort::NameAsc,
        ] {
            assert_eq!(FileSort::from_str(s.as_str()), s);
        }
        assert_eq!(FileSort::from_str("unknown"), FileSort::DefaultOrder);
    }

    #[test]
    fn page_slice_clamps_to_available_rows() {
        let files = fixture();
        let filtered = filter_files(files.iter(), "");
        assert_eq!(page_slice(&filtered, 50).len(), 4);
        assert_eq!(page_slice(&filtered, 2).len(), 2);
        assert_eq!(page_slice(&filtered, 0).len(), 0);
        assert_eq!(page_slice(&filtered, 100).len(), 4);
    }

    #[test]
    fn notice_rendering_class_by_variant() {
        let ok = Notice::Ok("ok".into());
        let err = Notice::Err("err".into());
        assert_eq!(ok.card_class(), "card badge-ok");
        assert_eq!(err.card_class(), "card badge-err");
        assert_eq!(ok.text(), "ok");
        assert_eq!(err.text(), "err");
    }

    fn tree_fixture() -> Vec<RepoFileDto> {
        vec![
            file("config.json", 100),
            file("a/c.bin", 200),
            file("a/b/x.bin", 300),
            file("a/b/y.bin", 400),
            file("z/deep/nested/f.bin", 500),
        ]
    }

    fn paths<'a>(v: &'a TreeView<'a>) -> Vec<&'a str> {
        v.files.iter().map(|f| f.file_path.as_str()).collect()
    }

    #[test]
    fn build_tree_view_root_lists_dirs_and_files() {
        let files = tree_fixture();
        let v = build_tree_view(&files, "");
        assert_eq!(v.dirs, vec!["a".to_string(), "z".to_string()]);
        assert_eq!(paths(&v), vec!["config.json"]);
    }

    #[test]
    fn build_tree_view_subdir_shows_only_direct_children() {
        let files = tree_fixture();
        let v = build_tree_view(&files, "a");
        assert_eq!(v.dirs, vec!["a/b".to_string()]);
        assert_eq!(paths(&v), vec!["a/c.bin"]);
    }

    #[test]
    fn build_tree_view_collapses_nested_paths_and_dedupes() {
        let files = tree_fixture();
        let v = build_tree_view(&files, "z");
        assert_eq!(v.dirs, vec!["z/deep".to_string()]);
        assert!(v.files.is_empty());
    }

    #[test]
    fn build_tree_view_unknown_dir_yields_empty_view() {
        let files = tree_fixture();
        let v = build_tree_view(&files, "no/such/dir");
        assert!(v.dirs.is_empty());
        assert!(v.files.is_empty());
    }

    #[test]
    fn build_tree_view_tolerates_slash_edges() {
        let files = tree_fixture();
        let v = build_tree_view(&files, "/a/");
        assert_eq!(v.dirs, vec!["a/b".to_string()]);
        assert_eq!(paths(&v), vec!["a/c.bin"]);
    }

    #[test]
    fn breadcrumb_parts_builds_label_target_pairs() {
        assert!(breadcrumb_parts("").is_empty());
        let parts = breadcrumb_parts("a/b/c");
        assert_eq!(
            parts,
            vec![
                ("a".to_string(), "a".to_string()),
                ("b".to_string(), "a/b".to_string()),
                ("c".to_string(), "a/b/c".to_string()),
            ]
        );
    }

    #[test]
    fn relative_name_strips_current_dir_prefix() {
        assert_eq!(relative_name("a/b/x.bin", "a/b"), "x.bin");
        assert_eq!(relative_name("a/b/x.bin", ""), "a/b/x.bin");
        assert_eq!(relative_name("other/f.bin", "a/b"), "other/f.bin");
    }

    #[test]
    fn encode_file_path_keeps_slashes_and_encodes_specials() {
        assert_eq!(encode_file_path("config.json"), "config.json");
        assert_eq!(
            encode_file_path("sub/dir/model.safetensors"),
            "sub/dir/model.safetensors"
        );
        assert_eq!(
            encode_file_path("sub dir/权重 文件.bin"),
            "sub%20dir/%E6%9D%83%E9%87%8D%20%E6%96%87%E4%BB%B6.bin"
        );
        assert_eq!(encode_file_path("/leading.json"), "leading.json");
        assert_eq!(percent_encode_path("v1.0/rc", false), "v1.0%2Frc");
    }

    #[test]
    fn build_download_href_model_and_dataset() {
        let model = build_download_href(
            "http://hub.local:18080",
            false,
            "my-org",
            "model-a",
            "main",
            "sub dir/权重.bin",
        );
        assert_eq!(
            model,
            "http://hub.local:18080/my-org/model-a/resolve/main/sub%20dir/%E6%9D%83%E9%87%8D.bin"
        );
        let dataset = build_download_href(
            "http://hub.local:18080/",
            true,
            "my-org",
            "data-a",
            "v1.0",
            "train.parquet",
        );
        assert_eq!(
            dataset,
            "http://hub.local:18080/datasets/my-org/data-a/resolve/v1.0/train.parquet"
        );
    }

    #[test]
    fn parse_epoch_handles_utc_offsets_and_fractions() {
        assert_eq!(parse_rfc3339_epoch_secs("1970-01-01T00:00:00Z"), Some(0));
        assert_eq!(
            parse_rfc3339_epoch_secs("2024-01-01T00:00:00.000Z"),
            Some(1_704_067_200)
        );
        assert_eq!(
            parse_rfc3339_epoch_secs("2024-01-01T08:00:00+08:00"),
            Some(1_704_067_200)
        );
        assert_eq!(
            parse_rfc3339_epoch_secs("2024-01-01 00:00:00"),
            Some(1_704_067_200)
        );
        assert!(parse_rfc3339_epoch_secs("not-a-date").is_none());
    }

    #[test]
    fn humanize_relative_time_zh_and_en() {
        let base = 1_704_067_200i64; // 2024-01-01T00:00:00Z
        let ts = "2024-01-01T00:00:00.000Z";
        assert_eq!(humanize_relative_time(ts, base + 10, Lang::Zh), "刚刚");
        assert_eq!(humanize_relative_time(ts, base + 10, Lang::En), "just now");
        assert_eq!(
            humanize_relative_time(ts, base + 5 * 60, Lang::Zh),
            "5 分钟前"
        );
        assert_eq!(
            humanize_relative_time(ts, base + 60, Lang::En),
            "1 minute ago"
        );
        assert_eq!(
            humanize_relative_time(ts, base + 3 * 3600, Lang::Zh),
            "3 小时前"
        );
        assert_eq!(
            humanize_relative_time(ts, base + 2 * 86400, Lang::En),
            "2 days ago"
        );
        assert_eq!(
            humanize_relative_time(ts, base + 65 * 86400, Lang::Zh),
            "2 个月前"
        );
        assert_eq!(
            humanize_relative_time(ts, base + 30 * 86400, Lang::En),
            "1 month ago"
        );
        assert_eq!(
            humanize_relative_time(ts, base + 800 * 86400, Lang::Zh),
            "2 年前"
        );
        assert_eq!(humanize_relative_time("garbage", base, Lang::Zh), "garbage");
    }

    #[test]
    fn collect_tag_badges_orders_dedupes_and_skips_empty() {
        let card = ModelCardMeta {
            license: Some("mit".into()),
            pipeline_tag: Some("image-text-to-text".into()),
            library_name: Some("transformers".into()),
            tags: vec!["deepseek_v41".into(), "fp8".into(), "".into(), "mit".into()],
            base_model: Some("base/model".into()),
        };
        let meta = ModelInspectMeta {
            format: Some("safetensors".into()),
            parameter_label: Some("510.3 B".into()),
            dominant_dtype: Some("fp8".into()),
            ..Default::default()
        };
        let badges = collect_tag_badges(&card, &meta);
        assert_eq!(
            badges,
            vec![
                "image-text-to-text",
                "510.3 B",
                "transformers",
                "mit",
                "deepseek_v41",
                "fp8",
                "safetensors",
                "base/model",
            ]
        );
        assert!(
            collect_tag_badges(&ModelCardMeta::default(), &ModelInspectMeta::default()).is_empty()
        );
    }

    #[test]
    fn truncate_chars_respects_boundaries() {
        assert_eq!(truncate_chars("short", 10), "short");
        assert_eq!(truncate_chars("abcdef", 4), "abc…");
        assert_eq!(truncate_chars("中文中文", 3), "中文…");
        assert_eq!(truncate_chars("abc", 0), "");
    }
}
