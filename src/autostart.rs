//! The entry that starts Barograph with Windows.

use crate::lang::{t, tr};
use crate::settings::{KEY, Settings};
use crate::store;
use windows_sys::Win32::UI::WindowsAndMessaging::{IDYES, MB_ICONQUESTION, MB_YESNO};

const RUN_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
const RUN_VALUE: &str = "Barograph";

pub fn enabled() -> bool {
    entry().is_some()
}

fn entry() -> Option<String> {
    store::get_text(RUN_KEY, RUN_VALUE)
}

pub fn set(on: bool) {
    if on { store::set_text(RUN_KEY, RUN_VALUE, &command()) } else { store::delete(RUN_KEY, RUN_VALUE) }
}

fn command() -> String {
    format!("\"{}\" {}", my_path(), crate::updater::ARG_STARTUP)
}

fn my_path() -> String {
    crate::package::lasting_path(&crate::util::exe_path())
}

/// Runs at every start. The first one asks whether to start with Windows; later ones only
/// repair an entry that no longer works.
pub fn prepare() {
    let first_run = store::get(KEY, "Metrics").is_none();
    if first_run {
        Settings::load().save();
    }
    match entry() {
        Some(e) if needs_repair(&e, &my_path(), |p| std::path::Path::new(p).exists()) => set(true),
        None if first_run => ask(),
        _ => {}
    }
}

/// On its own thread, so the graphs are already there behind the question.
fn ask() {
    std::thread::spawn(|| {
        if crate::updater::message(tr(t::ASK_AUTOSTART), MB_ICONQUESTION | MB_YESNO) == IDYES {
            set(true);
        }
    });
}

/// True if the entry starts an exe that was moved away, or starts `me` without the
/// argument that tells a start with Windows (version 0.1 wrote it so).
fn needs_repair(entry: &str, me: &str, exists: impl Fn(&str) -> bool) -> bool {
    let Some((path, args)) = entry.strip_prefix('"').and_then(|e| e.split_once('"')) else { return false };
    if path.eq_ignore_ascii_case(me) { !args.contains(crate::updater::ARG_STARTUP) } else { !exists(path) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn autostart_repair() {
        let me = r"C:\Apps\Barograph.exe";
        let repair = |entry: &str| needs_repair(entry, me, |p| p == r"D:\Other\Barograph.exe");
        assert!(!repair(r#""C:\Apps\Barograph.exe" --startup"#));
        assert!(repair(r#""C:\Apps\Barograph.exe""#));
        // Moved here from the downloads folder.
        assert!(repair(r#""C:\Downloads\Barograph.exe" --startup"#));
        // Another copy that is still there keeps its entry.
        assert!(!repair(r#""D:\Other\Barograph.exe" --startup"#));
    }
}
