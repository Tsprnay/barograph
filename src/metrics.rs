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
#[cfg(target_os = "macos")]
use crate::mac::counters::{CpuCounter, Disk, Gpu, NetCounter, read_memory};
#[cfg(windows)]
use crate::counters::{CpuCounter, Disk, Gpu, NetCounter, read_memory};

pub const CAPACITY: usize = 300;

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
    /// Starts sampling; calls `notify` on the worker thread after each sample.
    pub fn start(notify: impl Fn() + Send + 'static, interval_ms: u32, metrics: u32) -> Sampler {
        let data = Arc::new(Mutex::new(Data::default()));
        let orders = Arc::new((Mutex::new(Orders { interval_ms, metrics, top: None, stop: false }), Condvar::new()));
        let (d, o) = (data.clone(), orders.clone());
        let thread = std::thread::Builder::new()
            .name("sampler".into())
            .spawn(move || run(&d, &o, &notify))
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

fn run(data: &Mutex<Data>, orders: &(Mutex<Orders>, Condvar), notify: &dyn Fn()) {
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
                notify();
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
        notify();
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
