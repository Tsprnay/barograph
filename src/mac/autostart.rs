//! Starts Barograph at login through a launch agent of the user.

use std::path::{Path, PathBuf};

const LABEL: &str = "io.github.tsprnay.barograph";

fn agent() -> Option<PathBuf> {
    Some(PathBuf::from(std::env::var_os("HOME")?).join("Library/LaunchAgents").join(format!("{LABEL}.plist")))
}

pub fn enabled() -> bool {
    agent().is_some_and(|p| p.exists())
}

/// macOS starts an app that was downloaded and never moved from a place that changes every
/// time, so there is nothing to put into the agent yet.
pub fn possible() -> bool {
    std::env::current_exe().is_ok_and(|p| !p.to_string_lossy().contains("/AppTranslocation/"))
}

pub fn set(on: bool) {
    let Some(path) = agent() else { return };
    if !on {
        let _ = std::fs::remove_file(path);
        return;
    }
    let Ok(exe) = std::env::current_exe() else { return };
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let _ = std::fs::write(path, plist(&exe));
}

/// The entry follows an app that was moved.
pub fn repair() {
    if enabled() && possible() {
        set(true);
    }
}

fn plist(exe: &Path) -> String {
    let exe = exe.to_string_lossy().replace('&', "&amp;").replace('<', "&lt;");
    format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>Label</key>
    <string>{LABEL}</string>
    <key>ProgramArguments</key>
    <array>
        <string>{exe}</string>
    </array>
    <key>RunAtLoad</key>
    <true/>
    <key>ProcessType</key>
    <string>Interactive</string>
</dict>
</plist>
"#
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paths_are_escaped() {
        assert!(plist(Path::new("/Apps/A & B.app/x")).contains("<string>/Apps/A &amp; B.app/x</string>"));
    }
}
