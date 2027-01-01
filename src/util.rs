use crate::lang::{t, tr};
#[cfg(windows)]
use windows_sys::Win32::System::LibraryLoader::GetModuleFileNameW;

#[cfg(windows)]
pub fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

#[cfg(windows)]
pub fn exe_path() -> String {
    let mut buf = vec![0u16; 1024];
    let n = unsafe { GetModuleFileNameW(std::ptr::null_mut(), buf.as_mut_ptr(), buf.len() as u32) };
    String::from_utf16_lossy(&buf[..n as usize])
}

/// Network/disk rate: "0.0 KB/s", "8.4 MB/s", "120 Mbps".
pub fn rate(bytes_per_sec: f64, bits: bool) -> String {
    let (v, units): (f64, [&str; 3]) = if bits {
        (bytes_per_sec * 8.0, [tr(t::KBPS), tr(t::MBPS), tr(t::GBPS)])
    } else {
        (bytes_per_sec, [tr(t::KB_PER_S), tr(t::MB_PER_S), tr(t::GB_PER_S)])
    };
    // Starts at K even for tiny rates, so the width stays steady.
    let mut v = v / 1000.0;
    let mut i = 0;
    while v >= 999.5 && i < 2 {
        v /= 1000.0;
        i += 1;
    }
    format!("{} {}", num3(v), units[i])
}

/// Three significant digits at most: 0.4, 8.4, 84, 840.
pub fn num3(v: f64) -> String {
    if v < 9.95 {
        format!("{:.1}", v)
    } else {
        format!("{:.0}", v)
    }
}

/// "312 MB", "1.4 GB"
pub fn memory(bytes: u64) -> String {
    let mb = bytes as f64 / (1u64 << 20) as f64;
    if mb >= 999.5 { gb(bytes) } else { format!("{mb:.0} {}", tr(t::MB)) }
}

pub fn gb(bytes: u64) -> String {
    format!("{:.1} {}", bytes as f64 / (1u64 << 30) as f64, tr(t::GB))
}

/// An amount of traffic.
pub fn bytes(b: u64) -> String {
    let v = b as f64;
    if v >= 1e9 {
        format!("{:.2} {}", v / 1e9, tr(t::GB))
    } else if v >= 1e6 {
        format!("{:.1} {}", v / 1e6, tr(t::MB))
    } else {
        format!("{:.0} {}", v / 1e3, tr(t::KB))
    }
}
