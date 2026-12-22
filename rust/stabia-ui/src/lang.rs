//! The strings Kodinn CLI translates: the name a large paste stands in the line as.
//! English, Italian and Chinese; `STABIA_LANG` chooses over the system's language.

use std::sync::OnceLock;

fn detected() -> String {
    // Tests read the same whatever machine runs them.
    if cfg!(test) {
        return "en".into();
    }
    ["STABIA_LANG", "LC_ALL", "LC_MESSAGES", "LANG"]
        .iter()
        .find_map(|name| std::env::var(name).ok().filter(|v| !v.is_empty()))
        .or_else(sys_locale::get_locale)
        .unwrap_or_default()
        .to_lowercase()
}

pub(crate) fn pasted(language: &str, number: usize, lines: usize) -> String {
    match language.get(..2) {
        Some("it") => format!("[Testo incollato #{number} +{lines} righe]"),
        Some("zh") => format!("[已粘贴文本 #{number} +{lines} 行]"),
        _ => format!("[Pasted text #{number} +{lines} lines]"),
    }
}

pub(crate) fn current() -> &'static str {
    static LANGUAGE: OnceLock<String> = OnceLock::new();
    LANGUAGE.get_or_init(detected)
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_paste_is_named_in_the_users_language() {
        assert_eq!(super::pasted("it-it", 1, 4), "[Testo incollato #1 +4 righe]");
        assert_eq!(super::pasted("zh_cn.utf-8", 2, 4), "[已粘贴文本 #2 +4 行]");
        assert_eq!(super::pasted("", 3, 4), "[Pasted text #3 +4 lines]");
    }
}
