//! Updates the app from its GitHub releases.
//!
//! Looks for a new version once, shortly after Windows starts the app, and when asked from
//! the menu, each time on a thread that then ends. The new exe is downloaded next to the running one, compared with the checksum GitHub gives for
//! it and started once as a trial. Then the two change places (Windows lets a running exe
//! be renamed, not overwritten) and the app restarts.
//!
//! Only builds made by the release workflows update themselves, so a local build is never
//! replaced while working on it.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use crate::lang::tr;
use crate::settings::{self, Updates};
use crate::util::wide;
use windows::Data::Json::JsonArray;
use windows::core::HSTRING;
use windows_sys::Win32::Networking::WinHttp::*;
use windows_sys::Win32::Security::Cryptography::{BCRYPT_SHA256_ALG_HANDLE, BCryptHash};
use windows_sys::Win32::UI::WindowsAndMessaging::*;

const API_HOST: &str = "api.github.com";
const API_PATH: &str = "/repos/Tsprnay/barograph/releases?per_page=30";
const DOWNLOAD_HOST: &str = "github.com";
const DOWNLOAD_PATH: &str = "/Tsprnay/barograph/releases/download/";
const ASSET: &str = "Barograph.exe";

/// The exe is under 1 MB; far more than that is not ours.
const MAX_BYTES: usize = 32 << 20;
/// Pauses before each attempt: right after sign-in the network may not be up yet.
const ATTEMPTS: [u64; 4] = [20, 40, 120, 600];

/// Started by Windows at sign-in.
pub const ARG_STARTUP: &str = "--startup";
/// Started by the old version, which is about to exit.
pub const ARG_UPDATED: &str = "--updated";
/// Only checks that the exe runs on this computer, then exits.
pub const ARG_CHECK: &str = "--check";

/// Fields in order of weight: a release is newer than its own test builds.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
struct Version {
    number: [u32; 3],
    release: bool,
    build: u32,
}

impl std::fmt::Display for Version {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        let [a, b, c] = self.number;
        write!(f, "{a}.{b}.{c}")?;
        if self.release { Ok(()) } else { write!(f, "-dev.{}", self.build) }
    }
}

/// "0.2.0", "0.2.0-dev.7", with or without a leading "v".
fn version(s: &str) -> Option<Version> {
    let s = s.strip_prefix('v').unwrap_or(s);
    let (number, build) = match s.split_once("-dev.") {
        Some((n, b)) => (n, Some(b.parse().ok()?)),
        None => (s, None),
    };
    let parts: Vec<u32> = number.split('.').map(|p| p.parse().ok()).collect::<Option<_>>()?;
    Some(Version { number: parts.try_into().ok()?, release: build.is_none(), build: build.unwrap_or(0) })
}

#[derive(Debug, PartialEq)]
struct Release {
    version: Version,
    /// Path on DOWNLOAD_HOST.
    path: String,
    sha256: String,
}

/// Reads GitHub's list of releases, leaving out those that cannot be installed.
fn parse(json: &str) -> windows::core::Result<Vec<Release>> {
    let mut out = Vec::new();
    for value in JsonArray::Parse(&HSTRING::from(json))? {
        let r = value.GetObject()?;
        let Some(version) = version(&r.GetNamedString(&"tag_name".into())?.to_string()) else { continue };
        // A release marked as a pre-release by hand is no release.
        if version.release && r.GetNamedBoolean(&"prerelease".into())? {
            continue;
        }
        for value in r.GetNamedArray(&"assets".into())? {
            let a = value.GetObject()?;
            if a.GetNamedString(&"name".into())? != ASSET {
                continue;
            }
            // A file without a checksum is skipped rather than trusted.
            let digest = a.GetNamedString(&"digest".into()).unwrap_or_default().to_string();
            let url = a.GetNamedString(&"browser_download_url".into())?.to_string();
            let path = url.strip_prefix("https://").and_then(|u| u.strip_prefix(DOWNLOAD_HOST));
            if let (Some(sha), Some(path)) = (digest.strip_prefix("sha256:"), path)
                && path.starts_with(DOWNLOAD_PATH)
            {
                out.push(Release { version, path: path.to_string(), sha256: sha.to_ascii_lowercase() });
            }
        }
    }
    Ok(out)
}

