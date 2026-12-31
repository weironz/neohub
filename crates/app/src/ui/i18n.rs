use dioxus::prelude::*;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Lang {
    Zh,
    En,
}

impl Lang {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Zh => "zh",
            Self::En => "en",
        }
    }

    pub fn from_str_opt(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "zh" | "zh-cn" | "zh-hans" => Some(Self::Zh),
            "en" | "en-us" => Some(Self::En),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ThemeMode {
    Light,
    Dark,
    System,
}

impl ThemeMode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Light => "light",
            Self::Dark => "dark",
            Self::System => "system",
        }
    }

    pub fn from_str_opt(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "light" => Some(Self::Light),
            "dark" => Some(Self::Dark),
            "system" => Some(Self::System),
            _ => None,
        }
    }
}

#[derive(Clone, Copy)]
pub struct LangState(pub Signal<Lang>);

#[derive(Clone, Copy)]
pub struct ThemeState(pub Signal<ThemeMode>);

pub fn use_lang() -> Lang {
    (use_context::<LangState>().0)()
}

pub fn t(lang: Lang, zh: &'static str, en: &'static str) -> &'static str {
    match lang {
        Lang::Zh => zh,
        Lang::En => en,
    }
}

pub fn apply_theme(mode: ThemeMode) {
    let val = mode.as_str();
    let _ = document::eval(&format!(
        r#"
        try {{
            localStorage.setItem('neohub_theme', '{val}');
            document.documentElement.setAttribute('data-theme', '{val}');
        }} catch (_) {{}}
        "#
    ));
}

pub fn apply_lang(lang: Lang) {
    let val = lang.as_str();
    let _ = document::eval(&format!(
        r#"
        try {{
            localStorage.setItem('neohub_lang', '{val}');
            document.documentElement.setAttribute('lang', '{val}');
        }} catch (_) {{}}
        "#
    ));
}

/// Compact Theme (Light / Dark / System) + Language (中文 / EN) switcher
/// used in both the Login page and the Sidebar footer.
#[component]
pub fn PrefsControls(#[props(default = false)] compact: bool) -> Element {
    let mut lang_sig = use_context::<LangState>().0;
    let mut theme_sig = use_context::<ThemeState>().0;
    let lang = lang_sig();
    let theme = theme_sig();

    let wrap_cls = if compact {
        "prefs-bar prefs-bar-compact"
    } else {
        "prefs-bar"
    };

    rsx! {
        div { class: "{wrap_cls}",
            div { class: "seg-group", role: "group", aria_label: "Theme",
                button {
                    r#type: "button",
                    class: if theme == ThemeMode::Light { "seg-btn active" } else { "seg-btn" },
                    title: t(lang, "浅色主题", "Light theme"),
                    onclick: move |_| {
                        theme_sig.set(ThemeMode::Light);
                        apply_theme(ThemeMode::Light);
                    },
                    "{t(lang, \"浅色\", \"Light\")}"
                }
                button {
                    r#type: "button",
                    class: if theme == ThemeMode::Dark { "seg-btn active" } else { "seg-btn" },
                    title: t(lang, "暗色主题", "Dark theme"),
                    onclick: move |_| {
                        theme_sig.set(ThemeMode::Dark);
                        apply_theme(ThemeMode::Dark);
                    },
                    "{t(lang, \"暗色\", \"Dark\")}"
                }
                button {
                    r#type: "button",
                    class: if theme == ThemeMode::System { "seg-btn active" } else { "seg-btn" },
                    title: t(lang, "跟随系统", "Follow system"),
                    onclick: move |_| {
                        theme_sig.set(ThemeMode::System);
                        apply_theme(ThemeMode::System);
                    },
                    "{t(lang, \"系统\", \"Auto\")}"
                }
            }
            div { class: "seg-group", role: "group", aria_label: "Language",
                button {
                    r#type: "button",
                    class: if lang == Lang::Zh { "seg-btn active" } else { "seg-btn" },
                    onclick: move |_| {
                        lang_sig.set(Lang::Zh);
                        apply_lang(Lang::Zh);
                    },
                    "中文"
                }
                button {
                    r#type: "button",
                    class: if lang == Lang::En { "seg-btn active" } else { "seg-btn" },
                    onclick: move |_| {
                        lang_sig.set(Lang::En);
                        apply_lang(Lang::En);
                    },
                    "EN"
                }
            }
        }
    }
}
