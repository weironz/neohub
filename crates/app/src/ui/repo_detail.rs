use super::i18n::{t, use_lang};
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

#[component]
pub fn RepoDetailPage(repo_type: String, ns: String, repo: String) -> Element {
    let lang = use_lang();
    let mut msg: Signal<Option<Notice>> = use_signal(|| None);
    let mut refresh = use_signal(|| 0u32);
    let mut file_query = use_signal(String::new);
    let mut file_sort = use_signal(FileSort::default);
    let mut visible_count = use_signal(|| FILE_PAGE_SIZE);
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
                let ns_btn = ns.clone();
                let repo_btn = repo.clone();
                let rt_btn = repo_type.clone();
                let filtered = sort_files(filter_files(detail.files.iter(), &file_query()), file_sort());
                let shown = page_slice(&filtered, visible_count());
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

                    div { class: "card",
                        h3 { style: "margin-top:0;", "{t(lang, \"文件列表\", \"Files\")} ({detail.files.len()})" }
                        div { class: "row", style: "margin-bottom: 12px;",
                            input {
                                class: "input",
                                placeholder: t(lang, "按路径过滤...", "Filter by path..."),
                                "aria-label": t(lang, "按路径过滤文件", "Filter files by path"),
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
                                    for f in shown.iter() {
                                        tr {
                                            td { class: "mono", "{f.file_path}" }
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
                                    "{t(lang, \"已显示\", \"Showing\")} {shown.len()} / {filtered.len()}"
                                }
                            }
                        }
                    }

                    if let Some(html) = &detail.readme_html {
                        div { class: "card md-body",
                            h3 { style: "margin-top:0;", "{t(lang, \"模型卡片 (README.md)\", \"Model Card (README.md)\")}" }
                            div { dangerous_inner_html: "{html}" }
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
}