fn newest(list: Vec<Release>, current: Version, channel: Updates) -> Option<Release> {
    list.into_iter()
        .filter(|r| r.version > current)
        .filter(|r| match channel {
            Updates::Off => false,
            Updates::Releases => r.version.release,
            Updates::WithTests => true,
        })
        .max_by_key(|r| r.version)
}

/// Whether this build came from the release workflows.
pub fn official() -> bool {
    env!("APP_OFFICIAL") == "yes"
}

static BUSY: AtomicBool = AtomicBool::new(false);

/// Held while checking: two checks could not both replace the exe.
struct Turn;

impl Turn {
    fn take() -> Option<Turn> {
        (!BUSY.swap(true, Ordering::SeqCst)).then_some(Turn)
    }
}

impl Drop for Turn {
    fn drop(&mut self) {
        BUSY.store(false, Ordering::SeqCst);
    }
}

fn in_background(work: impl FnOnce() + Send + 'static) {
    if official() {
        let _ = std::thread::Builder::new().name("updater".into()).spawn(work);
    }
}

/// The check at startup; `quit` is posted to `host` as a command once the new version
/// waits.
pub fn start(host: isize, quit: u32) {
    in_background(move || {
        for pause in ATTEMPTS {
            std::thread::sleep(Duration::from_secs(pause));
            // The user is already checking from the menu.
            let Some(_turn) = Turn::take() else { return };
            // Read late, so a choice made meanwhile counts.
            let channel = settings::updates();
            if channel == Updates::Off {
                return;
            }
            match look(channel) {
                Ok(None) => return,
                Ok(Some(new)) => {
                    if let Some(exe) = download(&new) {
                        if install(&exe) {
                            restart(host, quit);
                        }
                        return;
                    }
                }
                Err(NoAnswer) => {}
            }
        }
    });
}

/// The check from the menu: says what it found and asks before installing.
pub fn check_now(host: isize, quit: u32) {
    in_background(move || {
        // Otherwise a question or an answer is on the screen already.
        let Some(_turn) = Turn::take() else { return };
        // Switched-off automatic updates do not forbid asking for one.
        let channel = match settings::updates() {
            Updates::Off => Updates::Releases,
            c => c,
        };
        let new = match look(channel) {
            Ok(Some(new)) => new,
            Ok(None) => {
                let text = tr("You have the latest version", "У вас последняя версия");
                message(&format!("{text}: {}", env!("APP_VERSION")), MB_ICONINFORMATION);
                return;
            }
            Err(NoAnswer) => {
                message(tr("Could not reach GitHub. Try again later.", "Не удалось связаться с GitHub. Попробуйте позже."), MB_ICONWARNING);
                return;
            }
        };
        let (found, ask) = (tr("New version", "Новая версия"), tr("Install it? Barograph will restart.", "Установить? Barograph перезапустится."));
        if message(&format!("{found}: {}\n\n{ask}", new.version), MB_ICONQUESTION | MB_YESNO) != IDYES {
            return;
        }
        if download(&new).is_some_and(|exe| install(&exe)) {
            restart(host, quit);
        }
        message(tr("The update could not be installed.", "Не удалось установить обновление."), MB_ICONWARNING);
    });
}

fn message(text: &str, kind: MESSAGEBOX_STYLE) -> MESSAGEBOX_RESULT {
    let flags = kind | MB_SETFOREGROUND | MB_TOPMOST;
    unsafe { MessageBoxW(std::ptr::null_mut(), wide(text).as_ptr(), wide("Barograph").as_ptr(), flags) }
}

struct NoAnswer;

/// The version to install, None if this one is the newest.
fn look(channel: Updates) -> Result<Option<Release>, NoAnswer> {
    let current = version(env!("APP_VERSION")).ok_or(NoAnswer)?;
    let json = get(API_HOST, API_PATH).and_then(|b| String::from_utf8(b).ok()).ok_or(NoAnswer)?;
    Ok(newest(parse(&json).map_err(|_| NoAnswer)?, current, channel))
}

