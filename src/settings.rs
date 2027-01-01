//! User settings, stored under HKCU\Software\Barograph or in the defaults of macOS.

use crate::drives;
use crate::lang::{t, tr};
use crate::render::Kind;
use crate::store;
use std::collections::HashMap;

pub const KEY: &str = r"Software\Barograph";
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

pub const INTERVALS: [u32; 3] = [500, 1000, 2000];
pub const HISTORIES: [u32; 3] = [30, 60, 120];

/// The choices for the network, in the order of the menu.
pub fn network_choices() -> [(u32, usize); 5] {
    let (receive, send) = (Metric::Download.bit(), Metric::Upload.bit());
    [
        (0, t::NETWORK_OFF),
        (Metric::Network.bit(), t::ONE_GRAPH),
        (receive | send, t::TWO_GRAPHS),
        (receive, t::RECEIVE_ONLY),
        (send, t::SEND_ONLY),
    ]
}

pub fn network_bits() -> u32 {
    Metric::Network.bit() | Metric::Download.bit() | Metric::Upload.bit()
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
            graph_size: if cfg!(target_os = "macos") { 0 } else { 1 },
            interval_ms: 1000,
            history: 60,
            style: if cfg!(target_os = "macos") { Kind::Mac } else { Kind::Soft } as u32,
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
    store::get_text(KEY, name)
}

fn get(name: &str) -> Option<u32> {
    store::get(KEY, name)
}

fn set(name: &str, v: u32) {
    store::set(KEY, name, v);
}

/// Monitor ids contain backslashes, which would split the key.
fn monitor_key(id: &str) -> String {
    format!(r"{KEY}\Monitors\{}", id.replace('\\', "|"))
}

#[cfg(windows)]
fn load_monitor(id: &str) -> MonitorSettings {
    let key = monitor_key(id);
    MonitorSettings {
        hidden: store::get(&key, "Hidden").unwrap_or(0) != 0,
        order: store::get(&key, "Order").unwrap_or(0).min(50),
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
            style: get("Style").unwrap_or(d.style).min(Kind::ALL.len() as u32 - 1),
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
        store::set_text(KEY, "Language", &self.language);
        set("Updates", self.updates as u32);
        for (id, m) in &self.monitors {
            let key = monitor_key(id);
            store::set(&key, "Hidden", m.hidden as u32);
            store::set(&key, "Order", m.order);
        }
    }

    #[cfg(windows)]
    pub fn monitor(&self, id: &str) -> MonitorSettings {
        self.monitors.get(id).copied().unwrap_or_else(|| load_monitor(id))
    }

    /// Changes a monitor's settings in memory; `save` writes them.
    #[cfg(windows)]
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
#[cfg(windows)]
pub fn taskbar_is_light() -> bool {
    store::get(r"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize", "SystemUsesLightTheme").is_some_and(|v| v != 0)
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
}
