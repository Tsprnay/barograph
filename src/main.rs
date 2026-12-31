//! Barograph: Task Manager style performance graphs (CPU, memory, disk,
//! network, GPU) drawn right on the Windows taskbar.

#![windows_subsystem = "windows"]

mod app;
mod apps;
mod drives;
mod explorer;
mod lang;
mod metrics;
mod monitors;
mod package;
mod placement;
mod protocol;
mod render;
mod settings;
mod updater;
mod util;

use windows_sys::Win32::Foundation::{CloseHandle, ERROR_ALREADY_EXISTS, GetLastError, WAIT_ABANDONED, WAIT_OBJECT_0};
use windows_sys::Win32::System::Threading::{CreateMutexW, WaitForSingleObject};

fn main() {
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
    settings::prepare_autostart();
    app::run(has(updater::ARG_STARTUP));
    unsafe { CloseHandle(mutex) };
}