fn download(r: &Release) -> Option<Vec<u8>> {
    get(DOWNLOAD_HOST, &r.path).filter(|exe| sha256(exe) == r.sha256)
}

/// Makes the app exit, so that the new version waiting for it goes on.
fn restart(host: isize, quit: u32) -> ! {
    loop {
        // Again and again, in case the window is busy; the process ends under us.
        unsafe { PostMessageW(host as _, WM_COMMAND, quit as usize, 0) };
        std::thread::sleep(Duration::from_secs(1));
    }
}

/// Puts the new exe in place of the running one and starts it; undone if that fails.
fn install(exe: &[u8]) -> bool {
    let Ok(me) = std::env::current_exe() else { return false };
    let (new, old) = (me.with_extension("new.exe"), old_exe(&me));
    if std::fs::write(&new, exe).is_err() || !runs(&new) {
        let _ = std::fs::remove_file(&new);
        return false;
    }
    let _ = std::fs::remove_file(&old);
    if std::fs::rename(&me, &old).is_err() {
        let _ = std::fs::remove_file(&new);
        return false;
    }
    if std::fs::rename(&new, &me).is_ok() && Command::new(&me).arg(ARG_UPDATED).spawn().is_ok() {
        return true;
    }
    let _ = std::fs::remove_file(&me);
    let _ = std::fs::rename(&old, &me);
    let _ = std::fs::remove_file(&new);
    false
}

/// A trial start: a blocked or broken exe must not replace a working one.
fn runs(exe: &Path) -> bool {
    let Ok(mut child) = Command::new(exe).arg(ARG_CHECK).spawn() else { return false };
    let started = Instant::now();
    while started.elapsed() < Duration::from_secs(30) {
        match child.try_wait() {
            Ok(Some(status)) => return status.success(),
            Ok(None) => std::thread::sleep(Duration::from_millis(100)),
            Err(_) => break,
        }
    }
    let _ = child.kill();
    let _ = child.wait();
    false
}

fn old_exe(me: &Path) -> PathBuf {
    me.with_extension("old.exe")
}

/// Removes the version replaced by the last update.
pub fn clean_up() {
    if let Ok(me) = std::env::current_exe() {
        let _ = std::fs::remove_file(old_exe(&me));
    }
}

fn sha256(data: &[u8]) -> String {
    let mut hash = [0u8; 32];
    let r = unsafe {
        BCryptHash(BCRYPT_SHA256_ALG_HANDLE, std::ptr::null(), 0, data.as_ptr(), data.len() as u32, hash.as_mut_ptr(), 32)
    };
    // An empty string never equals a checksum.
    if r == 0 { hash.iter().map(|b| format!("{b:02x}")).collect() } else { String::new() }
}

struct Handle(*mut core::ffi::c_void);

impl Handle {
    fn new(h: *mut core::ffi::c_void) -> Option<Handle> {
        (!h.is_null()).then_some(Handle(h))
    }
}

impl Drop for Handle {
    fn drop(&mut self) {
        unsafe { WinHttpCloseHandle(self.0) };
    }
}

