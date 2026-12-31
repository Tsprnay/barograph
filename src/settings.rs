//! User settings, stored under HKCU\Software\Barograph.

use crate::drives;
use crate::lang::{t, tr};
use crate::util::wide;
use std::collections::HashMap;
use windows_sys::Win32::System::Registry::*;
use windows_sys::Win32::UI::WindowsAndMessaging::{IDYES, MB_ICONQUESTION, MB_YESNO};

const KEY: &str = r"Software\Barograph";
const RUN_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
const RUN_VALUE: &str = "Barograph";

/// One tile on the strip. The order here is the order on the taskbar.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Metric {
    Cpu,
    Memory,
    Disk,
    Network,
    Download,
    Upload,
    Gpu,
    /// One physical disk, by a drive letter on it (0 is A).
    Drive(u8),
}

impl Metric {
    /// All but the drives, which depend on the computer.
    pub const ALL: [Metric; 7] = [
        Metric::Cpu,
        Metric::Memory,
        Metric::Disk,
        Metric::Network,
        Metric::Download,
        Metric::Upload,
        Metric::Gpu,
    ];

    /// The bit in `Settings::metrics`; for drives only in `counters`.
    pub fn bit(self) -> u32 {
        match self {
            Metric::Cpu => 1,
            Metric::Memory => 2,
            Metric::Disk => 4,
            Metric::Network => 8,
            Metric::Download => 16,
            Metric::Upload => 32,
            Metric::Gpu => 64,
            Metric::Drive(_) => 128,
        }
    }

    /// Name in the menu and on the hover card.
    pub fn title(self) -> String {
        let text = match self {
            Metric::Cpu => tr(t::CPU_TITLE),
            Metric::Memory => tr(t::MEMORY_TITLE),
            Metric::Disk => tr(t::DISK_TITLE),
            Metric::Network => tr(t::NETWORK),
            Metric::Download => tr(t::RECEIVE_TITLE),
            Metric::Upload => tr(t::SEND_TITLE),
            Metric::Gpu => tr(t::GPU_TITLE),
            Metric::Drive(l) => return format!("{} {}", tr(t::DISK_TITLE), drives::name(l)),
        };
        text.to_string()
    }

    /// Short caption drawn next to the graph.
    pub fn caption(self) -> String {
        let text = match self {
            Metric::Cpu => tr(t::CPU),
            Metric::Memory => tr(t::RAM),
            Metric::Disk => tr(t::DISK),
            Metric::Network => tr(t::NETWORK),
            Metric::Download => tr(t::RECEIVE),
            Metric::Upload => tr(t::SEND),
            Metric::Gpu => tr(t::GPU),
            Metric::Drive(l) => return drives::name(l),
        };
        text.to_string()
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Display {
    /// Graph with caption and value to its right.
    GraphAndValue = 0,
    /// Value drawn on top of the graph.
    ValueOnGraph = 1,
    GraphOnly = 2,
    ValueOnly = 3,
}

impl Display {
    pub fn from_u32(v: u32) -> Self {
        match v {
            1 => Display::ValueOnGraph,
            2 => Display::GraphOnly,
            3 => Display::ValueOnly,
            _ => Display::GraphAndValue,
        }
    }
}

/// Which new versions the app installs by itself.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Updates {
    Off = 0,
    Releases = 1,
    WithTests = 2,
}

impl Updates {
    pub fn from_u32(v: u32) -> Self {
        match v {
            0 => Updates::Off,
            2 => Updates::WithTests,
            _ => Updates::Releases,
        }
    }
}

/// Settings of one monitor. A monitor never seen before starts with the strip shown.
#[derive(Clone, Copy, Default, PartialEq, Debug)]
pub struct MonitorSettings {
    pub hidden: bool,
    /// How many other apps' widgets the user put between the strip and the tray.
    pub order: u32,
}

#[derive(Clone, Debug)]
pub struct Settings {
    pub metrics: u32,
    /// Disks with a graph of their own, by drive letter (bit 0 is A).
    pub drives: u32,
    pub display: Display,
    /// 0 narrow, 1 medium, 2 wide.
    pub graph_size: u32,
    pub interval_ms: u32,
    /// Points visible on a graph (one per update).
    pub history: u32,
    /// render::Kind as a number.
    pub style: u32,
    /// Task Manager colours, otherwise the taskbar text colour.
    pub colored: bool,
    /// Faint plate behind the strip.
    pub plate: bool,
    pub bits: bool,
    /// By monitor id, filled as monitors are seen.
    monitors: HashMap<String, MonitorSettings>,
    /// Empty: as Windows.
    pub language: String,
    pub updates: Updates,
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            metrics: Metric::Cpu.bit() | Metric::Memory.bit() | Metric::Network.bit(),
            drives: 0,
            display: Display::GraphAndValue,
            graph_size: 1,
            interval_ms: 1000,
            history: 60,
            style: crate::render::Kind::Soft as u32,
            colored: true,
            plate: false,
            bits: false,
            monitors: HashMap::new(),
            language: String::new(),
            updates: Updates::Releases,
        }
    }
}

