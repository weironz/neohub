use super::i18n::{t, use_lang};
use crate::rpc::{fetch_upstreams, probe_upstream, save_upstream, CreateUpstreamInput};
use dioxus::prelude::*;
use neohub_types::UpstreamHealth;

#[component]
pub fn UpstreamsPage() -> Element {
    let lang = use_lang();
    let mut name = use_signal(String::new);
    let mut kind = use_signal(|| "huggingface".to_string());
    let mut endpoint = use_signal(|| "https://huggingface.co".to_string());
    let mut priority = use_signal(|| "100".to_string());
    let mut token = use_signal(String::new);
    let mut msg = use_signal(String::new);
    let mut refresh = use_signal(|| 0u32);

    let ups_res = use_resource(move || {
        let _ = refresh();
        async move { fetch_upstreams().await }
    });

    rsx! {
        h1 { class: "page-title", "{t(lang, \"上游源管理\", \"Upstreams\")}" }
        p { class: "page-sub", "{t(lang, \"按优先级排序的 Hugging Face、ModelScope 与兄弟 NeoHub 上游源及延迟探测\", \"Priority-ordered Hugging Face, ModelScope, and Peer NeoHub registries with latency probing\")}" }

        div { class: "card",
            h3 { style: "margin-top:0;", "{t(lang, \"新增 / 更新上游源\", \"Add / Update Upstream\")}" }
            div { class: "form-grid",
                input { class: "input", "aria-label": t(lang, "上游源名称", "Upstream name"), placeholder: t(lang, "名称（如 modelscope-cn）", "Name (e.g. modelscope-cn)"), value: "{name}", oninput: move |e| name.set(e.value()) }
                select { class: "input", "aria-label": t(lang, "上游源类型", "Upstream kind"), value: "{kind}", onchange: move |e| kind.set(e.value()),
                    option { value: "huggingface", "Hugging Face" }
                    option { value: "modelscope", "ModelScope" }
                    option { value: "neohub", "{t(lang, \"兄弟 NeoHub\", \"Peer NeoHub\")}" }
                }
                input { class: "input", "aria-label": t(lang, "上游地址 URL", "Endpoint URL"), placeholder: t(lang, "上游地址 URL", "Endpoint URL"), value: "{endpoint}", oninput: move |e| endpoint.set(e.value()) }
                input { class: "input", "aria-label": t(lang, "优先级", "Priority"), placeholder: t(lang, "优先级", "Priority"), value: "{priority}", oninput: move |e| priority.set(e.value()) }
                input { class: "input", r#type: "password", "aria-label": t(lang, "认证令牌（可选）", "Auth token (optional)"), placeholder: t(lang, "认证令牌（可选）", "Auth Token (optional)"), value: "{token}", oninput: move |e| token.set(e.value()) }
            }
            div { class: "row", style: "margin-top:12px;",
                button {
                    class: "btn btn-primary",
                    onclick: move |_| async move {
                        let input = CreateUpstreamInput {
                            name: name(),
                            kind: kind(),
                            endpoint_url: endpoint(),
                            priority: priority().parse().unwrap_or(100),
                            is_enabled: true,
                            auth_token: (!token().is_empty()).then_some(token()),
                        };
                        match save_upstream(input).await {
                            Ok(u) => { msg.set(format!("{}: {}", t(lang, "已保存上游源", "Saved upstream"), u.name)); refresh += 1; }
                            Err(e) => msg.set(format!("{}: {e}", t(lang, "错误", "Error"))),
                        }
                    },
                    "{t(lang, \"保存上游源\", \"Save Upstream\")}"
                }
                if !msg().is_empty() {
                    span { class: "kpi-meta", role: "status", "{msg}" }
                }
            }
        }

        div { class: "card",
            match &*ups_res.read_unchecked() {
                None => rsx! {
                    div { class: "skeleton",
                        div { class: "skeleton-line", style: "width: 50%;" }
                        div { class: "skeleton-line", style: "width: 70%;" }
                        div { class: "skeleton-line", style: "width: 45%;" }
                    }
                },
                Some(Err(e)) => rsx! { div { class: "badge badge-err", "{t(lang, \"错误\", \"Error\")}: {e}" } },
                Some(Ok(list)) => rsx! {
                    div { class: "table-wrap",
                    table {
                        thead {
                            tr {
                                th { "{t(lang, \"名称\", \"Name\")}" }
                                th { "{t(lang, \"类型\", \"Kind\")}" }
                                th { "{t(lang, \"地址\", \"Endpoint\")}" }
                                th { "{t(lang, \"优先级\", \"Priority\")}" }
                                th { "{t(lang, \"健康状态\", \"Health\")}" }
                                th { "{t(lang, \"探测\", \"Probe\")}" }
                            }
                        }
                        tbody {
                            for u in list.iter() {
                                {
                                    let uid = u.id.to_string();
                                    let hcls = match u.health_status {
                                        UpstreamHealth::Healthy => "badge badge-ok",
                                        UpstreamHealth::Degraded => "badge badge-warn",
                                        UpstreamHealth::Down => "badge badge-err",
                                    };
                                    rsx! {
                                        tr {
                                            td { "{u.name}" }
                                            td { span { class: "badge", "{u.kind.as_str()}" } }
                                            td { class: "mono", "{u.endpoint_url}" }
                                            td { "{u.priority}" }
                                            td { span { class: "{hcls}", "{u.health_status.as_str()}" } }
                                            td {
                                                button {
                                                    class: "btn btn-sm",
                                                    onclick: move |_| {
                                                        let id = uid.clone();
                                                        async move {
                                                            match probe_upstream(id).await {
                                                                Ok(p) => { msg.set(format!("{}: {} ({} ms)", p.name, if p.healthy { t(lang, "健康", "healthy") } else { t(lang, "不可用", "down") }, p.latency_ms)); refresh += 1; }
                                                                Err(e) => msg.set(format!("{}: {e}", t(lang, "探测失败", "Probe failed"))),
                                                            }
                                                        }
                                                    },
                                                    "{t(lang, \"探测\", \"Probe\")}"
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
