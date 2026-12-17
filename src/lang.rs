//! Interface language: lang/*.json, compiled in by build.rs.

use std::sync::OnceLock;
use std::sync::atomic::{AtomicUsize, Ordering};
use windows_sys::Win32::Globalization::{GetUserDefaultUILanguage, LCIDToLocaleName};

pub struct Lang {
    pub code: &'static str,
    pub name: &'static str,
    pub text: [&'static str; COUNT],
}

include!(concat!(env!("OUT_DIR"), "/lang.rs"));

const AUTO: usize = usize::MAX;

static CHOICE: AtomicUsize = AtomicUsize::new(AUTO);

pub fn set(code: &str) {
    CHOICE.store(find(code).unwrap_or(AUTO), Ordering::Relaxed);
}

fn find(code: &str) -> Option<usize> {
    LANGS.iter().position(|l| l.code.eq_ignore_ascii_case(code))
}

/// "zh-Hans-CN", then "zh-Hans", then "zh", then English.
fn for_locale(locale: &str) -> usize {
    let mut tag = locale;
    loop {
        if let Some(i) = find(tag) {
            return i;
        }
        match tag.rsplit_once('-') {
            Some((shorter, _)) => tag = shorter,
            None => return 0,
        }
    }
}

fn windows_language() -> usize {
    static CACHE: OnceLock<usize> = OnceLock::new();
    *CACHE.get_or_init(|| {
        let mut buf = [0u16; 85];
        let n = unsafe { LCIDToLocaleName(GetUserDefaultUILanguage() as u32, buf.as_mut_ptr(), buf.len() as i32, 0) };
        let len = (n.max(1) - 1) as usize;
        for_locale(&String::from_utf16_lossy(&buf[..len]))
    })
}

pub fn current() -> &'static Lang {
    let i = match CHOICE.load(Ordering::Relaxed) {
        AUTO => windows_language(),
        i => i,
    };
    &LANGS[i]
}

pub fn tr(key: usize) -> &'static str {
    current().text[key]
}

pub fn fill(key: usize, args: &[&dyn std::fmt::Display]) -> String {
    let mut out = String::new();
    let mut args = args.iter();
    for (i, part) in tr(key).split("{}").enumerate() {
        if i > 0 {
            if let Some(a) = args.next() {
                out += &a.to_string();
            }
        }
        out += part;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn english_comes_first() {
        assert_eq!(LANGS[0].code, "en");
        assert!(find("RU").is_some());
    }

    #[test]
    fn windows_locale_picks_closest() {
        let ru = find("ru").unwrap();
        assert_eq!(for_locale("ru-RU"), ru);
        assert_eq!(for_locale("ru"), ru);
        assert_eq!(for_locale("en-US"), 0);
        assert_eq!(for_locale("xx-Yyyy-ZZ"), 0);
        assert_eq!(for_locale(""), 0);
    }

    #[test]
    fn holes_are_filled() {
        set("en");
        assert_eq!(fill(t::EVERY_SECONDS, &[&0.5]), "Every 0.5 s");
        assert_eq!(fill(t::INSTALLED_BY, &[&"winget", &"cmd"]).matches("winget").count(), 1);
        set("");
    }
}
