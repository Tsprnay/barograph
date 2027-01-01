//! The apps that use most of the CPU, memory or GPU, for the hover card. Listing all
//! processes takes a few milliseconds, so it is only done while a card needs it.

use std::collections::HashMap;
use std::time::{Duration, Instant};

#[cfg(windows)]
use windows_sys::Wdk::System::SystemInformation::{NtQuerySystemInformation, SystemProcessInformation};
#[cfg(windows)]
use windows_sys::Win32::Foundation::{STATUS_INFO_LENGTH_MISMATCH, UNICODE_STRING};
#[cfg(windows)]
use windows_sys::Win32::System::Threading::{ALL_PROCESSOR_GROUPS, GetActiveProcessorCount};

/// Rows on the card.
pub const TOP: usize = 5;

/// CPU shares over a shorter time than this are mostly noise.
const SHORTEST: Duration = Duration::from_millis(200);

/// Start of SYSTEM_PROCESS_INFORMATION; windows-sys has the times as reserved bytes.
#[cfg(windows)]
#[repr(C)]
struct Entry {
    next: u32,
    threads: u32,
    private_working_set: u64,
    hard_faults: u32,
    most_threads: u32,
    cycles: u64,
    created: u64,
    user: u64,
    kernel: u64,
    name: UNICODE_STRING,
    priority: i32,
    pid: usize,
}

pub struct Process {
    pub pid: u32,
    pub created: u64,
    pub name: String,
    /// CPU time used so far, in 100 ns.
    pub time: u64,
    pub memory: u64,
}

pub struct Apps {
    list: Vec<Process>,
    /// CPU time by process at `since`.
    before: HashMap<(u32, u64), u64>,
    since: Instant,
    cpu: Option<Vec<(String, f64)>>,
    /// Reused between readings; u64 keeps the entries aligned.
    #[cfg(windows)]
    buf: Vec<u64>,
}

impl Apps {
    pub fn new() -> Apps {
        let mut a = Apps {
            list: Vec::new(),
            before: HashMap::new(),
            since: Instant::now(),
            cpu: None,
            #[cfg(windows)]
            buf: Vec::new(),
        };
        a.list = a.processes();
        a.remember();
        a
    }

    fn remember(&mut self) {
        self.since = Instant::now();
        self.before = self.list.iter().map(|p| ((p.pid, p.created), p.time)).collect();
    }

    pub fn refresh(&mut self) {
        self.list = self.processes();
        let elapsed = self.since.elapsed();
        if elapsed < SHORTEST {
            return;
        }
        let all = elapsed.as_secs_f64() * 1e7 * cores() as f64;
        let shares = self.list.iter().map(|p| {
            let before = self.before.get(&(p.pid, p.created)).copied().unwrap_or(0);
            (p.name.as_str(), p.time.saturating_sub(before) as f64 / all)
        });
        self.cpu = Some(top(shares));
        self.remember();
    }

    /// Shares of the whole CPU, 0..1. None until there are two readings to compare.
    pub fn by_cpu(&self) -> Option<Vec<(String, f64)>> {
        self.cpu.clone()
    }

    /// Bytes, the figure Task Manager or Activity Monitor shows.
    pub fn by_memory(&self) -> Vec<(String, f64)> {
        // Holds compressed pages of all the others, so Task Manager leaves it out as well.
        let apps = self.list.iter().filter(|p| p.name != "Memory Compression");
        top(apps.map(|p| (p.name.as_str(), p.memory as f64)))
    }

    /// `loads`: process, engine and its load in percent. An app counts with the engine
    /// it uses most, as in Task Manager.
    pub fn by_gpu(&self, loads: &[(u32, String, f64)]) -> Vec<(String, f64)> {
        let mut engines: HashMap<(&str, &str), f64> = HashMap::new();
        for (pid, engine, load) in loads {
            if let Some(p) = self.list.iter().find(|p| p.pid == *pid) {
                *engines.entry((&p.name, engine)).or_default() += load / 100.0;
            }
        }
        let mut most: HashMap<&str, f64> = HashMap::new();
        for ((name, _), load) in engines {
            let m = most.entry(name).or_default();
            *m = m.max(load.min(1.0));
        }
        top(most.into_iter())
    }

    #[cfg(target_os = "macos")]
    fn processes(&mut self) -> Vec<Process> {
        crate::mac::processes::list()
    }