/// Downloads over HTTPS; None unless the whole answer arrived with status 200.
fn get(host: &str, path: &str) -> Option<Vec<u8>> {
    use std::ptr::{null, null_mut};
    unsafe {
        let agent = wide(concat!("Barograph/", env!("APP_VERSION")));
        let session = Handle::new(WinHttpOpen(agent.as_ptr(), WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY, null(), null(), 0))?;
        WinHttpSetTimeouts(session.0, 15_000, 15_000, 30_000, 30_000);
        let connection = Handle::new(WinHttpConnect(session.0, wide(host).as_ptr(), 443, 0))?;
        let request = Handle::new(WinHttpOpenRequest(
            connection.0,
            wide("GET").as_ptr(),
            wide(path).as_ptr(),
            null(),
            null(),
            null(),
            WINHTTP_FLAG_SECURE,
        ))?;
        if WinHttpSendRequest(request.0, null(), 0, null(), 0, 0, 0) == 0 || WinHttpReceiveResponse(request.0, null_mut()) == 0 {
            return None;
        }
        let (mut status, mut size) = (0u32, 4u32);
        let what = WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER;
        if WinHttpQueryHeaders(request.0, what, null(), &mut status as *mut u32 as *mut _, &mut size, null_mut()) == 0 || status != 200 {
            return None;
        }
        let mut out = Vec::new();
        let mut buf = vec![0u8; 64 << 10];
        loop {
            let mut n = 0u32;
            if WinHttpReadData(request.0, buf.as_mut_ptr() as *mut _, buf.len() as u32, &mut n) == 0 {
                return None;
            }
            if n == 0 {
                return Some(out);
            }
            out.extend_from_slice(&buf[..n as usize]);
            if out.len() > MAX_BYTES {
                return None;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn v(s: &str) -> Version {
        version(s).unwrap()
    }

    #[test]
    fn versions_are_ordered() {
        let order = ["0.1.0", "0.1.1-dev.2", "0.1.1-dev.10", "0.1.1", "0.2.0-dev.1", "0.2.0", "0.10.0", "1.0.0"];
        for w in order.windows(2) {
            assert!(v(w[0]) < v(w[1]), "{} < {}", w[0], w[1]);
            assert_eq!(v(w[0]).to_string(), w[0]);
        }
        assert_eq!(v("v0.2.0"), v("0.2.0"));
        for bad in ["", "v", "1.2", "1.2.3.4", "1.2.x", "1.2.3-beta", "1.2.3-dev.x", "nightly"] {
            assert_eq!(version(bad), None, "{bad}");
        }
    }

    fn release(s: &str) -> Release {
        Release { version: v(s), path: s.into(), sha256: String::new() }
    }

    #[test]
    fn channel_decides() {
        let pick = |current: &str, channel| {
            let list = ["0.2.1-dev.9", "0.2.0", "0.1.0", "0.2.1-dev.10"].map(release).into();
            newest(list, v(current), channel).map(|r| r.path)
        };
        assert_eq!(pick("0.1.0", Updates::Releases).as_deref(), Some("0.2.0"));
        assert_eq!(pick("0.1.0", Updates::WithTests).as_deref(), Some("0.2.1-dev.10"));
        assert_eq!(pick("0.1.0", Updates::Off), None);
        // Never back to something older.
        assert_eq!(pick("0.2.1-dev.3", Updates::Releases), None);
        assert_eq!(pick("0.2.1", Updates::WithTests), None);
    }

    #[test]
    fn reads_github_answer() {
        let one = |tag: &str, pre: bool, name: &str, digest: &str, url: &str| {
            format!(r#"{{"tag_name":"{tag}","prerelease":{pre},"assets":[{{"name":"{name}","digest":{digest},"browser_download_url":"{url}"}}]}}"#)
        };
        let good = "https://github.com/Tsprnay/barograph/releases/download/v0.2.0/Barograph.exe";
        let json = format!(
            "[{}]",
            [
                one("v0.2.0", false, ASSET, r#""sha256:ABCD""#, good),
                one("v0.3.0", true, ASSET, r#""sha256:ab""#, good),
                one("v0.4.0", false, ASSET, "null", good),
                one("v0.5.0", false, "other.zip", r#""sha256:ab""#, good),
                one("v0.6.0", false, ASSET, r#""sha256:ab""#, "https://example.com/Barograph.exe"),
                one("latest", false, ASSET, r#""sha256:ab""#, good),
            ]
            .join(",")
        );
        let path = "/Tsprnay/barograph/releases/download/v0.2.0/Barograph.exe".to_string();
        assert_eq!(parse(&json).unwrap(), [Release { version: v("0.2.0"), path, sha256: "abcd".into() }]);
        assert!(parse("{}").is_err());
        assert!(parse("<html>").is_err());
    }

    #[test]
    fn known_checksum() {
        assert_eq!(sha256(b"abc"), "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad");
    }
}