/// Before 0.3: 1 English, 2 Russian.
fn language() -> String {
    match get("Language") {
        Some(1) => "en".into(),
        Some(2) => "ru".into(),
        Some(_) => String::new(),
        None => get_text("Language").unwrap_or_default(),
    }
}

fn get_text(name: &str) -> Option<String> {
    let (key, name) = (wide(KEY), wide(name));
    let mut buf = [0u16; 64];
    let mut size = std::mem::size_of_val(&buf) as u32;
    let r = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            key.as_ptr(),
            name.as_ptr(),
            RRF_RT_REG_SZ,
            std::ptr::null_mut(),
            buf.as_mut_ptr() as *mut _,
            &mut size,
        )
    };
    let len = buf.iter().position(|c| *c == 0).unwrap_or(buf.len());
    (r == 0).then(|| String::from_utf16_lossy(&buf[..len]))
}

fn set_text(name: &str, v: &str) {
    let (key, name, v) = (wide(KEY), wide(name), wide(v));
    unsafe {
        RegSetKeyValueW(HKEY_CURRENT_USER, key.as_ptr(), name.as_ptr(), REG_SZ, v.as_ptr() as *const _, (v.len() * 2) as u32);
    }
}

fn get(name: &str) -> Option<u32> {
    get_in(KEY, name)
}

fn set(name: &str, v: u32) {
    set_in(KEY, name, v);
}

/// Monitor ids contain backslashes, which would split the key.
fn monitor_key(id: &str) -> String {
    format!(r"{KEY}\Monitors\{}", id.replace('\\', "|"))
}

fn load_monitor(id: &str) -> MonitorSettings {
    let key = monitor_key(id);
    MonitorSettings {
        hidden: get_in(&key, "Hidden").unwrap_or(0) != 0,
        order: get_in(&key, "Order").unwrap_or(0).min(50),
    }
}

fn get_in(key: &str, name: &str) -> Option<u32> {
    let key = wide(key);
    let name = wide(name);
    let mut data = 0u32;
    let mut size = 4u32;
    let r = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            key.as_ptr(),
            name.as_ptr(),
            RRF_RT_REG_DWORD,
            std::ptr::null_mut(),
            &mut data as *mut u32 as *mut _,
            &mut size,
        )
    };
    (r == 0).then_some(data)
}

fn set_in(key: &str, name: &str, v: u32) {
    let key = wide(key);
    let name = wide(name);
    unsafe {
        RegSetKeyValueW(
            HKEY_CURRENT_USER,
            key.as_ptr(),
            name.as_ptr(),
            REG_DWORD,
            &v as *const u32 as *const _,
            4,
        );
    }
}

