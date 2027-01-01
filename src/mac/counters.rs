//! The system counters of macOS, read by metrics.rs on its worker thread. None of them
//! needs special rights.

use std::ffi::{CStr, c_char, c_void};
use std::time::Instant;

use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2_foundation::{NSDictionary, NSNumber, NSString, ns_string};

use crate::metrics::Sample;

// The mach functions are marked as deprecated in favour of another crate.
#[allow(deprecated)]
fn host() -> libc::mach_port_t {
    use std::sync::OnceLock;
    // Every call adds a reference to the port, so one is enough.
    static HOST: OnceLock<libc::mach_port_t> = OnceLock::new();
    *HOST.get_or_init(|| unsafe { libc::mach_host_self() })
}

fn sysctl<T: Default>(name: &CStr) -> T {
    let mut v = T::default();
    let mut size = std::mem::size_of::<T>();
    unsafe { libc::sysctlbyname(name.as_ptr(), &mut v as *mut T as *mut c_void, &mut size, std::ptr::null_mut(), 0) };
    v
}

// ---------------------------------------------------------------- CPU / RAM

pub struct CpuCounter {
    prev: Option<[u32; 4]>,
}

impl CpuCounter {
    pub fn new() -> Self {
        let mut c = CpuCounter { prev: None };
        c.read();
        c
    }

    pub fn read(&mut self) -> f32 {
        // User, system, idle and nice, added up over the cores.
        let mut now = [0u32; 4];
        let mut count = now.len() as u32;
        if unsafe { libc::host_statistics(host(), libc::HOST_CPU_LOAD_INFO, now.as_mut_ptr() as *mut _, &mut count) } != 0 {
            return 0.0;
        }
        let Some(prev) = self.prev.replace(now) else { return 0.0 };
        let spent: Vec<u64> = now.iter().zip(prev).map(|(n, p)| n.wrapping_sub(p) as u64).collect();
        let total: u64 = spent.iter().sum();
        if total == 0 { 0.0 } else { (total - spent[libc::CPU_STATE_IDLE as usize]) as f32 / total as f32 }
    }
}

/// "Memory Used" of Activity Monitor: apps, wired and compressed.
pub fn read_memory(s: &mut Sample) {
    let mut v: libc::vm_statistics64 = unsafe { std::mem::zeroed() };
    let mut count = (std::mem::size_of_val(&v) / 4) as u32;
    let r = unsafe { libc::host_statistics64(host(), libc::HOST_VM_INFO64, &mut v as *mut _ as *mut _, &mut count) };
    let total: u64 = sysctl(c"hw.memsize");
    if r != 0 || total == 0 {
        return;
    }
    let apps = (v.internal_page_count as u64).saturating_sub(v.purgeable_count as u64);
    let page = unsafe { libc::sysconf(libc::_SC_PAGESIZE) } as u64;
    s.mem_total = total;
    s.mem_used = ((apps + v.wire_count as u64 + v.compressor_page_count as u64) * page).min(total);
    s.mem = s.mem_used as f32 / total as f32;
}

// ---------------------------------------------------------------- Network

pub struct NetCounter {
    /// Bytes received and sent by interface number.
    prev: Vec<(u16, u64, u64)>,
    read: Instant,
}

impl NetCounter {
    pub fn new() -> Self {
        NetCounter { prev: interfaces(), read: Instant::now() }
    }

    /// (rx/s, tx/s, rx delta, tx delta)
    pub fn read(&mut self) -> (f64, f64, u64, u64) {
        let now = interfaces();
        let (mut drx, mut dtx) = (0, 0);
        for (i, rx, tx) in &now {
            if let Some(p) = self.prev.iter().find(|p| p.0 == *i) {
                // Counters start over when an adapter is reset: that reading counts as zero.
                drx += rx.saturating_sub(p.1);
                dtx += tx.saturating_sub(p.2);
            }
        }
        self.prev = now;
        let dt = self.read.elapsed().as_secs_f64().max(0.001);
        self.read = Instant::now();
        (drx as f64 / dt, dtx as f64 / dt, drx, dtx)
    }
}

/// Ethernet and Wi-Fi. VPN tunnels and bridges are skipped: they repeat traffic that
/// these already count.
fn interfaces() -> Vec<(u16, u64, u64)> {
    let mut mib = [libc::CTL_NET, libc::PF_ROUTE, 0, 0, libc::NET_RT_IFLIST2, 0];
    let mut list = |buf: *mut c_void, size: &mut usize| unsafe {
        libc::sysctl(mib.as_mut_ptr(), mib.len() as u32, buf, size, std::ptr::null_mut(), 0) == 0
    };
    let mut size = 0;
    if !list(std::ptr::null_mut(), &mut size) {
        return Vec::new();
    }
    size += 4096; // for an interface that comes up in between
    let mut buf = vec![0u8; size];
    if !list(buf.as_mut_ptr() as *mut c_void, &mut size) {
        return Vec::new();
    }
    let mut out = Vec::new();
    let mut at = 0;
    // Every message starts with its length, a version and its type.
    while at + 4 <= size {
        let len = u16::from_ne_bytes([buf[at], buf[at + 1]]) as usize;
        if len < 4 || at + len > size {
            break;
        }
        if buf[at + 3] as i32 == libc::RTM_IFINFO2 && len >= std::mem::size_of::<libc::if_msghdr2>() {
            let m = unsafe { std::ptr::read_unaligned(buf.as_ptr().add(at) as *const libc::if_msghdr2) };
            let mut name = [0 as c_char; libc::IF_NAMESIZE];
            let named = unsafe { !libc::if_indextoname(m.ifm_index as u32, name.as_mut_ptr()).is_null() };
            if named && unsafe { CStr::from_ptr(name.as_ptr()) }.to_bytes().starts_with(b"en") {
                out.push((m.ifm_index, m.ifm_data.ifi_ibytes, m.ifm_data.ifi_obytes));
            }
        }
        at += len;
    }
    out
}

