use super::i18n::{t, use_lang};
use super::use_model::UseModelDrawer;
use crate::rpc::{fetch_repo_detail, toggle_repo_pin, trigger_prewarm, RepoFileDto};
use dioxus::prelude::*;
use neohub_types::{format_bytes, CreateSyncJobRequest, JobType, RepoKind};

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

/// Active tab on the repository detail page (MatrixHub-style: Model Intro / Files).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum DetailTab {
    #[default]
    Intro,
    Files,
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

#[component]
pub fn RepoDetailPage(repo_type: String, ns: String, repo: String) -> Element {
    let lang = use_lang();
    let mut msg: Signal<Option<Notice>> = use_signal(|| None);
    let mut refresh = use_signal(|| 0u32);
    let mut file_query = use_signal(String::new);
    let mut file_sort = use_signal(FileSort::default);
    let mut visible_count = use_signal(|| FILE_PAGE_SIZE);
    let mut current_dir = use_signal(String::new);
    let mut use_model_open = use_signal(|| false);
    let mut active_tab = use_signal(|| DetailTab::Intro);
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
        UseModelDrawer {
            repo_path: format!("{ns}/{repo}"),
            open_signal: use_model_open,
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
                let repo_id = r.id.to_string();
                let is_pinned = r.is_pinned;
                let updated_label = r.updated_at.format("%Y-%m-%d %H:%M UTC").to_string();
                let ns_btn = ns.clone();
                let repo_btn = repo.clone();
                let rt_btn = repo_type.clone();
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
                rsx! {
                    div { class: "row", style: "margin-bottom: 16px;",
                        span { class: "badge", "{r.sync_mode.as_str()}" }
                        if is_pinned {
                            span { class: "badge badge-ok", "{t(lang, \"已固定（免 GC 驱逐）\", \"Pinned (GC Exempt)\")}" }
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
                        button {
                            class: "btn btn-primary btn-sm",
                            onclick: move |_| use_model_open.set(true),
                            "{t(lang, \"使用此模型\", \"Use this model\")}"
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
                        "aria-label": t(lang, "模型详情分区", "Model detail sections"),
                        button {
                            class: active_tab().button_class(DetailTab::Intro),
                            r#type: "button",
                            role: "tab",
                            "aria-selected": if active_tab() == DetailTab::Intro { "true" } else { "false" },
                            onclick: move |_| active_tab.set(DetailTab::Intro),
                            "{t(lang, \"模型介绍\", \"Model Intro\")}"
                        }
                        button {
                            class: active_tab().button_class(DetailTab::Files),
                            r#type: "button",
                            role: "tab",
                            "aria-selected": if active_tab() == DetailTab::Files { "true" } else { "false" },
                            onclick: move |_| active_tab.set(DetailTab::Files),
                            "{t(lang, \"模型文件\", \"Files\")} ({detail.files.len()})"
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
                                    h3 { style: "margin-top:0;", "{t(lang, \"模型介绍\", \"Model Intro\")}" }
                                    div { class: "detail-empty", "{t(lang, \"该仓库暂无 README.md 模型介绍。\", \"No README.md model card in this repository yet.\")}" }
                                }
                            }
                        },
                        DetailTab::Files => rsx! {
                    div { class: "card",
                        h3 { style: "margin-top:0;", "{t(lang, \"文件列表\", \"Files\")} ({detail.files.len()})" }
                        div { class: "row crumb-bar", style: "margin-bottom: 12px;",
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
                        div { class: "table-wrap",
                            table {
                                thead {
                                    tr {
                                        th { "{t(lang, \"路径\", \"Path\")}" }
                                        th { "{t(lang, \"大小\", \"Size\")}" }
                                        th { "{t(lang, \"状态\", \"Status\")}" }
                                        th { "SHA-256" }
                                    }
                                }
                                tbody {
                                    if in_dir_mode {
                                        for d in dirs_here.iter().cloned() {
                                            tr { key: "dir:{d}",
                                                td { colspan: "4",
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
                                    for f in shown.iter() {
                                        tr { key: "{f.file_path}",
                                            td { class: "mono",
                                                if in_dir_mode {
                                                    "{relative_name(&f.file_path, &cur_dir)}"
                                                } else {
                                                    "{f.file_path}"
                                                }
                                            }
                                            td { "{format_bytes(f.size_bytes.max(0) as u64)}" }
                                            td {
                                                if f.ready {
                                                    span { class: "badge badge-ok", "{t(lang, \"已缓存\", \"Cached\")}" }
                                                } else {
                                                    span { class: "badge badge-warn", "{t(lang, \"未缓存\", \"Not Cached\")}" }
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
                        if visible_count() < filtered.len() {
                            div { class: "row", style: "margin-top: 12px;",
                                button {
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
        assert_eq!(DetailTab::Files.button_class(DetailTab::Intro), "detail-tab");
        assert_eq!(
            DetailTab::Files.button_class(DetailTab::Files),
            "detail-tab active"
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
}
