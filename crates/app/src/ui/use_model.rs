//! "Use this model" drawer: engine-specific setup command snippets (pure
//! builders + unit-tested) and the modal UI that renders them with copy
//! buttons.

use super::i18n::{t, use_lang, Lang};
use super::timer_sleep;
use dioxus::prelude::*;

/// Inference engines supported by the drawer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Engine {
    Transformers,
    Vllm,
    Sglang,
}

impl Engine {
    pub(crate) fn all() -> [Engine; 3] {
        [Engine::Transformers, Engine::Vllm, Engine::Sglang]
    }

    pub(crate) fn label_zh(self) -> &'static str {
        match self {
            Engine::Transformers => "Transformers（Python 加载）",
            Engine::Vllm => "vLLM（OpenAI 服务）",
            Engine::Sglang => "SGLang（OpenAI 服务）",
        }
    }

    pub(crate) fn label_en(self) -> &'static str {
        match self {
            Engine::Transformers => "Transformers (Python)",
            Engine::Vllm => "vLLM (OpenAI server)",
            Engine::Sglang => "SGLang (OpenAI server)",
        }
    }
}

/// One copyable command block shown in the drawer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Snippet {
    pub title_zh: &'static str,
    pub title_en: &'static str,
    /// Highlight hint for the code block, e.g. "bash" / "python".
    pub lang: &'static str,
    pub code: String,
}

/// Placeholder used when the browser hostname cannot be resolved (e.g. SSR).
pub(crate) const DATA_ENDPOINT_FALLBACK: &str = "<neohub-data-endpoint>";

/// NeoHub data-plane default port.
pub(crate) const DATA_ENDPOINT_PORT: u16 = 18080;

/// Build `http://{host}:{port}` or fall back to the placeholder when the
/// hostname is empty.
pub(crate) fn format_endpoint(host: &str) -> String {
    let mut host = host.trim();
    if let Some(rest) = host
        .strip_prefix("http://")
        .or_else(|| host.strip_prefix("https://"))
    {
        host = rest;
    }
    let bare = if let Some(rest) = host.strip_prefix('[') {
        // IPv6 literal like [::1] or [::1]:18090 -> "::1"
        rest.split_once(']').map(|(inner, _)| inner).unwrap_or(rest)
    } else {
        // Strip UI port like "10.2.30.42:18090" -> "10.2.30.42"
        host.split_once(':').map(|(name, _)| name).unwrap_or(host)
    };
    let bare = bare.trim_end_matches('/');
    if bare.is_empty() {
        return DATA_ENDPOINT_FALLBACK.to_string();
    }
    if bare.contains(':') {
        format!("http://[{bare}]:{}", DATA_ENDPOINT_PORT)
    } else {
        format!("http://{bare}:{}", DATA_ENDPOINT_PORT)
    }
}

