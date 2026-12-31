//! Samples system counters on a worker thread.
//!
//! The strip is a child of the taskbar, so its thread shares an input queue with
//! Explorer: anything slow on the UI thread would freeze the taskbar. All counter
//! reads (PDH can take tens of milliseconds) therefore happen here.
//!
//! Disk and GPU counters are by far the most expensive, so they are only open while
//! their graphs are shown.

use std::collections::VecDeque;
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use crate::apps::Apps;
use crate::settings::Metric;
use crate::util::wide;
use windows_sys::Win32::Foundation::FILETIME;
use windows_sys::Win32::NetworkManagement::IpHelper::*;
use windows_sys::Win32::NetworkManagement::Ndis::NET_LUID_LH;
use windows_sys::Win32::System::Performance::*;
use windows_sys::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
use windows_sys::Win32::System::Threading::GetSystemTimes;
use windows_sys::Win32::UI::WindowsAndMessaging::PostMessageW;

pub const CAPACITY: usize = 300;

/// PDH_FMT_NOCAP100: keep values above 100 (absent from windows-sys).
const PDH_FMT_NOCAP100_FLAG: u32 = 0x8000;

/// One physical disk.
#[derive(Clone, Copy, Default, Debug)]
pub struct Drive {
    /// Its drive letters, bit 0 being A.
    pub letters: u32,
    /// Active time, 0..1
    pub active: f32,
    pub read: f64,
    pub write: f64,
}

#[derive(Clone, Default, Debug)]
pub struct Sample {
    /// 0..1
    pub cpu: f32,
    /// 0..1
    pub mem: f32,
    pub mem_used: u64,
    pub mem_total: u64,
    /// All disks together.
    pub disk: Drive,
    pub drives: Arc<[Drive]>,
    /// Bytes per second.
    pub rx: f64,
    pub tx: f64,
    /// 0..1, None when no GPU counters are available.
    pub gpu: Option<f32>,
}

impl Sample {
    /// None when no disk has this letter now.
    pub fn drive(&self, letter: u8) -> Option<Drive> {
        self.drives.iter().find(|d| d.letters & 1 << letter != 0).copied()
    }
}

/// Names and values of the apps that use most of `metric`.
pub struct Top {
    pub metric: Metric,
    pub apps: Vec<(String, f64)>,
}

#[derive(Default)]
pub struct Data {
    pub samples: VecDeque<Sample>,
    pub total_rx: u64,
    pub total_tx: u64,
    /// Bumped on every sample so the grid can scroll like Task Manager's.
    pub ticks: u64,
    /// While asked for, see `Sampler::top`.
    pub top: Option<Top>,
}

/// What the worker should do; changed from the UI thread.
#[derive(Clone, Copy)]
struct Orders {
    interval_ms: u32,
    /// Bits of the metrics shown, see `Metric::bit`.
    metrics: u32,
    /// Whose biggest users to list.
    top: Option<Metric>,
    stop: bool,
}

