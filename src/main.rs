//! Barograph: Task Manager style performance graphs (CPU, memory, disk,
//! network, GPU) drawn right on the Windows taskbar.

#![windows_subsystem = "windows"]

mod app;
mod explorer;
mod lang;
mod metrics;
mod monitors;
mod placement;
mod render;
mod settings;
mod util;

use windows_sys::Win32::Foundation::{CloseHandle, ERROR_ALREADY_EXISTS, GetLastError};
use windows_sys::Win32::System::Threading::CreateMutexW;

fn main() {
    // One copy only: a second strip would just fight the first for space.
    let name = util::wide("Local\\Barograph.SingleInstance");
    let mutex = unsafe { CreateMutexW(std::ptr::null(), 1, name.as_ptr()) };
    if mutex.is_null() || unsafe { GetLastError() } == ERROR_ALREADY_EXISTS {
        return;
    }
    app::run();
    unsafe { CloseHandle(mutex) };
}