/// Pure snippet builder: every engine yields 3-4 blocks (env / download /
/// serve / verify). No model names are hardcoded — everything comes from
/// `endpoint` / `repo_path`.
pub(crate) fn build_snippets(engine: Engine, endpoint: &str, repo_path: &str) -> Vec<Snippet> {
    let env = Snippet {
        title_zh: "准备环境变量",
        title_en: "Set up environment",
        lang: "bash",
        code: format!("export HF_ENDPOINT=\"{endpoint}\""),
    };
    match engine {
        Engine::Transformers => vec![
            env,
            Snippet {
                title_zh: "下载模型",
                title_en: "Download the model",
                lang: "bash",
                code: format!("pip install -U huggingface_hub\nhf download \"{repo_path}\""),
            },
            Snippet {
                title_zh: "加载模型",
                title_en: "Load the model",
                lang: "python",
                code: format!(
                    "import os\nos.environ[\"HF_ENDPOINT\"] = \"{endpoint}\"\n\
                     from transformers import AutoModelForCausalLM, AutoTokenizer\n\
                     model_id = \"{repo_path}\"\n\
                     tok = AutoTokenizer.from_pretrained(model_id)\n\
                     model = AutoModelForCausalLM.from_pretrained(model_id)\n\
                     print(model.config)"
                ),
            },
            Snippet {
                title_zh: "验证推理",
                title_en: "Verify inference",
                lang: "python",
                code: "prompt = \"Hello\"\ninputs = tok(prompt, return_tensors=\"pt\")\n\
                       out = model.generate(**inputs, max_new_tokens=64)\n\
                       print(tok.decode(out[0], skip_special_tokens=True))"
                    .to_string(),
            },
        ],
        Engine::Vllm => vec![
            env,
            Snippet {
                title_zh: "启动 OpenAI 兼容服务",
                title_en: "Start OpenAI-compatible server",
                lang: "bash",
                code: format!(
                    "docker run --runtime nvidia --gpus all \\\n  \
                     --env \"HF_ENDPOINT={endpoint}\" \\\n  \
                     -p 8000:8000 \\\n  \
                     vllm/vllm-openai:latest \\\n  \
                     --model \"{repo_path}\""
                ),
            },
            Snippet {
                title_zh: "验证服务",
                title_en: "Verify the server",
                lang: "bash",
                code: format!(
                    "curl -s http://localhost:8000/v1/chat/completions \\\n  \
                     -H \"Content-Type: application/json\" \\\n  \
                     -d '{{\"model\": \"{repo_path}\", \"messages\": [{{\"role\": \"user\", \"content\": \"Hello\"}}]}}'"
                ),
            },
        ],
        Engine::Sglang => vec![
            env,
            Snippet {
                title_zh: "启动 OpenAI 兼容服务",
                title_en: "Start OpenAI-compatible server",
                lang: "bash",
                code: format!(
                    "docker run --gpus all --ipc=host --shm-size 16g \\\n  \
                     --env \"HF_ENDPOINT={endpoint}\" \\\n  \
                     -p 30000:30000 \\\n  \
                     sglang/sglang:latest \\\n  \
                     python3 -m sglang.launch_server --model-path \"{repo_path}\" --host 0.0.0.0 --port 30000"
                ),
            },
            Snippet {
                title_zh: "验证服务",
                title_en: "Verify the server",
                lang: "bash",
                code: format!(
                    "curl -s http://localhost:30000/v1/chat/completions \\\n  \
                     -H \"Content-Type: application/json\" \\\n  \
                     -d '{{\"model\": \"{repo_path}\", \"messages\": [{{\"role\": \"user\", \"content\": \"Hello\"}}]}}'"
                ),
            },
        ],
    }
}

/// Which MatrixHub-style transfer command a command dialog shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CommandKind {
    Upload,
    Download,
}

/// Build the `hf upload` shell snippet shown in the upload command dialog.
pub(crate) fn build_upload_command(endpoint: &str, repo_path: &str, is_dataset: bool) -> String {
    let repo_type = if is_dataset {
        " --repo-type dataset"
    } else {
        ""
    };
    format!(
        "pip install -U huggingface_hub\nexport HF_ENDPOINT=\"{endpoint}\"\nexport HF_TOKEN=\"<your-neohub-token>\"\nhf upload {repo_path} .{repo_type}"
    )
}

/// Build the `hf download` shell snippet shown in the download command dialog.
pub(crate) fn build_download_command(endpoint: &str, repo_path: &str, is_dataset: bool) -> String {
    let repo_name = repo_path.rsplit('/').next().unwrap_or(repo_path);
    let repo_type = if is_dataset {
        " --repo-type dataset"
    } else {
        ""
    };
    format!(
        "pip install -U huggingface_hub\nexport HF_ENDPOINT=\"{endpoint}\"\nhf download {repo_path} --local-dir ./{repo_name}{repo_type}"
    )
}

/// Pure dispatcher for the transfer dialog snippet.
pub(crate) fn build_transfer_command(
    kind: CommandKind,
    endpoint: &str,
    repo_path: &str,
    is_dataset: bool,
) -> String {
    match kind {
        CommandKind::Upload => build_upload_command(endpoint, repo_path, is_dataset),
        CommandKind::Download => build_download_command(endpoint, repo_path, is_dataset),
    }
}

/// Escape `s` for embedding inside a single-quoted JavaScript string literal.
pub(crate) fn js_single_quoted(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('\'');
    for c in s.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '\'' => out.push_str("\\'"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            _ => out.push(c),
        }
    }
    out.push('\'');
    out
}

/// Install a document-level Escape handler that clicks the drawer backdrop.
const ESC_OPEN_SCRIPT: &str = r#"
(function(){
  if (window.__neohub_esc_handler) { document.removeEventListener('keydown', window.__neohub_esc_handler); }
  window.__neohub_esc_handler = function(e){
    if (e.key === 'Escape') {
      var b = document.getElementById('neohub-drawer-backdrop');
      if (b) { b.click(); }
    }
  };
  document.addEventListener('keydown', window.__neohub_esc_handler);
})();
"#;

/// Remove the Escape handler installed by `ESC_OPEN_SCRIPT`.
const ESC_CLOSE_SCRIPT: &str = r#"
if (window.__neohub_esc_handler) {
  document.removeEventListener('keydown', window.__neohub_esc_handler);
  window.__neohub_esc_handler = null;
}
"#;

