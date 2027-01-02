use super::i18n::{t, use_lang, QuickPrefs, SettingsMenu};
use super::{AuthState, Route};
use crate::rpc::{logout_rpc, AuthSessionDto};
use dioxus::prelude::*;

const USER_MENU_ESC_OPEN: &str = r#"
(function(){
  if (window.__neohub_usermenu_esc) { document.removeEventListener('keydown', window.__neohub_usermenu_esc); }
  window.__neohub_usermenu_esc = function(e){
    if (e.key === 'Escape') {
      var b = document.getElementById('neohub-usermenu-backdrop');
      if (b) { b.click(); }
    }
  };
  document.addEventListener('keydown', window.__neohub_usermenu_esc);
})();
"#;

const USER_MENU_ESC_CLOSE: &str = r#"
if (window.__neohub_usermenu_esc) {
  document.removeEventListener('keydown', window.__neohub_usermenu_esc);
  window.__neohub_usermenu_esc = null;
}
"#;

/// Sign out: clear the server-side session cookie and reset the local auth state.
fn sign_out(mut auth: Signal<Option<AuthSessionDto>>) {
    spawn(async move {
        let _ = logout_rpc().await;
        auth.set(Some(AuthSessionDto {
            authenticated: false,
            username: None,
            is_admin: false,
        }));
    });
}

/// Returns true when `target` should be highlighted for the current `route`.
/// RepoDetail highlights its parent registry (datasets → Datasets, otherwise Models).
fn nav_active(current: &Route, target: &Route) -> bool {
    match (current, target) {
        (Route::RepoDetail { repo_type, .. }, Route::Models {}) => repo_type != "datasets",
        (Route::RepoDetail { repo_type, .. }, Route::Datasets {}) => repo_type == "datasets",
        _ => current == target,
    }
}

/// First character of the username, uppercased, for the avatar circle.
fn avatar_initial(username: &str) -> String {
    username
        .trim()
        .chars()
        .next()
        .map(|c| c.to_uppercase().collect::<String>())
        .unwrap_or_else(|| "N".to_string())
}

