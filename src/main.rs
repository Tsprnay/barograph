//! Barograph: Task Manager style performance graphs (CPU, memory, disk,
//! network, GPU) drawn right on the Windows taskbar or in the menu bar of macOS.

#![windows_subsystem = "windows"]

mod apps;
mod drives;
mod lang;
mod metrics;
mod render;
mod settings;
mod util;
mod view;

#[cfg(windows)]
mod app;
#[cfg(windows)]
mod autostart;
#[cfg(windows)]
mod counters;
#[cfg(windows)]
mod explorer;
#[cfg(windows)]
mod gdi;
#[cfg(windows)]
mod monitors;
#[cfg(windows)]
mod package;
#[cfg(windows)]
mod placement;
#[cfg(windows)]
mod protocol;
#[cfg(windows)]
mod store;
#[cfg(windows)]
mod updater;

#[cfg(target_os = "macos")]
mod mac;
#[cfg(target_os = "macos")]
use mac::store;

#[cfg(target_os = "macos")]
fn main() {
    mac::run();
}

#[cfg(windows)]
fn main() {
    use windows_sys::Win32::Foundation::{CloseHandle, ERROR_ALREADY_EXISTS, GetLastError, WAIT_ABANDONED, WAIT_OBJECT_0};
    use windows_sys::Win32::System::Threading::{CreateMutexW, WaitForSingleObject};

    let has = |arg: &str| std::env::args().any(|a| a == arg);
    if has(updater::ARG_CHECK) {
        return;
    }
    // One copy only: a second strip would just fight the first for space.
    let name = util::wide("Local\\Barograph.SingleInstance");
    let mutex = unsafe { CreateMutexW(std::ptr::null(), 1, name.as_ptr()) };
    let exists = unsafe { GetLastError() } == ERROR_ALREADY_EXISTS;
    if mutex.is_null() {
        return;
    }
    // After an update the old version is still on its way out.
    let takes_over = || has(updater::ARG_UPDATED) && matches!(unsafe { WaitForSingleObject(mutex, 60_000) }, WAIT_OBJECT_0 | WAIT_ABANDONED);
    if exists && !takes_over() {
        return;
    }
    updater::clean_up();
    autostart::prepare();
    app::run(has(updater::ARG_STARTUP));
    unsafe { CloseHandle(mutex) };
}