impl Settings {
    pub fn load() -> Self {
        let d = Settings::default();
        let b = |n: &str, def: bool| get(n).map(|v| v != 0).unwrap_or(def);
        let mut s = Settings {
            metrics: get("Metrics").unwrap_or(d.metrics),
            drives: get("Drives").unwrap_or(d.drives) & ((1 << 26) - 1),
            display: get("Display").map(Display::from_u32).unwrap_or(d.display),
            graph_size: get("GraphSize").unwrap_or(d.graph_size).min(2),
            interval_ms: get("IntervalMs").unwrap_or(d.interval_ms).clamp(250, 10_000),
            history: get("History").unwrap_or(d.history).clamp(10, 300),
            style: get("Style").unwrap_or(d.style).min(3),
            colored: b("Colored", d.colored),
            plate: b("Plate", d.plate),
            bits: b("Bits", d.bits),
            monitors: HashMap::new(),
            language: language(),
            updates: updates(),
        };
        if s.enabled().is_empty() {
            s.metrics = d.metrics;
        }
        s
    }

    pub fn save(&self) {
        set("Metrics", self.metrics);
        set("Drives", self.drives);
        set("Display", self.display as u32);
        set("GraphSize", self.graph_size);
        set("IntervalMs", self.interval_ms);
        set("History", self.history);
        set("Style", self.style);
        set("Colored", self.colored as u32);
        set("Plate", self.plate as u32);
        set("Bits", self.bits as u32);
        set_text("Language", &self.language);
        set("Updates", self.updates as u32);
        for (id, m) in &self.monitors {
            let key = monitor_key(id);
            set_in(&key, "Hidden", m.hidden as u32);
            set_in(&key, "Order", m.order);
        }
    }

    pub fn monitor(&self, id: &str) -> MonitorSettings {
        self.monitors.get(id).copied().unwrap_or_else(|| load_monitor(id))
    }

    /// Changes a monitor's settings in memory; `save` writes them.
    pub fn monitor_mut(&mut self, id: &str) -> &mut MonitorSettings {
        self.monitors.entry(id.to_string()).or_insert_with(|| load_monitor(id))
    }

    /// The chosen look, then ever more compact ones for a crowded taskbar.
    pub fn looks(&self) -> Vec<(Display, u32)> {
        let mut v = vec![(self.display, self.graph_size)];
        let compact: &[Display] = match self.display {
            Display::GraphAndValue => &[Display::GraphAndValue, Display::ValueOnGraph, Display::GraphOnly],
            Display::ValueOnGraph => &[Display::ValueOnGraph, Display::GraphOnly],
            Display::GraphOnly => &[Display::GraphOnly],
            Display::ValueOnly => &[],
        };
        v.extend(compact.iter().map(|d| (*d, 0)));
        v.dedup();
        v
    }

    pub fn enabled(&self) -> Vec<Metric> {
        let mut v = Vec::new();
        for m in Metric::ALL {
            if self.metrics & m.bit() != 0 {
                v.push(m);
            }
            if m == Metric::Disk {
                v.extend(drives::letters(self.drives).map(Metric::Drive));
            }
        }
        v
    }

    /// Bits of the metrics whose counters are needed.
    pub fn counters(&self) -> u32 {
        self.enabled().iter().fold(0, |bits, m| bits | m.bit())
    }
}

/// The choice as saved, for the updater's thread.
pub fn updates() -> Updates {
    get("Updates").map(Updates::from_u32).unwrap_or(Settings::default().updates)
}

/// Whether the taskbar uses the light theme (dark text).
pub fn taskbar_is_light() -> bool {
    let key = wide(r"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize");
    let name = wide("SystemUsesLightTheme");
    let mut data = 0u32;
    let mut size = 4u32;
    let r = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            key.as_ptr(),
            name.as_ptr(),
            RRF_RT_REG_DWORD,
            std::ptr::null_mut(),
            &mut data as *mut u32 as *mut _,
            &mut size,
        )
    };
    r == 0 && data != 0
}

pub fn autostart_enabled() -> bool {
    let key = wide(RUN_KEY);
    let name = wide(RUN_VALUE);
    let r = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            key.as_ptr(),
            name.as_ptr(),
            RRF_RT_REG_SZ,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            std::ptr::null_mut(),
        )
    };
    r == 0
}