// ---------------------------------------------------------------- Disk / GPU (IOKit)

#[link(name = "IOKit", kind = "framework")]
unsafe extern "C" {
    fn IOServiceMatching(class: *const c_char) -> *mut c_void;
    fn IOServiceGetMatchingServices(port: u32, matching: *mut c_void, found: *mut u32) -> i32;
    fn IOIteratorNext(iterator: u32) -> u32;
    fn IORegistryEntryCreateCFProperty(entry: u32, key: *const c_void, allocator: *const c_void, options: u32) -> *mut c_void;
    fn IOObjectRelease(object: u32) -> i32;
}

/// A property, itself a table, of every driver of a class.
fn drivers(class: &CStr, property: &NSString) -> Vec<Retained<NSDictionary<NSString, AnyObject>>> {
    let mut out = Vec::new();
    unsafe {
        let mut found = 0;
        // Takes over the matching dictionary.
        if IOServiceGetMatchingServices(0, IOServiceMatching(class.as_ptr()), &mut found) != 0 {
            return out;
        }
        loop {
            let driver = IOIteratorNext(found);
            if driver == 0 {
                break;
            }
            // NSString and CFString are the same thing, as are the dictionaries.
            let key = property as *const NSString as *const c_void;
            let value = IORegistryEntryCreateCFProperty(driver, key, std::ptr::null(), 0);
            if let Some(v) = Retained::from_raw(value as *mut AnyObject)
                && let Ok(d) = v.downcast::<NSDictionary>()
            {
                out.push(Retained::cast_unchecked(d));
            }
            IOObjectRelease(driver);
        }
        IOObjectRelease(found);
    }
    out
}

fn number(d: &NSDictionary<NSString, AnyObject>, key: &NSString) -> Option<u64> {
    d.objectForKey(key)?.downcast::<NSNumber>().ok().map(|n| n.as_u64())
}

pub struct Disk {
    /// For Windows: every disk on its own as well.
    pub each: bool,
    prev: (u64, u64),
    read: Instant,
}

impl Disk {
    pub fn new(each: bool) -> Option<Disk> {
        Some(Disk { each, prev: Self::totals(), read: Instant::now() })
    }

    /// Bytes read and written since the disks were connected.
    fn totals() -> (u64, u64) {
        let all = drivers(c"IOBlockStorageDriver", ns_string!("Statistics"));
        let sum = |key: &NSString| all.iter().filter_map(|d| number(d, key)).sum();
        (sum(ns_string!("Bytes (Read)")), sum(ns_string!("Bytes (Write)")))
    }

    pub fn read(&mut self, s: &mut Sample) {
        let now = Self::totals();
        let dt = self.read.elapsed().as_secs_f64().max(0.001);
        self.read = Instant::now();
        // An ejected disk takes its bytes along: that reading counts as zero.
        s.disk.read = now.0.saturating_sub(self.prev.0) as f64 / dt;
        s.disk.write = now.1.saturating_sub(self.prev.1) as f64 / dt;
        self.prev = now;
    }
}

pub struct Gpu {
    pub loads: Vec<(u32, String, f64)>,
}

impl Gpu {
    pub fn new() -> Option<Gpu> {
        Some(Gpu { loads: Vec::new() })
    }

    /// The busiest GPU.
    pub fn read(&mut self) -> Option<f32> {
        drivers(c"IOAccelerator", ns_string!("PerformanceStatistics"))
            .iter()
            .filter_map(|d| number(d, ns_string!("Device Utilization %")))
            .max()
            .map(|p| (p as f32 / 100.0).min(1.0))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn counters_give_sane_values() {
        let (mut cpu, mut net, mut disk) = (CpuCounter::new(), NetCounter::new(), Disk::new(false).unwrap());
        assert!(!net.prev.is_empty());
        assert!(disk.prev.0 > 0);
        let start = Instant::now();
        while start.elapsed().as_millis() < 300 {
            std::hint::spin_loop();
        }
        let mut s = Sample { cpu: cpu.read(), ..Default::default() };
        assert!(s.cpu > 0.0 && s.cpu <= 1.0, "{}", s.cpu);
        read_memory(&mut s);
        assert!(s.mem_total >= 1 << 30 && s.mem > 0.05 && s.mem <= 1.0, "{s:?}");
        disk.read(&mut s);
        assert!(s.disk.read >= 0.0 && s.disk.read < 1e11);
        assert!(net.read().0 < 1e11);
        assert!(Gpu::new().unwrap().read().is_none_or(|g| (0.0..=1.0).contains(&g)));
    }
}