    #[cfg(windows)]
    fn processes(&mut self) -> Vec<Process> {
        let mut tries = 0;
        loop {
            let mut size = 0;
            let len = (self.buf.len() * 8) as u32;
            let r = unsafe { NtQuerySystemInformation(SystemProcessInformation, self.buf.as_mut_ptr() as *mut _, len, &mut size) };
            if r == 0 {
                break;
            }
            tries += 1;
            if r != STATUS_INFO_LENGTH_MISMATCH || tries > 4 {
                return Vec::new();
            }
            // Room to spare for processes started in the meantime.
            self.buf = vec![0; (size as usize).div_ceil(8) + 8192];
        }
        let mut out = Vec::new();
        let mut at = self.buf.as_ptr() as *const u8;
        loop {
            let e = unsafe { &*(at as *const Entry) };
            // Process 0 is the idle time.
            if e.pid != 0 && !e.name.Buffer.is_null() {
                let name = unsafe { std::slice::from_raw_parts(e.name.Buffer, e.name.Length as usize / 2) };
                out.push(Process {
                    pid: e.pid as u32,
                    created: e.created,
                    name: String::from_utf16_lossy(name),
                    time: e.user + e.kernel,
                    memory: e.private_working_set,
                });
            }
            if e.next == 0 {
                return out;
            }
            at = unsafe { at.add(e.next as usize) };
        }
    }
}

#[cfg(windows)]
fn cores() -> u32 {
    unsafe { GetActiveProcessorCount(ALL_PROCESSOR_GROUPS) }.max(1)
}

#[cfg(target_os = "macos")]
fn cores() -> usize {
    std::thread::available_parallelism().map_or(1, |n| n.get())
}

/// Adds up processes of the same name and keeps the biggest.
fn top<'a>(items: impl Iterator<Item = (&'a str, f64)>) -> Vec<(String, f64)> {
    let mut sums: HashMap<&str, f64> = HashMap::new();
    for (name, v) in items {
        *sums.entry(name).or_default() += v;
    }
    let mut v: Vec<(&str, f64)> = sums.into_iter().filter(|(_, v)| *v > 0.0).collect();
    v.sort_by(|a, b| b.1.total_cmp(&a.1).then(a.0.cmp(b.0)));
    v.truncate(TOP);
    v.into_iter().map(|(n, v)| (n.to_string(), v)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn same_names_add_up() {
        let t = top([("a", 1.0), ("b", 3.0), ("a", 2.5), ("idle", 0.0)].into_iter());
        assert_eq!(t, [("a".to_string(), 3.5), ("b".to_string(), 3.0)]);
        assert_eq!(top((0..9).map(|i| (["1", "2", "3", "4", "5", "6", "7", "8", "9"][i], 1.0))).len(), TOP);
    }

    #[test]
    fn finds_a_busy_process() {
        let mut a = Apps::new();
        assert!(a.by_cpu().is_none());
        let me = a.list.iter().find(|p| p.pid == std::process::id()).expect("this process is listed");
        assert!(me.memory > 100_000 && me.memory < 1 << 32);
        let name = me.name.clone();
        let start = Instant::now();
        while start.elapsed() < SHORTEST * 2 {
            std::hint::spin_loop();
        }
        let before = a.before[&(std::process::id(), a.list.iter().find(|p| p.name == name).unwrap().created)];
        a.refresh();
        let me = a.list.iter().find(|p| p.pid == std::process::id()).unwrap();
        // One core busy for 0.4 s; other tests may be running along.
        assert!(me.time - before > 2_000_000, "{}", me.time - before);
        assert!(a.by_cpu().unwrap().iter().all(|(_, s)| *s > 0.0 && *s <= 1.0));
    }

    #[test]
    fn gpu_counts_the_busiest_engine() {
        let p = |pid, name: &str| Process { pid, created: 0, name: name.into(), time: 0, memory: 0 };
        let mut a = Apps::new();
        a.list = vec![p(1, "game"), p(2, "web"), p(3, "web")];
        let load = |pid, engine: &str, v| (pid, engine.to_string(), v);
        let loads = [load(1, "3d", 50.0), load(1, "copy", 10.0), load(2, "3d", 5.0), load(3, "3d", 6.0), load(9, "3d", 99.0)];
        let t = a.by_gpu(&loads);
        assert_eq!(t.iter().map(|(n, v)| (n.as_str(), (v * 100.0).round())).collect::<Vec<_>>(), [("game", 50.0), ("web", 11.0)]);
    }
}