#[component]
pub fn Shell() -> Element {
    let lang = use_lang();
    let auth = use_context::<AuthState>().0;
    let mut user_menu_open = use_signal(|| false);
    let session = auth();
    let username = session
        .as_ref()
        .and_then(|s| s.username.clone())
        .unwrap_or_else(|| "admin".to_string());
    let is_admin = session.as_ref().map(|s| s.is_admin).unwrap_or(false);
    let initial = avatar_initial(&username);

    use_effect(move || {
        if user_menu_open() {
            let _ = document::eval(USER_MENU_ESC_OPEN);
        } else {
            let _ = document::eval(USER_MENU_ESC_CLOSE);
        }
    });

    let route = use_route::<Route>();
    let nav_cls = |target: Route| -> &'static str {
        if nav_active(&route, &target) {
            "nav-link active"
        } else {
            "nav-link"
        }
    };

    rsx! {
        div { class: "shell",
            nav { class: "sidebar",
                div { class: "brand",
                    "Neo"
                    span { "Hub" }
                }
                div { class: "nav-section", "{t(lang, \"概览\", \"Overview\")}" }
                Link { class: nav_cls(Route::Dashboard {}), to: Route::Dashboard {}, "{t(lang, \"仪表盘\", \"Dashboard\")}" }
                div { class: "nav-section", "{t(lang, \"资产仓库\", \"Registry\")}" }
                Link { class: nav_cls(Route::Models {}), to: Route::Models {}, "{t(lang, \"模型库\", \"Models\")}" }
                Link { class: nav_cls(Route::Datasets {}), to: Route::Datasets {}, "{t(lang, \"数据集\", \"Datasets\")}" }
                Link { class: nav_cls(Route::SyncJobs {}), to: Route::SyncJobs {}, "{t(lang, \"同步与预热\", \"Sync Jobs\")}" }
                Link { class: nav_cls(Route::SyncPolicies {}), to: Route::SyncPolicies {}, "{t(lang, \"远程同步\", \"Remote Sync\")}" }
                Link { class: nav_cls(Route::Upstreams {}), to: Route::Upstreams {}, "{t(lang, \"仓库管理\", \"Registries\")}" }
                div { class: "nav-section", "{t(lang, \"治理与安全\", \"Governance\")}" }
                Link { class: nav_cls(Route::Projects {}), to: Route::Projects {}, "{t(lang, \"项目与配额\", \"Projects & RBAC\")}" }
                Link { class: nav_cls(Route::Tokens {}), to: Route::Tokens {}, "{t(lang, \"访问令牌\", \"Access Tokens\")}" }
                Link { class: nav_cls(Route::Account {}), to: Route::Account {}, "{t(lang, \"账号管理\", \"Accounts\")}" }
                Link { class: nav_cls(Route::Profile {}), to: Route::Profile {}, "{t(lang, \"个人中心\", \"My Profile\")}" }
                Link { class: nav_cls(Route::Audit {}), to: Route::Audit {}, "{t(lang, \"审计日志\", \"Audit Logs\")}" }

                div { class: "sidebar-footer",
                    SettingsMenu {}
                    div { class: "kpi-meta", style: "padding: 0 2px; margin-top: 0;",
                        "{t(lang, \"当前登录：\", \"Signed in as \")}"
                        strong { style: "color: var(--heading);", "{username}" }
                    }
                    button {
                        r#type: "button",
                        class: "btn",
                        style: "width: 100%;",
                        onclick: move |_| sign_out(auth),
                        "{t(lang, \"退出登录\", \"Sign out\")}"
                    }
                }
            }
            main { class: "content",
                div { class: "content-header",
                    div { class: "content-header-spacer" }
                    QuickPrefs {}
                    div { class: "user-menu-wrap",
                        if user_menu_open() {
                            button {
                                id: "neohub-usermenu-backdrop",
                                r#type: "button",
                                class: "pop-backdrop",
                                aria_label: t(lang, "关闭用户菜单", "Close user menu"),
                                onclick: move |_| user_menu_open.set(false),
                            }
                            div { class: "user-pop", role: "menu", aria_label: t(lang, "用户菜单", "User menu"),
                                Link {
                                    class: "user-pop-item",
                                    to: Route::Profile {},
                                    onclick: move |_| user_menu_open.set(false),
                                    "{t(lang, \"个人中心\", \"My Profile\")}"
                                }
                                Link {
                                    class: "user-pop-item",
                                    to: Route::CreateModel {},
                                    onclick: move |_| user_menu_open.set(false),
                                    "{t(lang, \"创建模型\", \"Create Model\")}"
                                }
                                if is_admin {
                                    Link {
                                        class: "user-pop-item",
                                        to: Route::Account {},
                                        onclick: move |_| user_menu_open.set(false),
                                        "{t(lang, \"平台设置\", \"Platform Settings\")}"
                                    }
                                }
                                button {
                                    r#type: "button",
                                    class: "user-pop-item",
                                    role: "menuitem",
                                    onclick: move |_| {
                                        user_menu_open.set(false);
                                        sign_out(auth);
                                    },
                                    "{t(lang, \"退出登录\", \"Sign out\")}"
                                }
                            }
                        }
                        button {
                            r#type: "button",
                            class: "user-chip",
                            aria_expanded: if user_menu_open() { "true" } else { "false" },
                            aria_haspopup: "menu",
                            onclick: move |_| user_menu_open.toggle(),
                            span { class: "avatar", "{initial}" }
                            span { "{username}" }
                            span { "\u{25BE}" }
                        }
                    }
                }
                Outlet::<Route> {}
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::avatar_initial;

    #[test]
    fn avatar_initial_uppercases_first_char() {
        assert_eq!(avatar_initial("admin"), "A");
        assert_eq!(avatar_initial("  bob"), "B");
        assert_eq!(avatar_initial(""), "N");
        assert_eq!(avatar_initial("中文用户"), "中");
    }
}
