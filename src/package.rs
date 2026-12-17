//! Copies installed by winget or Scoop are updated by them, not by the app.

use std::path::Path;
use std::sync::OnceLock;

const SCOOP_APP: &str = "barograph";
const WINGET_FOLDER: &str = "tsprnay.barograph_";

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Manager {
    Winget,
    Scoop,
}

impl Manager {
    pub fn name(self) -> &'static str {
        match self {
            Manager::Winget => "winget",
            Manager::Scoop => "Scoop",
        }
    }

    pub fn command(self) -> &'static str {
        match self {
            Manager::Winget => "winget upgrade Tsprnay.Barograph",
            Manager::Scoop => "scoop update barograph",
        }
    }
}

pub fn manager() -> Option<Manager> {
    static CACHE: OnceLock<Option<Manager>> = OnceLock::new();
    *CACHE.get_or_init(|| std::env::current_exe().ok().and_then(|me| detect(&me, |p| p.exists())))
}

fn name_of(p: Option<&Path>) -> String {
    p.and_then(|p| p.file_name()).map(|n| n.to_string_lossy().to_lowercase()).unwrap_or_default()
}

fn detect(exe: &Path, exists: impl Fn(&Path) -> bool) -> Option<Manager> {
    let dir = exe.parent()?;
    let path = exe.to_string_lossy().to_lowercase();
    if name_of(Some(dir)).starts_with(WINGET_FOLDER) || path.contains(r"\microsoft\winget\") {
        return Some(Manager::Winget);
    }
    let scoop = name_of(dir.parent()) == SCOOP_APP && exists(&dir.join("manifest.json")) && exists(&dir.join("install.json"));
    scoop.then_some(Manager::Scoop)
}

/// Scoop removes old version folders; "current" stays.
pub fn lasting_path(exe: &str) -> String {
    if manager() == Some(Manager::Scoop) { scoop_current(exe) } else { exe.to_string() }
}

fn scoop_current(exe: &str) -> String {
    let p = Path::new(exe);
    match (p.parent().and_then(|d| d.parent()), p.file_name()) {
        (Some(app), Some(file)) => app.join("current").join(file).to_string_lossy().into_owned(),
        _ => exe.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_the_manager() {
        let none = |_: &Path| false;
        let all = |_: &Path| true;
        let winget = r"C:\Users\a\AppData\Local\Microsoft\WinGet\Packages\Tsprnay.Barograph_Microsoft.Winget.Source_8wekyb3d8bbwe\Barograph.exe";
        assert_eq!(detect(Path::new(winget), none), Some(Manager::Winget));
        assert_eq!(detect(Path::new(r"C:\Users\a\AppData\Local\Microsoft\WinGet\Links\barograph.exe"), none), Some(Manager::Winget));
        assert_eq!(detect(Path::new(r"D:\Portable\Tsprnay.Barograph_Microsoft.Winget.Source_8wekyb3d8bbwe\Barograph.exe"), none), Some(Manager::Winget));
        assert_eq!(detect(Path::new(r"C:\Users\a\scoop\apps\barograph\current\Barograph.exe"), all), Some(Manager::Scoop));
        assert_eq!(detect(Path::new(r"D:\Tools\apps\barograph\0.3.0\Barograph.exe"), all), Some(Manager::Scoop));
        assert_eq!(detect(Path::new(r"C:\Users\a\scoop\apps\barograph\current\Barograph.exe"), none), None);
        assert_eq!(detect(Path::new(r"C:\Users\a\AppData\Local\Programs\Barograph\Barograph.exe"), all), None);
        assert_eq!(detect(Path::new(r"C:\Users\a\Downloads\Barograph.exe"), all), None);
    }

    #[test]
    fn scoop_path_outlives_updates() {
        let current = r"C:\Users\a\scoop\apps\barograph\current\Barograph.exe";
        assert_eq!(scoop_current(r"C:\Users\a\scoop\apps\barograph\0.3.0\Barograph.exe"), current);
        assert_eq!(scoop_current(current), current);
    }
}
