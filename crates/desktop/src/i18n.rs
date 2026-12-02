use pxpaste_core::settings::normalize_language;

/// Lightweight bilingual helper (`zh-CN` default, `en-US` supported) shared by all Iced views and tray.
#[inline]
pub fn is_en(lang: &str) -> bool {
    normalize_language(lang) == "en-US"
}

#[inline]
pub fn tr<'a>(lang: &str, zh: &'a str, en: &'a str) -> &'a str {
    if is_en(lang) {
        en
    } else {
        zh
    }
}