pub struct Sampler {
    pub data: Arc<Mutex<Data>>,
    orders: Arc<(Mutex<Orders>, Condvar)>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl Sampler {
    /// Starts sampling; posts `msg` to `notify` after each sample.
    pub fn start(notify: isize, msg: u32, interval_ms: u32, metrics: u32) -> Sampler {
        let data = Arc::new(Mutex::new(Data::default()));
        let orders = Arc::new((Mutex::new(Orders { interval_ms, metrics, top: None, stop: false }), Condvar::new()));
        let (d, o) = (data.clone(), orders.clone());
        let thread = std::thread::Builder::new()
            .name("sampler".into())
            .spawn(move || run(&d, &o, notify, msg))
            .expect("spawn sampler");
        Sampler { data, orders, thread: Some(thread) }
    }

    pub fn set(&self, interval_ms: u32, metrics: u32) {
        self.order(|o| {
            o.interval_ms = interval_ms;
            o.metrics = metrics;
        });
    }

    /// Lists the apps that use most of `metric` from now on, or stops doing so.
    pub fn top(&self, metric: Option<Metric>) {
        self.order(|o| o.top = metric);
    }

    fn order(&self, f: impl FnOnce(&mut Orders)) {
        f(&mut self.orders.0.lock().unwrap_or_else(|e| e.into_inner()));
        self.orders.1.notify_one();
    }
}

impl Drop for Sampler {
    fn drop(&mut self) {
        self.order(|o| o.stop = true);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

/// Sleeps until one interval after `last`, or until another list than `top` is wanted:
/// then the flag is false. None when it is time to stop.
fn wait(orders: &(Mutex<Orders>, Condvar), last: &mut Instant, top: Option<Metric>) -> Option<(Orders, bool)> {
    let mut o = orders.0.lock().unwrap_or_else(|e| e.into_inner());
    loop {
        if o.stop {
            return None;
        }
        if o.top != top {
            return Some((*o, false));
        }
        let interval = Duration::from_millis(o.interval_ms.max(250) as u64);
        let (due, now) = (*last + interval, Instant::now());
        if now >= due {
            // After sleep or hibernation: carry on from now, don't burst.
            *last = if now - due > interval { now } else { due };
            return Some((*o, true));
        }
        o = orders.1.wait_timeout(o, due - now).unwrap_or_else(|e| e.into_inner()).0;
    }
}

fn run(data: &Mutex<Data>, orders: &(Mutex<Orders>, Condvar), notify: isize, msg: u32) {
    let mut cpu = CpuCounter::new();
    let mut net = NetCounter::new();
    let mut disk: Option<Disk> = None;
    let mut gpu: Option<Gpu> = None;
    // Opened after a reading, because a counter needs a full interval for its first one.
    let open = |metrics: u32, disk: &mut Option<Disk>, gpu: &mut Option<Gpu>| {
        let each = metrics & Metric::Drive(0).bit() != 0;
        if disk.as_ref().is_some_and(|d| d.each != each) {
            *disk = None;
        }
        keep(disk, each || metrics & Metric::Disk.bit() != 0, || Disk::new(each));
        keep(gpu, metrics & Metric::Gpu.bit() != 0, Gpu::new);
    };
    let first = orders.0.lock().unwrap_or_else(|e| e.into_inner()).metrics;
    open(first, &mut disk, &mut gpu);
    let mut last = Instant::now();
    let mut top = None;
    let mut apps: Option<Apps> = None;
    while let Some((o, due)) = wait(orders, &mut last, top) {
        if !due {
            top = o.top;
            if top.is_none() {
                apps = None;
            } else if apps.is_none() {
                apps = Some(Apps::new());
            }
            let list = list(top, apps.as_ref(), gpu.as_ref());
            let ready = list.is_some();
            if let Ok(mut d) = data.lock() {
                d.top = list;
            }
            if ready {
                unsafe { PostMessageW(notify as _, msg, 0, 0) };
            }
            continue;
        }
        let mut s = Sample { cpu: cpu.read(), ..Default::default() };
        read_memory(&mut s);
        let (rx, tx, drx, dtx) = net.read();
        s.rx = rx;
        s.tx = tx;
        if let Some(d) = &mut disk {
            d.read(&mut s);
        }
        s.gpu = gpu.as_mut().and_then(Gpu::read);
        if let Some(a) = &mut apps {
            a.refresh();
        }
        let list = list(top, apps.as_ref(), gpu.as_ref());
        open(o.metrics, &mut disk, &mut gpu);

        if let Ok(mut d) = data.lock() {
            d.samples.push_back(s);
            while d.samples.len() > CAPACITY {
                d.samples.pop_front();
            }
            d.total_rx += drx;
            d.total_tx += dtx;
            d.ticks += 1;
            d.top = list;
        }
        unsafe { PostMessageW(notify as _, msg, 0, 0) };
    }
}

fn list(top: Option<Metric>, apps: Option<&Apps>, gpu: Option<&Gpu>) -> Option<Top> {
    let (metric, apps) = (top?, apps?);
    let apps = match metric {
        Metric::Cpu => apps.by_cpu()?,
        Metric::Memory => apps.by_memory(),
        Metric::Gpu => apps.by_gpu(&gpu?.loads),
        _ => return None,
    };
    Some(Top { metric, apps })
}

fn keep<T>(slot: &mut Option<T>, wanted: bool, new: impl FnOnce() -> Option<T>) {
    if !wanted {
        *slot = None;
    } else if slot.is_none() {
        *slot = new();
    }
}

// ---------------------------------------------------------------- CPU / RAM

fn ft(f: &FILETIME) -> u64 {
    ((f.dwHighDateTime as u64) << 32) | f.dwLowDateTime as u64
}

struct CpuCounter {
    prev: Option<(u64, u64)>,
}

impl CpuCounter {
    fn new() -> Self {
        let mut c = CpuCounter { prev: None };
        c.read();
        c
    }

    fn read(&mut self) -> f32 {
        let (mut idle, mut kernel, mut user) = unsafe { std::mem::zeroed::<(FILETIME, FILETIME, FILETIME)>() };
        if unsafe { GetSystemTimes(&mut idle, &mut kernel, &mut user) } == 0 {
            return 0.0;
        }
        // Kernel time includes idle time.
        let total = ft(&kernel) + ft(&user);
        let idle = ft(&idle);
        let r = match self.prev {
            Some((pt, pi)) if total > pt => {
                let busy = (total - pt).saturating_sub(idle.saturating_sub(pi));
                busy as f32 / (total - pt) as f32
            }
            _ => 0.0,
        };
        self.prev = Some((total, idle));
        r.clamp(0.0, 1.0)
    }
}

fn read_memory(s: &mut Sample) {
    let mut m: MEMORYSTATUSEX = unsafe { std::mem::zeroed() };
    m.dwLength = std::mem::size_of::<MEMORYSTATUSEX>() as u32;
    if unsafe { GlobalMemoryStatusEx(&mut m) } != 0 && m.ullTotalPhys > 0 {
        s.mem_total = m.ullTotalPhys;
        s.mem_used = m.ullTotalPhys - m.ullAvailPhys;
        s.mem = s.mem_used as f32 / s.mem_total as f32;
    }
}

// ---------------------------------------------------------------- Network

/// Listing every interface is ~30 times slower than reading the one or two that count,
/// so the list is only renewed now and then, to notice adapters plugged in.
const RELIST: Duration = Duration::from_secs(10);

struct Adapter {
    luid: NET_LUID_LH,
    /// Octets received and sent at the last reading.
    prev: Option<(u64, u64)>,
}

struct NetCounter {
    adapters: Vec<Adapter>,
    listed: Instant,
    read: Instant,
}

impl NetCounter {
    fn new() -> Self {
        let now = Instant::now();
        let mut n = NetCounter { adapters: Vec::new(), listed: now, read: now };
        n.relist();
        n.read();
        n
    }

    /// Finds the physical interfaces. Virtual adapters (VPN tunnels, Hyper-V/WSL
    /// switches, loopback) and NDIS filter instances are skipped: they repeat traffic
    /// that the physical adapter already counts.
    fn relist(&mut self) {
        self.listed = Instant::now();
        let mut table: *mut MIB_IF_TABLE2 = std::ptr::null_mut();
        if unsafe { GetIfTable2(&mut table) } != 0 || table.is_null() {
            return;
        }
        let old = std::mem::take(&mut self.adapters);
        unsafe {
            let rows = std::slice::from_raw_parts((*table).Table.as_ptr(), (*table).NumEntries as usize);
            for r in rows {
                let flags = r.InterfaceAndOperStatusFlags._bitfield;
                let hardware = flags & 0x01 != 0;
                let filter = flags & 0x02 != 0;
                if hardware && !filter && r.Type != 24 {
                    let prev = old.iter().find(|a| a.luid.Value == r.InterfaceLuid.Value).and_then(|a| a.prev);
                    self.adapters.push(Adapter { luid: r.InterfaceLuid, prev });
                }
            }
            FreeMibTable(table as *const _);
        }
    }

    /// (rx/s, tx/s, rx delta, tx delta)
    fn read(&mut self) -> (f64, f64, u64, u64) {
        if self.listed.elapsed() >= RELIST {
            self.relist();
        }
        let (mut drx, mut dtx) = (0u64, 0u64);
        for a in &mut self.adapters {
            let mut row: MIB_IF_ROW2 = unsafe { std::mem::zeroed() };
            row.InterfaceLuid = a.luid;
            if unsafe { GetIfEntry2(&mut row) } != 0 {
                a.prev = None; // unplugged
                continue;
            }
            let now = (row.InOctets, row.OutOctets);
            // Counters start over when an adapter is reset: that reading counts as zero.
            if let Some((rx, tx)) = a.prev {
                drx += now.0.saturating_sub(rx);
                dtx += now.1.saturating_sub(tx);
            }
            a.prev = Some(now);
        }
        let dt = self.read.elapsed().as_secs_f64().max(0.001);
        self.read = Instant::now();
        (drx as f64 / dt, dtx as f64 / dt, drx, dtx)
    }
}

// ---------------------------------------------------------------- Disk / GPU (PDH)

struct Query(PDH_HQUERY);

impl Query {
    fn new() -> Option<Query> {
        let mut q: PDH_HQUERY = std::ptr::null_mut();
        (unsafe { PdhOpenQueryW(std::ptr::null(), 0, &mut q) } == 0).then_some(Query(q))
    }

    fn add(&self, path: &str) -> Option<PDH_HCOUNTER> {
        let p = wide(path);
        let mut c: PDH_HCOUNTER = std::ptr::null_mut();
        (unsafe { PdhAddEnglishCounterW(self.0, p.as_ptr(), 0, &mut c) } == 0).then_some(c)
    }

    fn collect(&self) -> bool {
        unsafe { PdhCollectQueryData(self.0) == 0 }
    }
}

impl Drop for Query {
    fn drop(&mut self) {
        unsafe { PdhCloseQuery(self.0) };
    }
}

/// Values of a counter with one instance per disk or per process and engine.
struct Instances {
    counter: PDH_HCOUNTER,
    /// Reused between readings; u64 keeps the items aligned.
    buf: Vec<u64>,
}

impl Instances {
    fn new(query: &Query, path: &str) -> Option<Instances> {
        Some(Instances { counter: query.add(path)?, buf: Vec::new() })
    }

    /// Calls `each` with the name and value of every valid instance; false on failure.
    fn read(&mut self, format: u32, mut each: impl FnMut(*const u16, f64)) -> bool {
        let mut count = 0u32;
        // Usually the buffer of the last reading is big enough.
        let mut tries = 0;
        loop {
            let mut size = (self.buf.len() * 8) as u32;
            let items = if size == 0 { std::ptr::null_mut() } else { self.buf.as_mut_ptr() as *mut PDH_FMT_COUNTERVALUE_ITEM_W };
            let r = unsafe { PdhGetFormattedCounterArrayW(self.counter, format, &mut size, &mut count, items) };
            if r == 0 {
                break;
            }
            tries += 1;
            if r != PDH_MORE_DATA || tries > 3 {
                return false;
            }
            // Some room to spare: engines come and go with processes.
            self.buf = vec![0; (size as usize).div_ceil(8) + 512];
        }
        if count == 0 {
            return true;
        }
        let items = unsafe { std::slice::from_raw_parts(self.buf.as_ptr() as *const PDH_FMT_COUNTERVALUE_ITEM_W, count as usize) };
        for it in items {
            if it.FmtValue.CStatus == 0 || it.FmtValue.CStatus == 1 {
                each(it.szName, unsafe { it.FmtValue.Anonymous.doubleValue });
            }
        }
        true
    }
}

struct Disk {
    query: Query,
    /// Every disk on its own as well; reading only the total is a good deal cheaper.
    each: bool,
    idle: Option<Instances>,
    read: Option<Instances>,
    write: Option<Instances>,
}

impl Disk {
    fn new(each: bool) -> Option<Disk> {
        let query = Query::new()?;
        let disks = if each { "*" } else { "_Total" };
        let idle = Instances::new(&query, &format!(r"\PhysicalDisk({disks})\% Idle Time"));
        let read = Instances::new(&query, &format!(r"\PhysicalDisk({disks})\Disk Read Bytes/sec"));
        let write = Instances::new(&query, &format!(r"\PhysicalDisk({disks})\Disk Write Bytes/sec"));
        query.collect();
        Some(Disk { query, each, idle, read, write })
    }

    fn read(&mut self, s: &mut Sample) {
        if !self.query.collect() {
            return;
        }
        let mut drives: Vec<Drive> = Vec::new();
        let counters: [(&mut Option<Instances>, fn(&mut Drive, f64)); 3] = [
            (&mut self.idle, |d, v| d.active = (1.0 - v / 100.0).clamp(0.0, 1.0) as f32),
            (&mut self.read, |d, v| d.read = v.max(0.0)),
            (&mut self.write, |d, v| d.write = v.max(0.0)),
        ];
        for (counter, set) in counters {
            let Some(c) = counter else { continue };
            c.read(PDH_FMT_DOUBLE | PDH_FMT_NOCAP100_FLAG, |name, v| {
                let name = unsafe { from_wide_ptr(name) };
                if name == "_Total" {
                    return set(&mut s.disk, v);
                }
                let letters = disk_letters(&name);
                if letters == 0 {
                    return;
                }
                let i = drives.iter().position(|d| d.letters == letters).unwrap_or_else(|| {
                    drives.push(Drive { letters, ..Drive::default() });
                    drives.len() - 1
                });
                set(&mut drives[i], v);
            });
        }
        s.drives = drives.into();
    }
}

/// "0 C: D:" -> the bits of C and D.
fn disk_letters(instance: &str) -> u32 {
    instance.split(' ').skip(1).fold(0, |mask, part| match part.as_bytes() {
        [l @ b'A'..=b'Z', b':'] => mask | 1 << (l - b'A'),
        _ => mask,
    })
}

struct Gpu {
    query: Query,
    counter: Instances,
    /// Process, engine and load in percent of those that did something.
    loads: Vec<(u32, String, f64)>,
}

impl Gpu {
    fn new() -> Option<Gpu> {
        let query = Query::new()?;
        let counter = Instances::new(&query, r"\GPU Engine(*)\Utilization Percentage")?;
        query.collect();
        Some(Gpu { query, counter, loads: Vec::new() })
    }

    /// Task Manager's overall GPU figure: the busiest engine, where each engine's
    /// load is the sum over the processes using it.
    fn read(&mut self) -> Option<f32> {
        self.loads.clear();
        if !self.query.collect() {
            return None;
        }
        let loads = &mut self.loads;
        let ok = self.counter.read(PDH_FMT_DOUBLE, |name, v| {
            // Most engines are idle, and those cannot be the busiest.
            if v > 0.0 {
                let (pid, engine) = gpu_engine(&unsafe { from_wide_ptr(name) });
                loads.push((pid, engine, v));
            }
        });
        if !ok {
            return None;
        }
        let mut engines: Vec<(&str, f64)> = Vec::new();
        for (_, engine, v) in &self.loads {
            match engines.iter_mut().find(|(k, _)| k == engine) {
                Some(e) => e.1 += v,
                None => engines.push((engine, *v)),
            }
        }
        let max = engines.iter().map(|e| e.1).fold(0.0, f64::max);
        Some((max / 100.0).clamp(0.0, 1.0) as f32)
    }
}

/// pid_1234_luid_0x0_0xD1B4_phys_0_eng_3_engtype_Copy -> 1234, luid_..._eng_3
fn gpu_engine(instance: &str) -> (u32, String) {
    let pid = instance.strip_prefix("pid_").and_then(|r| r.split('_').next()).and_then(|p| p.parse().ok()).unwrap_or(0);
    let engine = match (instance.find("luid_"), instance.find("_engtype")) {
        (Some(a), Some(b)) if b > a => &instance[a..b],
        _ => instance,
    };
    (pid, engine.to_string())
}

unsafe fn from_wide_ptr(p: *const u16) -> String {
    if p.is_null() {
        return String::new();
    }
    let mut n = 0;
    unsafe {
        while *p.add(n) != 0 {
            n += 1;
        }
        String::from_utf16_lossy(std::slice::from_raw_parts(p, n))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn instance_names() {
        assert_eq!(disk_letters("2 C:"), 0b100);
        assert_eq!(disk_letters("0 C: E:"), 0b10100);
        assert_eq!(disk_letters("1"), 0);
        assert_eq!(gpu_engine("pid_1234_luid_0x0_0xD1B4_phys_0_eng_3_engtype_Copy"), (1234, "luid_0x0_0xD1B4_phys_0_eng_3".into()));
    }
}