fn autostart_command() -> String {
    format!("\"{}\" {}", my_path(), crate::updater::ARG_STARTUP)
}

fn my_path() -> String {
    crate::package::lasting_path(&crate::util::exe_path())
}

/// Runs at every start. The first one asks whether to start with Windows; later ones only
/// repair an entry that no longer works.
pub fn prepare_autostart() {
    let first_run = get("Metrics").is_none();
    if first_run {
        Settings::load().save();
    }
    match autostart_entry() {
        Some(e) if needs_repair(&e, &my_path(), |p| std::path::Path::new(p).exists()) => set_autostart(true),
        None if first_run => ask_autostart(),
        _ => {}
    }
}

/// On its own thread, so the graphs are already there behind the question.
fn ask_autostart() {
    std::thread::spawn(|| {
        if crate::updater::message(tr(t::ASK_AUTOSTART), MB_ICONQUESTION | MB_YESNO) == IDYES {
            set_autostart(true);
        }
    });
}

/// True if the entry starts an exe that was moved away, or starts `me` without the
/// argument that tells a start with Windows (version 0.1 wrote it so).
fn needs_repair(entry: &str, me: &str, exists: impl Fn(&str) -> bool) -> bool {
    let Some((path, args)) = entry.strip_prefix('"').and_then(|e| e.split_once('"')) else { return false };
    if path.eq_ignore_ascii_case(me) { !args.contains(crate::updater::ARG_STARTUP) } else { !exists(path) }
}

fn autostart_entry() -> Option<String> {
    let (key, name) = (wide(RUN_KEY), wide(RUN_VALUE));
    let mut buf = [0u16; 1024];
    let mut size = std::mem::size_of_val(&buf) as u32;
    let r = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            key.as_ptr(),
            name.as_ptr(),
            RRF_RT_REG_SZ,
            std::ptr::null_mut(),
            buf.as_mut_ptr() as *mut _,
            &mut size,
        )
    };
    let len = buf.iter().position(|c| *c == 0).unwrap_or(buf.len());
    (r == 0).then(|| String::from_utf16_lossy(&buf[..len]))
}

pub fn set_autostart(on: bool) {
    let key = wide(RUN_KEY);
    let name = wide(RUN_VALUE);
    unsafe {
        if on {
            let cmd = wide(&autostart_command());
            RegSetKeyValueW(
                HKEY_CURRENT_USER,
                key.as_ptr(),
                name.as_ptr(),
                REG_SZ,
                cmd.as_ptr() as *const _,
                (cmd.len() * 2) as u32,
            );
        } else {
            RegDeleteKeyValueW(HKEY_CURRENT_USER, key.as_ptr(), name.as_ptr());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn drives_follow_the_disk() {
        let s = Settings { metrics: Metric::Gpu.bit() | Metric::Disk.bit(), drives: 0b1100, ..Settings::default() };
        assert_eq!(s.enabled(), [Metric::Disk, Metric::Drive(2), Metric::Drive(3), Metric::Gpu]);
        let s = Settings { metrics: Metric::Cpu.bit(), drives: 1 << 2, ..Settings::default() };
        assert_eq!(s.enabled(), [Metric::Cpu, Metric::Drive(2)]);
        assert_eq!(s.counters(), Metric::Cpu.bit() | Metric::Drive(0).bit());
        assert_eq!(Metric::Drive(2).caption(), "C:");
    }

    #[test]
    fn autostart_repair() {
        let me = r"C:\Apps\Barograph.exe";
        let repair = |entry: &str| needs_repair(entry, me, |p| p == r"D:\Other\Barograph.exe");
        assert!(!repair(r#""C:\Apps\Barograph.exe" --startup"#));
        assert!(repair(r#""C:\Apps\Barograph.exe""#));
        // Moved here from the downloads folder.
        assert!(repair(r#""C:\Downloads\Barograph.exe" --startup"#));
        // Another copy that is still there keeps its entry.
        assert!(!repair(r#""D:\Other\Barograph.exe" --startup"#));
    }
}
