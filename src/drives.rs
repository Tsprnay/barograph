//! Drive letters of Windows, and which are on which physical disk, for the menu.

#[cfg(windows)]
use crate::util::wide;
#[cfg(windows)]
use windows_sys::Win32::Foundation::{CloseHandle, INVALID_HANDLE_VALUE};
#[cfg(windows)]
use windows_sys::Win32::Storage::FileSystem::*;
#[cfg(windows)]
use windows_sys::Win32::System::IO::DeviceIoControl;
#[cfg(windows)]
use windows_sys::Win32::System::Ioctl::{IOCTL_STORAGE_GET_DEVICE_NUMBER, STORAGE_DEVICE_NUMBER};

#[cfg(windows)]
const REMOVABLE: u32 = 2;
#[cfg(windows)]
const FIXED: u32 = 3;

/// "C:" for 2.
pub fn name(letter: u8) -> String {
    format!("{}:", (b'A' + letter) as char)
}

/// The letters in a mask, bit 0 being A.
pub fn letters(mask: u32) -> impl Iterator<Item = u8> {
    (0..26).filter(move |l| mask & 1 << l != 0)
}

/// The letters of each physical disk that has any, in the order of the first letter.
#[cfg(windows)]
pub fn list() -> Vec<u32> {
    let mut disks: Vec<(u32, u32)> = Vec::new();
    for l in letters(unsafe { GetLogicalDrives() }) {
        let Some(number) = disk_number(l) else { continue };
        match disks.iter_mut().find(|(n, _)| *n == number) {
            Some(d) => d.1 |= 1 << l,
            None => disks.push((number, 1 << l)),
        }
    }
    disks.into_iter().map(|d| d.1).collect()
}

#[cfg(windows)]
fn disk_number(letter: u8) -> Option<u32> {
    let name = name(letter);
    unsafe {
        if !matches!(GetDriveTypeW(wide(&format!("{name}\\")).as_ptr()), REMOVABLE | FIXED) {
            return None;
        }
        // Without any access rights: needs no administrator and wakes no sleeping disk.
        let volume = CreateFileW(
            wide(&format!(r"\\.\{name}")).as_ptr(),
            0,
            FILE_SHARE_READ | FILE_SHARE_WRITE,
            std::ptr::null(),
            OPEN_EXISTING,
            0,
            std::ptr::null_mut(),
        );
        if volume == INVALID_HANDLE_VALUE {
            return None;
        }
        let mut n: STORAGE_DEVICE_NUMBER = std::mem::zeroed();
        let mut got = 0;
        let ok = DeviceIoControl(
            volume,
            IOCTL_STORAGE_GET_DEVICE_NUMBER,
            std::ptr::null(),
            0,
            &mut n as *mut _ as *mut _,
            std::mem::size_of_val(&n) as u32,
            &mut got,
            std::ptr::null_mut(),
        );
        CloseHandle(volume);
        (ok != 0).then_some(n.DeviceNumber)
    }
}