/// Modal drawer listing copyable "use this model" commands for one engine.
#[component]
pub fn UseModelDrawer(repo_path: String, open_signal: Signal<bool>) -> Element {
    let lang: Lang = use_lang();
    let mut engine = use_signal(|| Engine::Transformers);
    let mut endpoint = use_signal(|| DATA_ENDPOINT_FALLBACK.to_string());
    let mut copied = use_signal(|| None::<usize>);

    use_effect(move || {
        if !open_signal() {
            let _ = document::eval(ESC_CLOSE_SCRIPT);
            return;
        }
        // Resolve the data-plane endpoint from the current page host once per
        // open; keep the placeholder on failure (SSR / blocked eval).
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
        let _ = document::eval(ESC_OPEN_SCRIPT);
    });

    if !open_signal() {
        return rsx! {};
    }

    let ep = endpoint();
    let snippets = build_snippets(engine(), &ep, &repo_path);
    let copied_idx = copied();
    let hint = t(
        lang,
        "提示：GPU 推理需先安装 Docker 与 NVIDIA Container Toolkit。",
        "Note: GPU serving requires Docker and the NVIDIA Container Toolkit.",
    );
    // rsx for-bodies cannot hold `let` bindings, so pre-own every borrowed
    // value the template needs (title/lang are 'static, code is cloned).
    let snippet_rows: Vec<(usize, &'static str, &'static str, &'static str, String)> = snippets
        .iter()
        .enumerate()
        .map(|(i, s)| (i, s.title_zh, s.title_en, s.lang, s.code.clone()))
        .collect();

    rsx! {
        button {
            id: "neohub-drawer-backdrop",
            class: "drawer-backdrop",
            "aria-label": t(lang, "关闭对话框", "Close dialog"),
            onclick: move |_| open_signal.set(false),
        }
        div {
            class: "drawer-panel",
            role: "dialog",
            aria_modal: "true",
            aria_label: t(lang, "使用此模型", "Use this model"),
            div { class: "drawer-head",
                h3 { style: "margin: 0;", "{t(lang, \"使用此模型\", \"Use this model\")}" }
                button {
                    r#type: "button",
                    class: "icon-btn",
                    "aria-label": t(lang, "关闭", "Close"),
                    onclick: move |_| open_signal.set(false),
                    "✕"
                }
            }
            p { class: "kpi-meta", style: "margin-top: 0;",
                "{t(lang, \"数据面接口\", \"Data-plane endpoint\")}: {ep}"
            }
            div { class: "drawer-tabs", role: "tablist",
                for eng in Engine::all() {
                    button {
                        r#type: "button",
                        class: if engine() == eng { "tab-btn active" } else { "tab-btn" },
                        role: "tab",
                        "aria-selected": if engine() == eng { "true" } else { "false" },
                        onclick: move |_| engine.set(eng),
                        "{t(lang, eng.label_zh(), eng.label_en())}"
                    }
                }
            }
            for (i, tzh, ten, slang, code) in snippet_rows.into_iter() {
                div { class: "snippet-block",
                    key: "{i}",
                    div { class: "row snippet-head",
                        span { class: "snippet-title", "{t(lang, tzh, ten)}" }
                        button {
                            r#type: "button",
                            class: "btn btn-sm",
                            onclick: move |_| {
                                let js = format!(
                                    "try{{navigator.clipboard.writeText({});}}catch(e){{}}",
                                    js_single_quoted(&code),
                                );
                                spawn(async move {
                                    let _ = document::eval(&js);
                                    copied.set(Some(i));
                                    timer_sleep(std::time::Duration::from_secs(2)).await;
                                    if copied() == Some(i) {
                                        copied.set(None);
                                    }
                                });
                            },
                            if copied_idx == Some(i) {
                                "{t(lang, \"已复制\", \"Copied\")}"
                            } else {
                                "{t(lang, \"复制\", \"Copy\")}"
                            }
                        }
                    }
                    pre { class: "snippet-code mono", "data-lang": slang, "{code}" }
                }
            }
            p { class: "kpi-meta", "{hint}" }
        }
    }
}

/// Modal dialog showing the copyable upload / download command for a repo,
/// MatrixHub-style ("上传模型文件" / "下载模型文件").
#[component]
pub fn CommandDialog(
    kind: CommandKind,
    repo_path: String,
    is_dataset: bool,
    open_signal: Signal<bool>,
) -> Element {
    let lang: Lang = use_lang();
    let mut endpoint = use_signal(|| DATA_ENDPOINT_FALLBACK.to_string());
    let mut copied = use_signal(|| false);

    use_effect(move || {
        if !open_signal() {
            let _ = document::eval(ESC_CLOSE_SCRIPT);
            return;
        }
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
        let _ = document::eval(ESC_OPEN_SCRIPT);
    });

    if !open_signal() {
        return rsx! {};
    }

    let ep = endpoint();
    let code = build_transfer_command(kind, &ep, &repo_path, is_dataset);
    let (title_zh, title_en) = match kind {
        CommandKind::Upload => {
            if is_dataset {
                ("上传数据集文件", "Upload dataset files")
            } else {
                ("上传模型文件", "Upload model files")
            }
        }
        CommandKind::Download => {
            if is_dataset {
                ("下载数据集文件", "Download dataset files")
            } else {
                ("下载模型文件", "Download model files")
            }
        }
    };
    let (desc_zh, desc_en) = match (kind, is_dataset) {
        (CommandKind::Upload, false) => (
            "运行以下命令将本地文件上传到该模型。",
            "Run the following command to upload local files to this model.",
        ),
        (CommandKind::Upload, true) => (
            "运行以下命令将本地文件上传到该数据集。",
            "Run the following command to upload local files to this dataset.",
        ),
        (CommandKind::Download, false) => (
            "运行以下命令下载该模型。",
            "Run the following command to download this model.",
        ),
        (CommandKind::Download, true) => (
            "运行以下命令下载该数据集。",
            "Run the following command to download this dataset.",
        ),
    };
    let (hint_zh, hint_en) = match kind {
        CommandKind::Upload => (
            "提示：需要具备该命名空间写权限的 Access Token。",
            "Note: requires an Access Token with write permission on this namespace.",
        ),
        CommandKind::Download => (
            "提示：私有仓库需先配置 Access Token（hf auth login 或 HF_TOKEN）。",
            "Note: private repositories require an Access Token (hf auth login or HF_TOKEN).",
        ),
    };
    let code_for_btn = code.clone();
    let copied_now = copied();

    rsx! {
        button {
            id: "neohub-drawer-backdrop",
            class: "drawer-backdrop",
            "aria-label": t(lang, "关闭对话框", "Close dialog"),
            onclick: move |_| open_signal.set(false),
        }
        div {
            class: "drawer-panel",
            role: "dialog",
            aria_modal: "true",
            aria_label: t(lang, title_zh, title_en),
            div { class: "drawer-head",
                h3 { style: "margin: 0;", "{t(lang, title_zh, title_en)}" }
                button {
                    r#type: "button",
                    class: "icon-btn",
                    "aria-label": t(lang, "关闭", "Close"),
                    onclick: move |_| open_signal.set(false),
                    "✕"
                }
            }
            p { class: "kpi-meta", style: "margin-top: 0;", "{t(lang, desc_zh, desc_en)}" }
            div { class: "snippet-block",
                div { class: "row snippet-head",
                    span { class: "snippet-title", "{t(lang, \"终端命令\", \"Terminal command\")}" }
                    button {
                        r#type: "button",
                        class: "btn btn-sm",
                        onclick: move |_| {
                            let js = format!(
                                "try{{navigator.clipboard.writeText({});}}catch(e){{}}",
                                js_single_quoted(&code_for_btn),
                            );
                            spawn(async move {
                                let _ = document::eval(&js);
                                copied.set(true);
                                timer_sleep(std::time::Duration::from_secs(2)).await;
                                if copied() {
                                    copied.set(false);
                                }
                            });
                        },
                        if copied_now {
                            "{t(lang, \"已复制\", \"Copied\")}"
                        } else {
                            "{t(lang, \"复制\", \"Copy\")}"
                        }
                    }
                }
                pre { class: "snippet-code mono", "data-lang": "bash", "{code}" }
            }
            p { class: "kpi-meta", "{t(lang, hint_zh, hint_en)}" }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn build_snippets_transformers_has_env_download_load_verify() {
        let sn = build_snippets(
            Engine::Transformers,
            "https://mirror.example",
            "org/model-a",
        );
        assert!(sn.len() >= 3 && sn.len() <= 4);
        assert!(sn.iter().any(|s| s
            .code
            .contains("export HF_ENDPOINT=\"https://mirror.example\"")));
        assert!(sn
            .iter()
            .any(|s| s.code.contains("hf download \"org/model-a\"")));
        assert!(sn
            .iter()
            .any(|s| s.code.contains("pip install -U huggingface_hub")));
        assert!(sn
            .iter()
            .any(|s| s.lang == "python" && s.code.contains("org/model-a")));
    }

    #[test]
    fn build_snippets_vllm_serves_and_curls_local_api() {
        let sn = build_snippets(Engine::Vllm, "http://x", "org/m");
        let joined: String = sn.iter().map(|s| s.code.as_str()).collect();
        assert!(joined.contains("--model \"org/m\""));
        assert!(joined.contains("http://localhost:8000/v1/chat/completions"));
        assert!(joined.contains("vllm/vllm-openai:latest"));
        assert!(joined.contains("HF_ENDPOINT"));
    }

    #[test]
    fn build_snippets_sglang_uses_ipc_host_and_local_curl() {
        let sn = build_snippets(Engine::Sglang, "http://x", "org/m");
        let joined: String = sn.iter().map(|s| s.code.as_str()).collect();
        assert!(joined.contains("--ipc=host"));
        assert!(joined.contains("sglang.launch_server --model-path \"org/m\""));
        assert!(joined.contains("http://localhost:30000/v1/chat/completions"));
    }

    #[test]
    fn build_snippets_use_supplied_params_not_hardcoded_models() {
        for eng in Engine::all() {
            for sn in build_snippets(eng, "http://mirror.local", "zz/unknown-repo-123") {
                assert!(!sn.title_zh.is_empty() && !sn.title_en.is_empty());
                assert!(matches!(sn.lang, "bash" | "python"));
                assert!(!sn.code.contains("meta-llama"));
                assert!(!sn.code.contains("Qwen"));
            }
        }
    }

    #[test]
    fn format_endpoint_uses_port_or_placeholder() {
        assert_eq!(
            format_endpoint("hub.example.com"),
            "http://hub.example.com:18080"
        );
        assert_eq!(
            format_endpoint("  hub.example.com  "),
            "http://hub.example.com:18080"
        );
        assert_eq!(format_endpoint(""), DATA_ENDPOINT_FALLBACK);
        // Regression: window.location.host includes the UI port (e.g. :18090);
        // the data-plane endpoint must not become http://host:18090:18080.
        assert_eq!(
            format_endpoint("10.2.30.42:18090"),
            "http://10.2.30.42:18080"
        );
        assert_eq!(
            format_endpoint("hub.example.com:443"),
            "http://hub.example.com:18080"
        );
    }

    #[test]
    fn js_single_quoted_escapes_specials() {
        assert_eq!(js_single_quoted("abc"), "'abc'");
        assert_eq!(js_single_quoted("a'b"), "'a\\'b'");
        assert_eq!(js_single_quoted("a\\b"), "'a\\\\b'");
        assert_eq!(js_single_quoted("a\nb"), "'a\\nb'");
    }

    #[test]
    fn upload_command_matches_matrixhub_shape() {
        let cmd = build_upload_command("http://hub.local:18080", "org/model-a", false);
        assert!(cmd.contains("pip install -U huggingface_hub"), "{cmd}");
        assert!(
            cmd.contains("export HF_ENDPOINT=\"http://hub.local:18080\""),
            "{cmd}"
        );
        assert!(
            cmd.contains("export HF_TOKEN=\"<your-neohub-token>\""),
            "{cmd}"
        );
        assert!(cmd.contains("hf upload org/model-a ."), "{cmd}");
        assert!(!cmd.contains("--repo-type"), "{cmd}");

        let ds = build_upload_command("http://hub.local:18080", "org/data-a", true);
        assert!(
            ds.contains("hf upload org/data-a . --repo-type dataset"),
            "{ds}"
        );
    }

    #[test]
    fn download_command_matches_matrixhub_shape() {
        let cmd = build_download_command("http://hub.local:18080", "org/model-a", false);
        assert!(cmd.contains("pip install -U huggingface_hub"), "{cmd}");
        assert!(
            cmd.contains("export HF_ENDPOINT=\"http://hub.local:18080\""),
            "{cmd}"
        );
        assert!(
            cmd.contains("hf download org/model-a --local-dir ./model-a"),
            "{cmd}"
        );
        assert!(!cmd.contains("--repo-type"), "{cmd}");

        let ds = build_download_command("http://hub.local:18080", "org/data-a", true);
        assert!(
            ds.contains("hf download org/data-a --local-dir ./data-a --repo-type dataset"),
            "{ds}"
        );
    }

    #[test]
    fn transfer_command_dispatches_by_kind() {
        let up = build_transfer_command(CommandKind::Upload, "http://x:18080", "a/b", false);
        let down = build_transfer_command(CommandKind::Download, "http://x:18080", "a/b", false);
        assert!(up.starts_with("pip install -U huggingface_hub\nexport HF_ENDPOINT"));
        assert!(up.contains("hf upload"));
        assert!(down.contains("hf download"));
    }
}
