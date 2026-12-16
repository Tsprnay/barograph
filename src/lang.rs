//! Interface language. By default Russian on a Russian Windows and English everywhere
//! else; the menu can force either one.

use std::sync::OnceLock;
use std::sync::atomic::{AtomicU32, Ordering};
use windows_sys::Win32::Globalization::GetUserDefaultUILanguage;

const LANG_RUSSIAN: u16 = 0x19;

// Values of the Language setting.
pub const AUTO: u32 = 0;
pub const ENGLISH: u32 = 1;
pub const RUSSIAN: u32 = 2;

static CHOICE: AtomicU32 = AtomicU32::new(AUTO);

pub fn set(choice: u32) {
    CHOICE.store(choice, Ordering::Relaxed);
}

/// The low ten bits of a language id are the language, the rest is the region.
fn is_russian(langid: u16) -> bool {
    langid & 0x3FF == LANG_RUSSIAN
}

fn windows_is_russian() -> bool {
    static CACHE: OnceLock<bool> = OnceLock::new();
    *CACHE.get_or_init(|| is_russian(unsafe { GetUserDefaultUILanguage() }))
}

fn use_russian(choice: u32, windows_russian: bool) -> bool {
    match choice {
        ENGLISH => false,
        RUSSIAN => true,
        _ => windows_russian,
    }
}

/// Picks the text for the current language.
pub fn tr(en: &'static str, ru: &'static str) -> &'static str {
    if use_russian(CHOICE.load(Ordering::Relaxed), windows_is_russian()) { ru } else { en }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn choice_overrides_windows() {
        for windows in [false, true] {
            assert!(!use_russian(ENGLISH, windows));
            assert!(use_russian(RUSSIAN, windows));
            assert_eq!(use_russian(AUTO, windows), windows);
        }
    }

    #[test]
    fn only_russian_is_russian() {
        assert!(is_russian(0x0419)); // ru-RU
        assert!(is_russian(0x0819)); // ru-MD
        assert!(!is_russian(0x0409)); // en-US
        assert!(!is_russian(0x0422)); // uk-UA
        assert!(!is_russian(0x0407)); // de-DE
    }
}
