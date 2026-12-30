use crate::rpc::{fetch_upstreams, probe_upstream, save_upstream, CreateUpstreamInput};
use dioxus::prelude::*;
use neohub_types::UpstreamHealth;

#[component]
pub fn UpstreamsPage() -> Element {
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
        h1 { class: "page-title", "Upstreams" }
        p { class: "page-sub", "Priority-ordered Hugging Face, ModelScope, and Peer NeoHub registries with latency probing" }

        div { class: "card",
            h3 { style: "margin-top:0;", "Add / Update Upstream" }
            div { class: "form-grid",
                input { class: "input", placeholder: "Name (e.g. modelscope-cn)", value: "{name}", oninput: move |e| name.set(e.value()) }
                select { value: "{kind}", onchange: move |e| kind.set(e.value()),
                    option { value: "huggingface", "Hugging Face" }
                    option { value: "modelscope", "ModelScope" }
                    option { value: "neohub", "Peer NeoHub" }
                }
                input { class: "input", placeholder: "Endpoint URL", value: "{endpoint}", oninput: move |e| endpoint.set(e.value()) }
                input { class: "input", placeholder: "Priority", value: "{priority}", oninput: move |e| priority.set(e.value()) }
                input { class: "input", r#type: "password", placeholder: "Auth Token (optional)", value: "{token}", oninput: move |e| token.set(e.value()) }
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
                            Ok(u) => { msg.set(format!("Saved upstream {}", u.name)); refresh += 1; }
                            Err(e) => msg.set(format!("Error: {e}")),
                        }
                    },
                    "Save Upstream"
                }
                if !msg().is_empty() {
                    span { class: "kpi-meta", "{msg}" }
                }
            }
        }

        div { class: "card",
            match &*ups_res.read_unchecked() {
                None => rsx! { div { "Loading upstreams..." } },
                Some(Err(e)) => rsx! { div { class: "badge badge-err", "Error: {e}" } },
                Some(Ok(list)) => rsx! {
                    table {
                        thead {
                            tr { th { "Name" } th { "Kind" } th { "Endpoint" } th { "Priority" } th { "Health" } th { "Probe" } }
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
                                                    class: "btn",
                                                    onclick: move |_| {
                                                        let id = uid.clone();
                                                        async move {
                                                            match probe_upstream(id).await {
                                                                Ok(p) => { msg.set(format!("{}: {} ({} ms)", p.name, if p.healthy { "healthy" } else { "down" }, p.latency_ms)); refresh += 1; }
                                                                Err(e) => msg.set(format!("Probe failed: {e}")),
                                                            }
                                                        }
                                                    },
                                                    "Probe"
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
