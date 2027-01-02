//! Create Model page: hosted repository creation (model or dataset) aligned
//! with MatrixHub's "创建模型" form.

use super::i18n::{t, use_lang};
use super::{AuthState, Route};
use crate::rpc::{create_repo_rpc, parse_ui_repo_kind, validate_identifier, CreateRepoUiInput};
use dioxus::prelude::*;
use neohub_types::Repository;

/// Validate the whole create form before sending it to the server (also
/// mirrored server-side in `create_repo_rpc`).
pub(crate) fn validate_create_form(
    project: &str,
    name: &str,
    repo_type: &str,
    visibility: &str,
) -> Result<(), String> {
    validate_identifier(project).map_err(|e| format!("namespace {e}"))?;
    validate_identifier(name).map_err(|e| format!("name {e}"))?;
    parse_ui_repo_kind(repo_type)?;
    match visibility {
        "public" | "private" => Ok(()),
        other => Err(format!("unsupported visibility: {other}")),
    }
}

#[component]
pub fn CreateModelPage() -> Element {
    let lang = use_lang();
    let auth = use_context::<AuthState>().0;
    let default_ns = auth().and_then(|s| s.username).unwrap_or_default();
    let mut project = use_signal(|| default_ns);
    let mut name = use_signal(String::new);
    let mut repo_type = use_signal(|| "model".to_string());
    let mut visibility = use_signal(|| "public".to_string());
    let mut error: Signal<Option<String>> = use_signal(|| None);
    let mut submitting = use_signal(|| false);
    let mut created: Signal<Option<Repository>> = use_signal(|| None);

    let title = t(lang, "创建模型", "Create Model");

    if let Some(repo) = created() {
        let ns = repo.project_name.clone();
        let rn = repo.name.clone();
        let rt = repo.repo_type.api_segment().to_string();
        return rsx! {
            h1 { class: "page-title", "{title}" }
            div { class: "card",
                h3 { style: "margin-top: 0;", "{t(lang, \"创建成功\", \"Created\")}" }
                p {
                    "{t(lang, \"已创建\", \"Created\")} "
                    strong { class: "mono", "{ns}/{rn}" }
                }
                div { class: "row",
                    Link {
                        class: "btn btn-primary",
                        to: Route::RepoDetail {
                            repo_type: rt.clone(),
                            ns: ns.clone(),
                            repo: rn.clone(),
                        },
                        "{t(lang, \"查看详情\", \"View details\")}"
                    }
                    button {
                        r#type: "button",
                        class: "btn",
                        onclick: move |_| {
                            created.set(None);
                            name.set(String::new());
                            error.set(None);
                        },
                        "{t(lang, \"继续创建\", \"Create another\")}"
                    }
                }
            }
        };
    }

    rsx! {
        h1 { class: "page-title", "{title}" }
        p { class: "page-sub",
            "{t(lang, \"创建一个新的模型或数据集仓库。\", \"Create a new model or dataset repository.\")}"
        }
        div { class: "card",
            div { class: "stack",
                div {
                    label { class: "field-label", r#for: "create-project",
                        "{t(lang, \"归属命名空间 / 项目\", \"Namespace / Project\")}"
                    }
                    input {
                        id: "create-project",
                        class: "input",
                        style: "width: 100%;",
                        placeholder: "my-org",
                        value: "{project}",
                        oninput: move |e| project.set(e.value()),
                    }
                    div { class: "role-hint",
                        "{t(lang, \"仅允许字母、数字、. _ -，且以字母或数字开头；命名空间不存在时会自动创建。\", \"Letters, digits, '.', '_' and '-' only, starting with a letter or digit. The namespace is created automatically if missing.\")}"
                    }
                }
                div {
                    label { class: "field-label", r#for: "create-name",
                        "{t(lang, \"模型名称（仓库名）\", \"Model name (repository)\")}"
                    }
                    input {
                        id: "create-name",
                        class: "input",
                        style: "width: 100%;",
                        placeholder: "my-model",
                        value: "{name}",
                        oninput: move |e| name.set(e.value()),
                    }
                }
                div {
                    label { class: "field-label", r#for: "create-repo-type",
                        "{t(lang, \"仓库类型\", \"Repository type\")}"
                    }
                    select {
                        id: "create-repo-type",
                        class: "input",
                        value: "{repo_type}",
                        onchange: move |e| repo_type.set(e.value()),
                        option { value: "model", "{t(lang, \"模型 (model)\", \"Model (model)\")}" }
                        option { value: "dataset", "{t(lang, \"数据集 (dataset)\", \"Dataset (dataset)\")}" }
                    }
                }
                div {
                    span { class: "field-label", "{t(lang, \"可见性\", \"Visibility\")}" }
                    div { class: "row",
                        label { class: "check-row",
                            input {
                                r#type: "radio",
                                name: "create-visibility",
                                checked: visibility() == "public",
                                onchange: move |_| visibility.set("public".to_string()),
                            }
                            span { "{t(lang, \"公开\", \"Public\")}" }
                        }
                        label { class: "check-row",
                            input {
                                r#type: "radio",
                                name: "create-visibility",
                                checked: visibility() == "private",
                                onchange: move |_| visibility.set("private".to_string()),
                            }
                            span { "{t(lang, \"私有\", \"Private\")}" }
                        }
                    }
                }
            }
            if let Some(err) = error() {
                div { class: "warn-box", role: "alert", "{err}" }
            }
            div { class: "modal-actions",
                button {
                    r#type: "button",
                    class: "btn btn-primary",
                    disabled: submitting(),
                    onclick: move |_| {
                        if submitting() {
                            return;
                        }
                        let p = project().trim().to_string();
                        let n = name().trim().to_string();
                        let rt = repo_type();
                        let vis = visibility();
                        match validate_create_form(&p, &n, &rt, &vis) {
                            Err(e) => error.set(Some(e)),
                            Ok(()) => {
                                error.set(None);
                                submitting.set(true);
                                spawn(async move {
                                    let input = CreateRepoUiInput {
                                        project: p,
                                        name: n,
                                        repo_type: rt,
                                        visibility: vis,
                                    };
                                    match create_repo_rpc(input).await {
                                        Ok(repo) => {
                                            submitting.set(false);
                                            created.set(Some(repo));
                                        }
                                        Err(e) => {
                                            submitting.set(false);
                                            error.set(Some(e.to_string()));
                                        }
                                    }
                                });
                            }
                        }
                    },
                    if submitting() {
                        "{t(lang, \"创建中...\", \"Creating...\")}"
                    } else {
                        "{t(lang, \"创建\", \"Create\")}"
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::validate_create_form;

    #[test]
    fn create_form_accepts_valid_inputs() {
        assert!(validate_create_form("my-org", "Qwen2.5-7B", "model", "public").is_ok());
        assert!(validate_create_form("team_a", "ds.v1", "dataset", "private").is_ok());
    }

    #[test]
    fn create_form_rejects_invalid_fields() {
        assert!(validate_create_form("", "m", "model", "public").is_err());
        assert!(validate_create_form("ns", "", "model", "public").is_err());
        assert!(validate_create_form("-bad", "m", "model", "public").is_err());
        assert!(validate_create_form("ns", "a..b", "model", "public").is_err());
        assert!(validate_create_form("ns", "has space", "model", "public").is_err());
        assert!(validate_create_form("ns", "m", "space", "public").is_err());
        assert!(validate_create_form("ns", "m", "model", "secret").is_err());
    }
}
