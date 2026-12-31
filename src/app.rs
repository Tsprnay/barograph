//! The strip that lives inside the taskbar, its hover card, and the hidden host window.
//!
//! The strip is a layered child window of Shell_TrayWnd (one more per secondary
//! taskbar if enabled). It sits left of the notification area, close to it or to
//! other apps' taskbar widgets in the way (see placement.rs). Widgets that support the
//! Taskbar Widgets protocol share the taskbar by its layout instead (see protocol.rs).

use std::cell::RefCell;
use std::collections::HashMap;
use std::time::{Duration, Instant};

use crate::apps;
use crate::drives;
use crate::explorer::{Clock, Locator};
use crate::lang::{self, fill, t, tr};
use crate::metrics::{Data, Drive, Sample, Sampler};
use crate::monitors::{self, Monitor};
use crate::placement::{self, Fit, Settle, Slot, Span};
use crate::protocol::{Protocol, Spot};
use crate::render::{self, Canvas, FontKey, GraphStyle, Kind, Line, Rgb, Series, Text};
use crate::settings::{self, Display, Metric, Settings, Updates};
use crate::{package, updater};
use crate::util::{self, wide};
use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::Graphics::Dwm::{DWMWA_CLOAKED, DwmGetWindowAttribute};
use windows_sys::Win32::Graphics::Gdi::*;
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::System::Threading::GetCurrentProcessId;
use windows_sys::Win32::UI::HiDpi::GetDpiForWindow;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::*;
use windows_sys::Win32::UI::Shell::ShellExecuteW;
use windows_sys::Win32::UI::WindowsAndMessaging::*;

pub const WM_SAMPLE: u32 = WM_APP + 1;
const WM_PROTOCOL: u32 = WM_APP + 2;
const TIMER_RECONCILE: usize = 1;
const TIMER_CARD: usize = 2;
/// Looking after the strips is done along with a sample, to wake up less often. The
/// timer only steps in when samples are further apart than this.
const RECONCILE_MS: u32 = 900;
const CARD_DELAY_MS: u32 = 400;
/// How long a new strip stays hidden waiting for the clock's place.
const CLOCK_WAIT: Duration = Duration::from_secs(3);
const WM_MOUSELEAVE: u32 = 0x02A3;

const STRIP_CLASS: &str = "Barograph.Strip";
const CARD_CLASS: &str = "Barograph.Card";
const HOST_CLASS: &str = "Barograph.Host";

// Menu command ids.
const CMD_METRIC: u32 = 100;
const CMD_DRIVE: u32 = 110;
const CMD_NETWORK: u32 = 150;
const CMD_DISPLAY: u32 = 200;
const CMD_SIZE: u32 = 210;
const CMD_INTERVAL: u32 = 220;
const CMD_HISTORY: u32 = 230;
const CMD_STYLE: u32 = 240;
const CMD_COLORED: u32 = 245;
const CMD_PLATE: u32 = 246;
const CMD_BYTES: u32 = 250;
const CMD_BITS: u32 = 251;
const CMD_ALL_MONITORS: u32 = 260;
const CMD_RESET_POS: u32 = 270;
const CMD_TASKMGR: u32 = 271;
const CMD_AUTOSTART: u32 = 272;
const CMD_EXIT: u32 = 273;
const CMD_UPDATES: u32 = 290;
const CMD_CHECK_UPDATES: u32 = 295;
const CMD_MONITOR: u32 = 300;
const CMD_LANGUAGE: u32 = 1000;

const INTERVALS: [u32; 3] = [500, 1000, 2000];
const HISTORIES: [u32; 3] = [30, 60, 120];

/// The choices for the network, in the order of the menu.
fn network_choices() -> [(u32, usize); 5] {
    let (receive, send) = (Metric::Download.bit(), Metric::Upload.bit());
    [
        (0, t::NETWORK_OFF),
        (Metric::Network.bit(), t::ONE_GRAPH),
        (receive | send, t::TWO_GRAPHS),
        (receive, t::RECEIVE_ONLY),
        (send, t::SEND_ONLY),
    ]
}

fn network_bits() -> u32 {
    Metric::Network.bit() | Metric::Download.bit() | Metric::Upload.bit()
}

/// Network graphs never scale below this, so idle chatter stays a flat line.
const NET_FLOOR: f64 = 50_000.0;

thread_local! {
    static APP: RefCell<Option<App>> = const { RefCell::new(None) };
}

/// Runs `f` on the app state. Win32 calls can re-enter our window procedures
/// (SetWindowPos, DestroyWindow, menu loops); a re-entrant call just skips.
fn with_app<R>(f: impl FnOnce(&mut App) -> R) -> Option<R> {
    APP.with(|a| a.try_borrow_mut().ok().and_then(|mut g| g.as_mut().map(f)))
}

#[derive(Clone, Copy, Default)]
struct Rect {
    x: i32,
    y: i32,
    w: i32,
    h: i32,
}

impl Rect {
    fn contains(&self, x: i32, y: i32) -> bool {
        x >= self.x && y >= self.y && x < self.x + self.w && y < self.y + self.h
    }
}

#[derive(Clone, Copy)]
struct Tile {
    metric: Metric,
    rect: Rect,
    graph: Option<Rect>,
    /// Text column left edge (GraphAndValue / ValueOnly).
    text_x: i32,
    overlay: bool,
}

struct Strip {
    hwnd: HWND,
    bar: HWND,
    /// Id of the monitor its taskbar is on.
    monitor: String,
    /// The same monitor's name in the protocol.
    name: String,
    /// Logical width wanted and least width, for the protocol; None on a vertical taskbar.
    want: Option<(u32, u32)>,
    /// Placed by the protocol, so not dragged.
    placed: bool,
    created: Instant,
    dpi: u32,
    vertical: bool,
    size: (i32, i32),
    pos: (i32, i32),
    tiles: Vec<Tile>,
    settle: Settle,
    /// Free places along the bar, as last seen.
    slots: Vec<Slot>,
    fit: Fit,
    /// What is drawn now: the chosen look or a more compact one.
    look: Display,
    /// Picture on the screen, to skip drawing the same one again.
    shown: Vec<u32>,
}

impl Strip {
    fn px(&self, v: i32) -> i32 {
        px(v, self.dpi)
    }
}

fn px(v: i32, dpi: u32) -> i32 {
    (v as i64 * dpi as i64 / 96) as i32
}

/// Logical pixels for a room at least `physical` wide. The protocol rounds each edge of
/// a room on its own, which can take a pixel off, hence the one extra.
fn logical(physical: i32, dpi: u32) -> u32 {
    ((physical.max(0) as u32 + 1) * 96).div_ceil(dpi)
}

struct Drag {
    strip: HWND,
    vertical: bool,
    start: POINT,
    /// Where the strip ended when the drag began, and where it ends now.
    start_end: i32,
    end: i32,
    dpi: u32,
    moved: bool,
    /// False when the protocol places the strip: then it is only a click.
    movable: bool,
}

struct Hover {
    strip: HWND,
    tile: usize,
}

pub struct App {
    host: HWND,
    card: HWND,
    card_visible: bool,
    settings: Settings,
    sampler: Sampler,
    strips: Vec<Strip>,
    monitors: Vec<Monitor>,
    locator: Locator,
    protocol: Protocol,
    text: Text,
    /// Widths of the widest texts by metric, DPI, units and whether on the graph.
    widths: HashMap<(Metric, u32, bool, bool), i32>,
    reconciled: Instant,
    light: bool,
    hover: Option<Hover>,
    drag: Option<Drag>,
    msg_taskbar_created: u32,
    msg_shell_hook: u32,
}

/// Snapshot of the data a paint needs, copied out of the sampler's lock.
struct View {
    s: Vec<Sample>,
    total_rx: u64,
    total_tx: u64,
    ticks: u64,
}

impl View {
    fn take(d: &Data, n: usize) -> View {
        let skip = d.samples.len().saturating_sub(n);
        View { s: d.samples.iter().skip(skip).cloned().collect(), total_rx: d.total_rx, total_tx: d.total_tx, ticks: d.ticks }
    }
    fn last(&self) -> Sample {
        self.s.last().cloned().unwrap_or_default()
    }
}

/// What a tile shows: normalised series, value text, and the scale for rates.
struct TileData {
    series: Vec<(Vec<f32>, Line)>,
    /// Value lines. One for most metrics; network has receive and send.
    values: Vec<String>,
    scale: Option<f64>,
}

fn tile_data(m: Metric, v: &View, bits: bool) -> TileData {
    let pct = |x: f32| format!("{:.0}%", (x * 100.0).round());
    let last = v.last();
    let one = |f: &dyn Fn(&Sample) -> f32, val: String| TileData {
        series: vec![(v.s.iter().map(f).collect(), Line::Solid)],
        values: vec![val],
        scale: None,
    };
    let rates = |fs: &[(fn(&Sample) -> f64, Line)], values: Vec<String>| {
        let peak = v.s.iter().flat_map(|s| fs.iter().map(move |(f, _)| f(s))).fold(0.0, f64::max);
        let scale = render::nice_ceiling(peak.max(NET_FLOOR));
        TileData {
            series: fs.iter().map(|(f, l)| (v.s.iter().map(|s| (f(s) / scale) as f32).collect(), *l)).collect(),
            values,
            scale: Some(scale),
        }
    };
    match m {
        Metric::Cpu => one(&|s| s.cpu, pct(last.cpu)),
        Metric::Memory => one(&|s| s.mem, pct(last.mem)),
        Metric::Disk => one(&|s| s.disk.active, pct(last.disk.active)),
        Metric::Drive(l) => one(
            &|s| s.drive(l).map_or(0.0, |d| d.active),
            last.drive(l).map_or_else(|| "—".into(), |d| pct(d.active)),
        ),
        Metric::Gpu => one(&|s| s.gpu.unwrap_or(0.0), last.gpu.map(pct).unwrap_or_else(|| "—".into())),
        Metric::Network => rates(
            &[(|s| s.rx, Line::Solid), (|s| s.tx, Line::Dashed)],
            vec![format!("↓ {}", util::rate(last.rx, bits)), format!("↑ {}", util::rate(last.tx, bits))],
        ),
        Metric::Download => rates(&[(|s| s.rx, Line::Solid)], vec![util::rate(last.rx, bits)]),
        Metric::Upload => rates(&[(|s| s.tx, Line::Dashed)], vec![util::rate(last.tx, bits)]),
    }
}

/// Windows tells only administrators which app uses the network or the disk.
fn lists_apps(m: Metric) -> bool {
    matches!(m, Metric::Cpu | Metric::Memory | Metric::Gpu)
}

fn metric_color(m: Metric, light: bool) -> Rgb {
    match (m, light) {
        (Metric::Cpu, true) => Rgb(17, 125, 187),
        (Metric::Cpu, false) => Rgb(64, 172, 240),
        (Metric::Memory, true) => Rgb(139, 18, 174),
        (Metric::Memory, false) => Rgb(196, 120, 240),
        (Metric::Disk | Metric::Drive(_), true) => Rgb(77, 166, 12),
        (Metric::Disk | Metric::Drive(_), false) => Rgb(124, 206, 72),
        (Metric::Network | Metric::Download | Metric::Upload, true) => Rgb(167, 79, 1),
        (Metric::Network | Metric::Download | Metric::Upload, false) => Rgb(240, 146, 56),
        (Metric::Gpu, true) => Rgb(0, 134, 146),
        (Metric::Gpu, false) => Rgb(70, 202, 216),
    }
}

fn fg(light: bool) -> Rgb {
    if light { Rgb(0, 0, 0) } else { Rgb(255, 255, 255) }
}

fn bg(light: bool) -> Rgb {
    if light { Rgb(243, 243, 243) } else { Rgb(32, 32, 32) }
}

// Font sizes in 96-DPI pixels.
fn f_caption(dpi: u32) -> FontKey {
    FontKey { px: px(11, dpi), bold: false }
}
fn f_value(dpi: u32) -> FontKey {
    FontKey { px: px(12, dpi), bold: false }
}
fn f_net(dpi: u32) -> FontKey {
    FontKey { px: px(12, dpi), bold: false }
}
fn f_overlay(dpi: u32) -> FontKey {
    FontKey { px: px(11, dpi), bold: false }
}

/// The notification area, or on Windows 10 the clock of a secondary taskbar.
fn tray_window(bar: HWND) -> Option<HWND> {
    ["TrayNotifyWnd", "ClockButton"].iter().find_map(|cls| {
        let w = unsafe { FindWindowExW(bar, std::ptr::null_mut(), wide(cls).as_ptr(), std::ptr::null()) };
        (!w.is_null() && unsafe { IsWindowVisible(w) } != 0).then_some(w)
    })
}

fn hwnd_pid(h: HWND) -> u32 {
    let mut pid = 0;
    unsafe { GetWindowThreadProcessId(h, &mut pid) };
    pid
}

fn window_rect(h: HWND) -> RECT {
    let mut r: RECT = unsafe { std::mem::zeroed() };
    unsafe { GetWindowRect(h, &mut r) };
    r
}

/// Hidden by the window manager although formally visible (suspended store apps).
fn cloaked(h: HWND) -> bool {
    let mut v = 0u32;
    let r = unsafe { DwmGetWindowAttribute(h, DWMWA_CLOAKED as u32, &mut v as *mut u32 as *mut _, 4) };
    r == 0 && v != 0
}

impl App {
    // ------------------------------------------------------------ taskbars

    /// Every taskbar with the id of its monitor, the main one first.
    fn taskbars(&mut self) -> Vec<(HWND, String)> {
        let mut bars: Vec<HWND> = Vec::new();
        unsafe {
            let main = FindWindowW(wide("Shell_TrayWnd").as_ptr(), std::ptr::null());
            if main.is_null() {
                return Vec::new();
            }
            bars.push(main);
            let cls = wide("Shell_SecondaryTrayWnd");
            let mut prev: HWND = std::ptr::null_mut();
            loop {
                prev = FindWindowExW(std::ptr::null_mut(), prev, cls.as_ptr(), std::ptr::null());
                if prev.is_null() {
                    break;
                }
                bars.push(prev);
            }
            bars.retain(|b| IsWindowVisible(*b) != 0);
        }
        let on: Vec<(HWND, String)> = bars.into_iter().map(|b| (b, monitors::gdi_name(b))).collect();
        if on.iter().any(|(_, gdi)| monitors::find(&self.monitors, gdi).is_none()) {
            self.monitors = monitors::list();
        }
        on.into_iter()
            .map(|(b, gdi)| {
                let id = monitors::find(&self.monitors, &gdi).map(|m| m.id.clone());
                (b, id.unwrap_or(gdi))
            })
            .collect()
    }

    /// Makes the set of strips match the taskbars, then places them.
    fn reconcile(&mut self) {
        self.reconciled = Instant::now();
        unsafe { SetTimer(self.host, TIMER_RECONCILE, RECONCILE_MS + 300, None) };
        let all = self.taskbars();
        for (_, id) in &all {
            self.settings.monitor_mut(id); // read from the registry once
        }
        let mut bars: Vec<(HWND, String)> = all.iter().filter(|(_, id)| !self.settings.monitor(id).hidden).cloned().collect();
        if bars.is_empty() {
            // The only monitors left are switched off. Without a strip there would be
            // no menu to switch one back on, so the main one is shown regardless.
            bars.extend(all.into_iter().take(1));
        }

        // Drop strips whose taskbar went away (Explorer restart, monitor unplugged).
        let mut i = 0;
        while i < self.strips.len() {
            let s = &self.strips[i];
            let alive = unsafe { IsWindow(s.hwnd) != 0 && GetParent(s.hwnd) == s.bar };
            if !alive || !bars.iter().any(|(b, id)| *b == s.bar && *id == s.monitor) {
                let s = self.strips.remove(i);
                if unsafe { IsWindow(s.hwnd) } != 0 {
                    unsafe { DestroyWindow(s.hwnd) };
                }
                if self.hover.as_ref().is_some_and(|h| h.strip == s.hwnd) {
                    self.hover = None;
                    self.hide_card();
                }
            } else {
                i += 1;
            }
        }

        self.locator.watch(bars.iter().map(|(b, _)| *b as isize).collect());

        for (bar, monitor) in bars {
            if self.strips.iter().any(|s| s.bar == bar) {
                continue;
            }
            let hwnd = unsafe {
                CreateWindowExW(
                    WS_EX_LAYERED | WS_EX_NOACTIVATE,
                    wide(STRIP_CLASS).as_ptr(),
                    wide("Barograph").as_ptr(),
                    WS_CHILD | WS_CLIPSIBLINGS,
                    0,
                    0,
                    1,
                    1,
                    bar,
                    std::ptr::null_mut(),
                    GetModuleHandleW(std::ptr::null()),
                    std::ptr::null(),
                )
            };
            if hwnd.is_null() {
                continue;
            }
            self.strips.push(Strip {
                hwnd,
                bar,
                monitor,
                name: taskbar_widgets::monitor_name(unsafe { MonitorFromWindow(bar, MONITOR_DEFAULTTONEAREST) }),
                want: None,
                placed: false,
                created: Instant::now(),
                dpi: 0, // unknown until placed
                vertical: false,
                size: (0, 0),
                pos: (i32::MIN, i32::MIN),
                tiles: Vec::new(),
                settle: Settle::default(),
                slots: Vec::new(),
                fit: Fit::default(),
                look: self.settings.display,
                shown: Vec::new(),
            });
        }

        let light = settings::taskbar_is_light();
        let theme_changed = light != self.light;
        self.light = light;
        for i in 0..self.strips.len() {
            let resized = self.place(i);
            if resized || theme_changed {
                self.paint(i);
            }
        }
        self.send_wants();
    }

    /// Tells the protocol the widths of the strips there are now.
    fn send_wants(&self) {
        self.protocol.want(self.strips.iter().filter_map(|s| s.want.map(|w| (s.name.clone(), w))).collect());
    }

    /// Lays out tiles in the given look for the taskbar's size; returns the strip size.
    fn layout(&mut self, i: usize, bar_w: i32, bar_h: i32, (display, graph_size): (Display, u32)) -> (i32, i32) {
        let dpi = self.strips[i].dpi;
        let vertical = self.strips[i].vertical;
        let p = |v| px(v, dpi);
        let st = &self.settings;
        let metrics = st.enabled();
        let mut tiles = Vec::new();
        self.strips[i].look = display;

        if vertical {
            // Column: full-width graphs stacked, values drawn on the graphs.
            let w = (bar_w - p(8)).max(p(16));
            let gh = p(30);
            let mut y = p(4);
            for m in metrics {
                let graph = (display != Display::ValueOnly).then_some(Rect { x: p(4), y, w, h: gh });
                tiles.push(Tile {
                    metric: m,
                    rect: Rect { x: p(4), y, w, h: gh },
                    graph,
                    text_x: p(6),
                    overlay: display != Display::GraphOnly,
                });
                y += gh + p(6);
            }
            self.strips[i].tiles = tiles;
            return (bar_w, y - p(6) + p(4));
        }

        let gw = [p(36), p(52), p(76)][graph_size as usize];
        let gh = (bar_h - p(14)).clamp(p(16), p(34));
        let gy = (bar_h - gh) / 2;
        let bits = st.bits;
        let mut x = p(6);
        for m in metrics {
            let mut w = 0;
            let mut graph = None;
            if display != Display::ValueOnly {
                // Values written on the graph must fit inside it.
                let gw = if display == Display::ValueOnGraph {
                    gw.max(self.overlay_width(m, dpi, bits) + p(8))
                } else {
                    gw
                };
                graph = Some(Rect { x, y: gy, w: gw, h: gh });
                w = gw;
            }
            let mut text_x = x;
            if matches!(display, Display::GraphAndValue | Display::ValueOnly) {
                if graph.is_some() {
                    w += p(6);
                }
                text_x = x + w;
                w += self.text_width(m, dpi, bits);
            }
            tiles.push(Tile {
                metric: m,
                rect: Rect { x, y: 0, w, h: bar_h },
                graph,
                text_x,
                overlay: display == Display::ValueOnGraph,
            });
            x += w + p(14);
        }
        self.strips[i].tiles = tiles;
        (x - p(14) + p(6), bar_h)
    }

    /// Widest text a tile can show, so the strip keeps a steady width.
    fn text_width(&mut self, m: Metric, dpi: u32, bits: bool) -> i32 {
        if let Some(w) = self.widths.get(&(m, dpi, bits, false)) {
            return *w;
        }
        let w = self.measure_text(m, dpi, bits);
        self.widths.insert((m, dpi, bits, false), w);
        w
    }

    /// Widest value drawn on top of a graph.
    fn overlay_width(&mut self, m: Metric, dpi: u32, bits: bool) -> i32 {
        if let Some(w) = self.widths.get(&(m, dpi, bits, true)) {
            return *w;
        }
        let w = self.measure_overlay(m, dpi, bits);
        self.widths.insert((m, dpi, bits, true), w);
        w
    }

    fn measure_text(&mut self, m: Metric, dpi: u32, bits: bool) -> i32 {
        let widest_rate = |t: &mut Text, prefix: &str, k: FontKey| {
            [888e3, 888e6, 888e9]
                .iter()
                .map(|v| t.measure(&format!("{prefix}{}", util::rate(*v / if bits { 8.0 } else { 1.0 }, bits)), k).0)
                .max()
                .unwrap_or(0)
        };
        let cap = self.text.measure(&m.caption(), f_caption(dpi)).0;
        let val = match m {
            Metric::Network => return widest_rate(&mut self.text, "↓ ", f_net(dpi)),
            Metric::Download | Metric::Upload => widest_rate(&mut self.text, "", f_value(dpi)),
            _ => self.text.measure("100%", f_value(dpi)).0,
        };
        cap.max(val)
    }

    fn measure_overlay(&mut self, m: Metric, dpi: u32, bits: bool) -> i32 {
        let k = f_overlay(dpi);
        let prefix = if m == Metric::Network { "↓ " } else { "" };
        match m {
            Metric::Network | Metric::Download | Metric::Upload => [888e3, 888e6, 888e9]
                .iter()
                .map(|v| self.text.measure(&format!("{prefix}{}", util::rate(*v / if bits { 8.0 } else { 1.0 }, bits)), k).0)
                .max()
                .unwrap_or(0),
            _ => self.text.measure("100%", k).0,
        }
    }

    /// Positions strip `i`; returns true if its size changed (needs repaint).
    fn place(&mut self, i: usize) -> bool {
        let (bar, hwnd) = (self.strips[i].bar, self.strips[i].hwnd);
        let mut client: RECT = unsafe { std::mem::zeroed() };
        unsafe { GetClientRect(bar, &mut client) };
        let (bw, bh) = (client.right, client.bottom);
        if bw <= 0 || bh <= 0 {
            return false;
        }
        let mut origin = POINT { x: 0, y: 0 };
        unsafe { ClientToScreen(bar, &mut origin) };
        let dpi = unsafe { GetDpiForWindow(bar) }.max(96);
        let vertical = bh > bw;
        let changed_mode = dpi != self.strips[i].dpi || vertical != self.strips[i].vertical;
        self.strips[i].dpi = dpi;
        self.strips[i].vertical = vertical;
        if changed_mode {
            self.strips[i].settle = Settle::default();
            self.strips[i].pos = (i32::MIN, i32::MIN);
        }
        // All looks from the chosen one to the most compact; a column has only the first.
        let mut looks = self.settings.looks();
        if vertical {
            looks.truncate(1);
        }
        let widths: Vec<i32> = looks.iter().map(|l| self.layout(i, bw, bh, *l).0).collect();
        let level = self.strips[i].fit.level.min(looks.len() - 1);
        let (mut w, mut h) = self.layout(i, bw, bh, looks[level]);
        let parts = self.locator.get(bar as isize);
        let p = |v| px(v, dpi);

        // The protocol knows only horizontal taskbars.
        let (most, least) = (widths.iter().max().copied().unwrap_or(0), widths.iter().min().copied().unwrap_or(0));
        self.strips[i].want = (!vertical).then(|| (logical(most, dpi), logical(least, dpi)));
        self.send_wants();
        let spot = if vertical { Spot::Unknown } else { self.protocol.spot(bar as isize) };
        self.strips[i].placed = matches!(spot, Spot::At(..));
        match spot {
            Spot::Unknown => {}
            Spot::Hidden => {
                let s = &mut self.strips[i];
                if s.pos != (i32::MIN, i32::MIN) {
                    s.pos = (i32::MIN, i32::MIN);
                    unsafe { ShowWindow(hwnd, SW_HIDE) };
                }
                return false;
            }
            // The room the shared layout gave the strip: the widest look that fits, next
            // to the tray side of it. Narrows at once, widens only after a while.
            Spot::At(left, right) => {
                if self.strips[i].fit.update(&widths, Some(right - left), 0, Instant::now()) {
                    (w, h) = self.layout(i, bw, bh, looks[self.strips[i].fit.level]);
                }
                return self.show(i, (right - origin.x - w, 0), (w, h), changed_mode);
            }
        }

        // Anchor: just before the notification area, or the clock where there is none.
        let (far, far_end) = if vertical { (origin.y, bh) } else { (origin.x, bw) };
        let tray_edge = match tray_window(bar) {
            Some(tray) => {
                let r = window_rect(tray);
                (if vertical { r.top } else { r.left }) - far
            }
            None => match parts.map(|p| p.clock) {
                Some(Clock::At(x, y)) => (if vertical { y } else { x }) - far,
                Some(Clock::Absent) => far_end - p(8),
                // Better shown a moment later than in the wrong place first.
                None if self.strips[i].created.elapsed() < CLOCK_WAIT => return false,
                None => far_end - p(if vertical { 110 } else { 84 }),
            },
        };
        let mut along = if vertical { h } else { w };
        let limit = if vertical { bh } else { bw };
        let edge = tray_edge - p(2);
        let dragged = self.drag.as_ref().filter(|d| d.strip == hwnd && d.moved).map(|d| d.end);
        let end = match dragged {
            Some(end) => end,
            None => {
                let widgets = self.foreign_widgets(bar, origin, vertical);
                let slots = placement::slots(edge, along, p(2), &widgets);
                let order = self.settings.monitor(&self.strips[i].monitor).order as usize;
                let s = &mut self.strips[i];
                let distance = s.settle.update(edge - placement::choose(&slots, order), Instant::now());
                s.slots = slots;
                edge - distance
            }
        };
        if !vertical && dragged.is_none() {
            // Buttons wholly on the far side of the strip are not in the way.
            let space = parts.and_then(|p| p.apps).filter(|r| r.left - origin.x < end).map(|r| end - (r.right - origin.x) - p(4));
            if self.strips[i].fit.update(&widths, space, p(24), Instant::now()) {
                (w, h) = self.layout(i, bw, bh, looks[self.strips[i].fit.level]);
                along = w;
            }
        }
        let start = end.clamp(along, limit) - along;
        let pos = if vertical { (0, start) } else { (start, 0) };
        self.show(i, pos, (w, h), changed_mode)
    }

    /// Moves strip `i` to `(x, y)` in its taskbar; returns true if its size changed.
    fn show(&mut self, i: usize, (x, y): (i32, i32), (w, h): (i32, i32), changed_mode: bool) -> bool {
        let (bar, hwnd) = (self.strips[i].bar, self.strips[i].hwnd);
        let s = &mut self.strips[i];
        let resized = s.size != (w, h) || changed_mode;
        if changed_mode {
            self.locator.poke();
        }
        let moved = s.pos != (x, y);
        let covered = Self::covered(hwnd, bar);
        if resized || moved || covered {
            s.size = (w, h);
            s.pos = (x, y);
            unsafe {
                SetWindowPos(hwnd, HWND_TOP, x, y, w, h, SWP_NOACTIVATE | SWP_SHOWWINDOW);
            }
        }
        resized
    }

    /// Other apps' widgets on the bar: visible windows that belong neither to Explorer
    /// nor to us, either inside the taskbar or floating over it.
    fn foreign_widgets(&self, bar: HWND, origin: POINT, vertical: bool) -> Vec<Span> {
        let explorer = hwnd_pid(bar);
        let me = unsafe { GetCurrentProcessId() };
        let b = window_rect(bar);
        let bar_len = if vertical { b.bottom - b.top } else { b.right - b.left };
        let mut out = Vec::new();
        let mut consider = |w: HWND| {
            let pid = hwnd_pid(w);
            if pid == explorer || pid == me || unsafe { IsWindowVisible(w) } == 0 {
                return;
            }
            let r = window_rect(w);
            // Entirely on the bar: a window that merely reaches over it is no widget.
            if r.left < b.left || r.right > b.right || r.top < b.top || r.bottom > b.bottom {
                return;
            }
            let span = if vertical { (r.top - origin.y, r.bottom - origin.y) } else { (r.left - origin.x, r.right - origin.x) };
            let (len, across) = if vertical { (span.1 - span.0, r.right - r.left) } else { (span.1 - span.0, r.bottom - r.top) };
            // Skips helper windows of a few pixels and anything too long for a widget.
            if len >= 8 && across >= 8 && len <= bar_len / 3 && !cloaked(w) {
                out.push(span);
            }
        };
        unsafe {
            let mut c = GetWindow(bar, GW_CHILD);
            while !c.is_null() {
                consider(c);
                c = GetWindow(c, GW_HWNDNEXT);
            }
            // Floating ones have to be topmost to show over the taskbar, and topmost
            // windows come first. The cap guards against the order changing as we walk.
            let mut w = GetTopWindow(std::ptr::null_mut());
            for _ in 0..1000 {
                if w.is_null() || GetWindowLongW(w, GWL_EXSTYLE) as u32 & WS_EX_TOPMOST == 0 {
                    break;
                }
                consider(w);
                w = GetWindow(w, GW_HWNDNEXT);
            }
        }
        // Explorer's Widgets button sits next to the tray when the taskbar is aligned left.
        if let Some(r) = self.locator.get(bar as isize).and_then(|p| p.widgets) {
            let span = if vertical { (r.top - origin.y, r.bottom - origin.y) } else { (r.left - origin.x, r.right - origin.x) };
            out.push(span);
        }
        out
    }

    /// True if an Explorer window (the XAML taskbar content) sits above the strip.
    fn covered(hwnd: HWND, bar: HWND) -> bool {
        let explorer = hwnd_pid(bar);
        let mine = window_rect(hwnd);
        unsafe {
            let mut w = GetWindow(hwnd, GW_HWNDPREV);
            while !w.is_null() {
                if hwnd_pid(w) == explorer && IsWindowVisible(w) != 0 {
                    let r = window_rect(w);
                    if r.left < mine.right && r.right > mine.left && r.top < mine.bottom && r.bottom > mine.top {
                        return true;
                    }
                }
                w = GetWindow(w, GW_HWNDPREV);
            }
        }
        false
    }

    // ------------------------------------------------------------ painting

    fn view(&self, n: usize) -> View {
        let d = self.sampler.data.lock().unwrap_or_else(|e| e.into_inner());
        View::take(&d, n)
    }

    /// A full-screen window (a game, a video) hides the taskbar strip `i` is on.
    fn buried(&self, i: usize) -> bool {
        let s = &self.strips[i];
        unsafe {
            let front = GetForegroundWindow();
            if front.is_null() || front == s.bar {
                return false;
            }
            let mut mi: MONITORINFO = std::mem::zeroed();
            mi.cbSize = std::mem::size_of::<MONITORINFO>() as u32;
            if GetMonitorInfoW(MonitorFromWindow(s.bar, MONITOR_DEFAULTTONEAREST), &mut mi) == 0 {
                return false;
            }
            let (f, m) = (window_rect(front), mi.rcMonitor);
            if f.left > m.left || f.top > m.top || f.right < m.right || f.bottom < m.bottom {
                return false;
            }
            // Covering the monitor is not enough: the taskbar may still be on top of it.
            let r = window_rect(s.hwnd);
            let at = WindowFromPoint(POINT { x: (r.left + r.right) / 2, y: (r.top + r.bottom) / 2 });
            !at.is_null() && GetAncestor(at, GA_ROOT) == front
        }
    }

    fn seen(&self) -> Vec<HWND> {
        (0..self.strips.len()).filter(|i| !self.buried(*i)).map(|i| self.strips[i].hwnd).collect()
    }

    /// A new sample arrived. Strips nobody can see are left alone.
    fn on_sample(&mut self) {
        let seen = self.seen();
        if seen.is_empty() && !self.strips.is_empty() {
            return;
        }
        if self.reconciled.elapsed() >= Duration::from_millis(RECONCILE_MS as u64) {
            self.reconcile();
        }
        for i in 0..self.strips.len() {
            if seen.contains(&self.strips[i].hwnd) {
                self.paint(i);
            }
        }
        if self.card_visible {
            self.paint_card();
        }
    }

    fn paint_all(&mut self) {
        for i in 0..self.strips.len() {
            self.paint(i);
        }
        if self.card_visible {
            self.paint_card();
        }
    }

    fn paint(&mut self, i: usize) {
        let (w, h) = self.strips[i].size;
        if w <= 0 || h <= 0 {
            return;
        }
        let points = self.settings.history as usize;
        let view = self.view(points);
        let light = self.light;
        let st = self.settings.clone();
        let s = &self.strips[i];
        let dpi = s.dpi;
        let p = |v| px(v, dpi);
        let hover = self.hover.as_ref().filter(|hv| hv.strip == s.hwnd).map(|hv| hv.tile);
        let tiles = s.tiles.clone();
        let hwnd = s.hwnd;
        let vertical = s.vertical;
        let look = s.look;

        let mut c = Canvas::new(w, h);
        // Alpha 1/255 everywhere: invisible, but keeps the whole strip clickable
        // (fully transparent pixels of a layered window let clicks through).
        c.fill(0, 0, w, h, Rgb(0, 0, 0), 1.0 / 255.0);
        let fgc = fg(light);
        if st.plate {
            if vertical {
                c.round_rect(p(2), 0, w - p(4), h, p(4) as f32, bg(light), 0.85);
            } else {
                c.round_rect(0, p(4), w, h - p(8), p(4) as f32, bg(light), 0.85);
            }
        }
        for (ti, t) in tiles.iter().enumerate() {
            if Some(ti) == hover {
                let r = t.rect;
                if vertical {
                    c.round_rect(r.x - p(2), r.y - p(2), r.w + p(4), r.h + p(4), p(4) as f32, fgc, 0.09);
                } else {
                    c.round_rect(r.x - p(4), p(4), r.w + p(8), h - p(8), p(4) as f32, fgc, 0.09);
                }
            }
            let data = tile_data(t.metric, &view, st.bits);
            let color = if st.colored { metric_color(t.metric, light) } else { fgc };
            if let Some(g) = t.graph {
                let series: Vec<Series> = data.series.iter().map(|(v, l)| Series { values: v, line: *l }).collect();
                let style = GraphStyle { color, kind: Kind::from_u32(st.style), unit: dpi as f32 / 96.0 };
                render::graph(&mut c, g.x, g.y, g.w, g.h, &series, points, view.ticks, &style);
            }
            if t.overlay {
                // Values written on the graph with a halo for contrast.
                let base = t.graph.unwrap_or(t.rect);
                let mut y = base.y + p(2);
                let k = f_overlay(dpi);
                let halo = if light { Rgb(255, 255, 255) } else { Rgb(0, 0, 0) };
                for v in &data.values {
                    let m = self.text.mask(v, k);
                    c.draw_mask_halo(base.x + p(3), y, &m, fgc, halo);
                    y += m.h - p(1);
                }
            } else if matches!(look, Display::GraphAndValue | Display::ValueOnly) {
                // Caption above the value, or receive/send lines for network.
                let mut lines: Vec<(String, FontKey, f32)> = Vec::new();
                if t.metric == Metric::Network {
                    for v in &data.values {
                        lines.push((v.clone(), f_net(dpi), 1.0));
                    }
                } else {
                    lines.push((t.metric.caption(), f_caption(dpi), 0.72));
                    lines.push((data.values[0].clone(), f_value(dpi), 1.0));
                }
                let masks: Vec<_> = lines.iter().map(|(s, k, a)| (self.text.mask(s, *k), *a)).collect();
                let gap = -p(2);
                let total: i32 = masks.iter().map(|(m, _)| m.h).sum::<i32>() + gap * (masks.len() as i32 - 1);
                let mut y = (h - total) / 2;
                for (m, a) in &masks {
                    c.draw_mask(t.text_x - 1, y, m, fgc, *a);
                    y += m.h + gap;
                }
            }
        }
        let s = &mut self.strips[i];
        if s.shown != c.px && c.present(hwnd) {
            s.shown = c.px;
        }
    }

    // ------------------------------------------------------------ hover card

    fn hovered_tile(&self) -> Option<(&Strip, Tile)> {
        let h = self.hover.as_ref()?;
        let s = self.strips.iter().find(|s| s.hwnd == h.strip)?;
        Some((s, *s.tiles.get(h.tile)?))
    }

    fn paint_card(&mut self) {
        let Some((strip, tile)) = self.hovered_tile() else {
            self.hide_card();
            return;
        };
        let dpi = strip.dpi;
        let vertical = strip.vertical;
        let strip_hwnd = strip.hwnd;
        let p = |v| px(v, dpi);
        let light = self.light;
        let points = (self.settings.history as usize).max(60);
        let view = self.view(points);
        let m = tile.metric;
        let data = tile_data(m, &view, self.settings.bits);
        let last = view.last();
        let bits = self.settings.bits;
        let color = metric_color(m, light);
        let fgc = fg(light);

        let pct = |x: f32| format!("{:.0}%", (x * 100.0).round());
        let rows: Vec<(&str, String)> = match m {
            Metric::Cpu => vec![(tr(t::USAGE), pct(last.cpu))],
            Metric::Memory => vec![
                (tr(t::IN_USE), util::gb(last.mem_used)),
                (tr(t::AVAILABLE), util::gb(last.mem_total.saturating_sub(last.mem_used))),
                (tr(t::TOTAL), util::gb(last.mem_total)),
            ],
            Metric::Disk | Metric::Drive(_) => {
                let d = if let Metric::Drive(l) = m { last.drive(l) } else { Some(last.disk) };
                let value = |f: &dyn Fn(Drive) -> String| d.map_or_else(|| "—".into(), f);
                vec![
                    (tr(t::ACTIVE_TIME), value(&|d| pct(d.active))),
                    (tr(t::READ), value(&|d| util::rate(d.read, false))),
                    (tr(t::WRITE), value(&|d| util::rate(d.write, false))),
                ]
            }
            Metric::Network | Metric::Download | Metric::Upload => vec![
                (tr(t::RECEIVE), util::rate(last.rx, bits)),
                (tr(t::SEND), util::rate(last.tx, bits)),
                (tr(t::RECEIVED_SINCE_START), bytes(view.total_rx)),
                (tr(t::SENT_SINCE_START), bytes(view.total_tx)),
            ],
            Metric::Gpu => match last.gpu {
                Some(g) => vec![(tr(t::USAGE_BUSIEST_ENGINE), pct(g))],
                None => vec![(tr(t::GPU_UNAVAILABLE), String::new())],
            },
        };
        let headline = match m {
            Metric::Network => format!("{}  {}", data.values[0], data.values[1]),
            _ => data.values[0].clone(),
        };
        let seconds = points as u32 * self.settings.interval_ms / 1000;
        let period = fill(t::CARD_PERIOD, &[&seconds]);
        let scale_text = match data.scale {
            Some(s) => format!("{period} · {}", fill(t::CARD_SCALE, &[&util::rate(s, bits)])),
            None => format!("{period} · 0–100%"),
        };
        let title = m.title();
        // None: no list for this metric. Empty: not there yet.
        let apps: Option<Vec<(String, String)>> = (lists_apps(m) && !(m == Metric::Gpu && last.gpu.is_none())).then(|| {
            let d = self.sampler.data.lock().unwrap_or_else(|e| e.into_inner());
            let top = d.top.as_ref().filter(|t| t.metric == m).map(|t| t.apps.clone()).unwrap_or_default();
            let value = |v: f64| if m == Metric::Memory { util::memory(v as u64) } else { format!("{:.1}%", v * 100.0) };
            top.into_iter().map(|(name, v)| (name, value(v))).collect()
        });

        let k_title = FontKey { px: p(14), bold: false };
        let k_row = FontKey { px: p(12), bold: false };
        let k_small = FontKey { px: p(11), bold: false };
        let pad = p(12);
        let w = p(280);
        let gh = p(84);
        let title_m = self.text.mask(&title, k_title);
        let head_m = self.text.mask(&headline, k_title);
        let scale_m = self.text.mask(&scale_text, k_small);
        let row_h = self.text.measure("Ag", k_row).1;
        let h = pad + title_m.h + p(8) + gh + p(4) + scale_m.h + p(6) + rows.len() as i32 * (row_h + p(2)) + pad - p(2);
        // Always the full list's height, so the card does not jump.
        let rule_h = p(9);
        let h = h + if apps.is_some() { rule_h + apps::TOP as i32 * (row_h + p(2)) } else { 0 };

        let mut c = Canvas::new(w, h);
        c.round_rect(0, 0, w, h, p(8) as f32, bg(light), 0.97);
        c.round_rect_outline(0, 0, w, h, p(8) as f32, fgc, if light { 0.14 } else { 0.2 });
        let mut y = pad;
        c.draw_mask(pad, y, &title_m, fgc, 1.0);
        c.draw_mask(w - pad - head_m.w, y, &head_m, color, 1.0);
        y += title_m.h + p(8);
        let series: Vec<Series> = data.series.iter().map(|(v, l)| Series { values: v, line: *l }).collect();
        let kind = Kind::from_u32(self.settings.style);
        let style = GraphStyle { color, kind, unit: dpi as f32 / 96.0 };
        if kind != Kind::Classic {
            // A faint baseline so a quiet graph still reads as a graph.
            c.fill(pad, y + gh - 1, w - 2 * pad, 1, fgc, 0.12);
        }
        render::graph(&mut c, pad, y, w - 2 * pad, gh, &series, points, view.ticks, &style);
        y += gh + p(4);
        c.draw_mask(pad, y, &scale_m, fgc, 0.6);
        y += scale_m.h + p(6);
        for (label, value) in &rows {
            let lm = self.text.mask(label, k_row);
            c.draw_mask(pad, y, &lm, fgc, 0.7);
            if !value.is_empty() {
                let vm = self.text.mask(value, k_row);
                c.draw_mask(w - pad - vm.w, y, &vm, fgc, 1.0);
            }
            y += row_h + p(2);
        }
        if let Some(apps) = &apps {
            c.fill(pad, y + rule_h / 2 - p(1), w - 2 * pad, 1, fgc, 0.12);
            y += rule_h;
            for (name, value) in apps {
                let vm = self.text.mask(value, k_row);
                let name = self.shorten(name, k_row, w - 2 * pad - vm.w - p(12));
                let nm = self.text.mask(&name, k_row);
                c.draw_mask(pad, y, &nm, fgc, 0.7);
                c.draw_mask(w - pad - vm.w, y, &vm, fgc, 1.0);
                y += row_h + p(2);
            }
        }

        // Next to the tile, on the screen side of the taskbar.
        let sr = window_rect(strip_hwnd);
        let (tx, ty, tw, th) = (sr.left + tile.rect.x, sr.top + tile.rect.y, tile.rect.w, tile.rect.h);
        let mon = unsafe {
            let mut mi: MONITORINFO = std::mem::zeroed();
            mi.cbSize = std::mem::size_of::<MONITORINFO>() as u32;
            GetMonitorInfoW(MonitorFromWindow(strip_hwnd, MONITOR_DEFAULTTONEAREST), &mut mi);
            mi.rcMonitor
        };
        let gap = p(10);
        let (mut cx, mut cy);
        if vertical {
            cy = ty + th / 2 - h / 2;
            cx = if sr.left - mon.left > mon.right - sr.right { sr.left - w - gap } else { sr.right + gap };
        } else {
            cx = tx + tw / 2 - w / 2;
            cy = if sr.top - mon.top > mon.bottom - sr.bottom { sr.top - h - gap } else { sr.bottom + gap };
        }
        cx = cx.clamp(mon.left + p(8), (mon.right - w - p(8)).max(mon.left));
        cy = cy.clamp(mon.top, (mon.bottom - h).max(mon.top));
        unsafe {
            SetWindowPos(self.card, HWND_TOPMOST, cx, cy, w, h, SWP_NOACTIVATE);
        }
        c.present(self.card);
        if !self.card_visible {
            unsafe { ShowWindow(self.card, SW_SHOWNOACTIVATE) };
            self.card_visible = true;
        }
    }

    /// `text` cut off with an ellipsis if it is wider than `room`.
    fn shorten(&mut self, text: &str, k: FontKey, room: i32) -> String {
        if self.text.measure(text, k).0 <= room {
            return text.to_string();
        }
        let mut s = text.to_string();
        while s.pop().is_some() && self.text.measure(&format!("{s}…"), k).0 > room {}
        s + "…"
    }

    /// Has the apps listed that belong on the card of the hovered tile.
    fn list_apps(&self) {
        self.sampler.top(self.hovered_tile().map(|(_, t)| t.metric).filter(|m| lists_apps(*m)));
    }

    fn hide_card(&mut self) {
        self.list_apps();
        unsafe { KillTimer(self.host, TIMER_CARD) };
        if self.card_visible {
            unsafe { ShowWindow(self.card, SW_HIDE) };
            self.card_visible = false;
        }
    }

    // ------------------------------------------------------------ input

    fn strip_index(&self, hwnd: HWND) -> Option<usize> {
        self.strips.iter().position(|s| s.hwnd == hwnd)
    }

    fn on_mouse_move(&mut self, hwnd: HWND, x: i32, y: i32) {
        if let Some(d) = &mut self.drag {
            let mut pt = POINT { x: 0, y: 0 };
            unsafe { GetCursorPos(&mut pt) };
            let delta = if d.vertical { pt.y - d.start.y } else { pt.x - d.start.x };
            let started = d.movable && !d.moved && delta.abs() >= px(4, d.dpi);
            if started {
                d.moved = true;
            }
            d.end = d.start_end + delta;
            let (moved, strip) = (d.moved, d.strip);
            if started {
                self.hover = None;
                self.hide_card();
            }
            if moved && let Some(i) = self.strip_index(strip) {
                self.place(i);
            }
            return;
        }
        let Some(i) = self.strip_index(hwnd) else { return };
        let tile = self.strips[i].tiles.iter().position(|t| {
            let r = t.rect;
            let p4 = self.strips[i].px(4);
            Rect { x: r.x - p4, y: r.y - p4, w: r.w + 2 * p4, h: r.h + 2 * p4 }.contains(x, y)
        });
        let prev = self.hover.as_ref().map(|h| (h.strip, h.tile));
        let now = tile.map(|t| (hwnd, t));
        if prev != now {
            self.hover = tile.map(|t| Hover { strip: hwnd, tile: t });
            self.list_apps();
            if self.card_visible && tile.is_some() {
                self.paint_card();
            } else if tile.is_some() {
                unsafe { SetTimer(self.host, TIMER_CARD, CARD_DELAY_MS, None) };
            } else {
                self.hide_card();
            }
            self.paint(i);
        }
        let mut tme = TRACKMOUSEEVENT {
            cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
            dwFlags: TME_LEAVE,
            hwndTrack: hwnd,
            dwHoverTime: 0,
        };
        unsafe { TrackMouseEvent(&mut tme) };
    }

    fn on_mouse_leave(&mut self, hwnd: HWND) {
        if self.drag.is_some() {
            return;
        }
        if self.hover.as_ref().is_some_and(|h| h.strip == hwnd) {
            self.hover = None;
            self.hide_card();
            if let Some(i) = self.strip_index(hwnd) {
                self.paint(i);
            }
        }
    }

    fn on_left_down(&mut self, hwnd: HWND) {
        let Some(i) = self.strip_index(hwnd) else { return };
        let s = &self.strips[i];
        let mut pt = POINT { x: 0, y: 0 };
        unsafe { GetCursorPos(&mut pt) };
        let end = if s.vertical { s.pos.1 + s.size.1 } else { s.pos.0 + s.size.0 };
        self.drag = Some(Drag {
            strip: hwnd,
            vertical: s.vertical,
            start: pt,
            start_end: end,
            end,
            dpi: s.dpi,
            moved: false,
            movable: !s.placed,
        });
        unsafe { SetCapture(hwnd) };
    }

    /// Returns true when it was a click (no drag): the caller opens Task Manager.
    fn on_left_up(&mut self) -> bool {
        let Some(d) = self.drag.take() else { return false };
        if unsafe { GetCapture() } == d.strip {
            unsafe { ReleaseCapture() };
        }
        if d.moved {
            self.drop_strip(d);
            false
        } else {
            true
        }
    }

    /// A dragged strip goes to the free place closest to where it was let go.
    fn drop_strip(&mut self, d: Drag) {
        let Some(i) = self.strip_index(d.strip) else { return };
        if let Some(slot) = placement::nearest(&self.strips[i].slots, d.end) {
            self.settings.monitor_mut(&self.strips[i].monitor).order = slot.behind as u32;
            self.settings.save();
        }
        self.strips[i].settle = Settle::default();
        self.place(i);
    }

    fn build_menu(&mut self) -> HMENU {
        self.monitors = monitors::list();
        let bars: Vec<String> = self.taskbars().into_iter().map(|(_, id)| id).collect();
        let st = &self.settings;
        unsafe {
            let add = |m: HMENU, id: u32, text: &str, checked: bool, radio: bool, enabled: bool| {
                let mut flags = MF_STRING;
                if checked {
                    flags |= MF_CHECKED;
                }
                if !enabled {
                    flags |= MF_GRAYED;
                }
                AppendMenuW(m, flags, id as usize, wide(&text.replace('&', "&&")).as_ptr());
                if radio && checked {
                    CheckMenuRadioItem(m, id, id, id, MF_BYCOMMAND);
                }
            };
            let sub = |m: HMENU, child: HMENU, text: &str| {
                AppendMenuW(m, MF_POPUP, child as usize, wide(&text.replace('&', "&&")).as_ptr());
            };
            let sep = |m: HMENU| {
                AppendMenuW(m, MF_SEPARATOR, 0, std::ptr::null());
            };

            let menu = CreatePopupMenu();

            let graphs = CreatePopupMenu();
            let only_one = st.enabled().len() == 1;
            let metric = |to: HMENU, m: Metric, text: &str| {
                let on = st.metrics & m.bit() != 0;
                let i = Metric::ALL.iter().position(|a| *a == m).unwrap_or(0);
                add(to, CMD_METRIC + i as u32, text, on, false, !(on && only_one));
            };
            // Checked when something inside is on.
            let group = |child: HMENU, text: String, on: bool| {
                AppendMenuW(graphs, MF_POPUP | if on { MF_CHECKED } else { 0 }, child as usize, wide(&text).as_ptr());
            };
            metric(graphs, Metric::Cpu, &Metric::Cpu.title());
            metric(graphs, Metric::Memory, &Metric::Memory.title());

            let disks = CreatePopupMenu();
            metric(disks, Metric::Disk, tr(t::ALL_DISKS));
            sep(disks);
            let mut present = drives::list();
            // Unplugged ones can still be switched off.
            let known = present.iter().fold(0, |all, d| all | d);
            present.extend(drives::letters(st.drives & !known).map(|l| 1 << l));
            for disk in present {
                let on = drives::letters(disk & st.drives).next();
                let Some(letter) = on.or(drives::letters(disk).next()) else { continue };
                let names: Vec<String> = drives::letters(disk).map(drives::name).collect();
                add(disks, CMD_DRIVE + letter as u32, &names.join(" "), on.is_some(), false, !(on.is_some() && only_one));
            }
            group(disks, Metric::Disk.title(), st.counters() & (Metric::Disk.bit() | Metric::Drive(0).bit()) != 0);

            let network = CreatePopupMenu();
            let now = st.metrics & network_bits();
            let others = st.enabled().iter().any(|m| m.bit() & network_bits() == 0);
            for (i, (bits, text)) in network_choices().into_iter().enumerate() {
                add(network, CMD_NETWORK + i as u32, tr(text), now == bits, true, bits != 0 || others);
            }
            group(network, Metric::Network.title(), now != 0);

            metric(graphs, Metric::Gpu, &Metric::Gpu.title());
            sub(menu, graphs, tr(t::GRAPHS));

            let disp = CreatePopupMenu();
            for (i, text) in [tr(t::GRAPH_AND_VALUE), tr(t::VALUE_OVER_GRAPH), tr(t::GRAPH_ONLY), tr(t::VALUE_ONLY)]
                .iter()
                .enumerate()
            {
                add(disp, CMD_DISPLAY + i as u32, text, st.display as u32 == i as u32, true, true);
            }
            sub(menu, disp, tr(t::VIEW));

            let size = CreatePopupMenu();
            for (i, text) in [tr(t::NARROW), tr(t::MEDIUM), tr(t::WIDE)].iter().enumerate() {
                add(size, CMD_SIZE + i as u32, text, st.graph_size == i as u32, true, true);
            }
            sub(menu, size, tr(t::GRAPH_WIDTH));

            let look = CreatePopupMenu();
            for k in Kind::ALL {
                add(look, CMD_STYLE + k as u32, k.title(), st.style == k as u32, true, true);
            }
            sep(look);
            add(look, CMD_COLORED, tr(t::COLORED_GRAPHS), st.colored, false, true);
            add(look, CMD_PLATE, tr(t::BACKGROUND), st.plate, false, true);
            sub(menu, look, tr(t::STYLE));

            let upd = CreatePopupMenu();
            for (i, ms) in INTERVALS.iter().enumerate() {
                add(upd, CMD_INTERVAL + i as u32, &fill(t::EVERY_SECONDS, &[&(*ms as f32 / 1000.0)]), st.interval_ms == *ms, true, true);
            }
            sep(upd);
            for (i, n) in HISTORIES.iter().enumerate() {
                add(upd, CMD_HISTORY + i as u32, &fill(t::HISTORY_POINTS, &[n]), st.history == *n, true, true);
            }
            sub(menu, upd, tr(t::REFRESH_RATE));

            let units = CreatePopupMenu();
            add(units, CMD_BYTES, tr(t::BYTES_PER_SECOND), !st.bits, true, true);
            add(units, CMD_BITS, tr(t::BITS_PER_SECOND), st.bits, true, true);
            sub(menu, units, tr(t::NETWORK_UNITS));

            let mons = CreatePopupMenu();
            let shown = bars.iter().filter(|id| !st.monitor(id).hidden).count();
            for (i, m) in self.monitors.iter().enumerate() {
                let on = !st.monitor(&m.id).hidden;
                let mut text = m.label(i + 1);
                let has_bar = bars.contains(&m.id);
                if !has_bar {
                    text += tr(t::NO_TASKBAR_HERE);
                }
                // The last one stays on: its strip is the only way back to this menu.
                add(mons, CMD_MONITOR + i as u32, &text, on && has_bar, false, has_bar && !(on && shown == 1));
            }
            if self.monitors.len() > 1 {
                sep(mons);
                let hidden = self.monitors.iter().any(|m| st.monitor(&m.id).hidden);
                add(mons, CMD_ALL_MONITORS, tr(t::SHOW_ON_ALL), false, false, hidden);
            }
            sub(menu, mons, tr(t::MONITORS));

            let vers = CreatePopupMenu();
            let own = updater::official();
            let manager = package::manager();
            for (u, text) in [
                (Updates::Off, tr(t::UPDATES_OFF)),
                (Updates::Releases, tr(t::UPDATES_RELEASES)),
                (Updates::WithTests, tr(t::UPDATES_WITH_TESTS)),
            ] {
                add(vers, CMD_UPDATES + u as u32, text, st.updates == u && manager.is_none(), true, own && manager.is_none());
            }
            sep(vers);
            let when = match manager {
                _ if !own => tr(t::NOT_IN_LOCAL_BUILD).to_string(),
                Some(m) => fill(t::UPDATED_BY, &[&m.name()]),
                None => tr(t::CHECKED_WHEN_WINDOWS_STARTS).to_string(),
            };
            add(vers, 0, &when, false, false, false);
            sub(menu, vers, tr(t::AUTOMATIC_UPDATES));

            let langs = CreatePopupMenu();
            add(langs, CMD_LANGUAGE, tr(t::SAME_AS_WINDOWS), st.language.is_empty(), true, true);
            for (i, l) in lang::LANGS.iter().enumerate() {
                add(langs, CMD_LANGUAGE + 1 + i as u32, l.name, st.language.eq_ignore_ascii_case(l.code), true, true);
            }
            let title = tr(t::LANGUAGE);
            let english = lang::LANGS[0].text[t::LANGUAGE];
            sub(menu, langs, &if title == english { title.to_string() } else { format!("{title} / {english}") });

            sep(menu);
            add(menu, CMD_RESET_POS, tr(t::RESET_POSITION), false, false, self.strips.iter().any(|s| st.monitor(&s.monitor).order != 0));
            add(menu, CMD_TASKMGR, tr(t::OPEN_TASK_MANAGER), false, false, true);
            add(menu, CMD_AUTOSTART, tr(t::START_WITH_WINDOWS), settings::autostart_enabled(), false, true);
            sep(menu);
            add(menu, 0, concat!("Barograph ", env!("APP_VERSION")), false, false, false);
            add(menu, CMD_CHECK_UPDATES, tr(t::CHECK_FOR_UPDATES), false, false, own);
            add(menu, CMD_EXIT, tr(t::EXIT), false, false, true);
            menu
        }
    }

    /// Applies a menu command. Returns false to quit.
    fn command(&mut self, id: u32) -> bool {
        let st = &mut self.settings;
        let graphs = (st.metrics, st.drives);
        match id {
            CMD_EXIT => return false,
            CMD_TASKMGR => open_task_manager(),
            CMD_CHECK_UPDATES => {
                updater::check_now(self.host as isize, CMD_EXIT);
                return true;
            }
            CMD_AUTOSTART => settings::set_autostart(!settings::autostart_enabled()),
            CMD_RESET_POS => {
                for s in &mut self.strips {
                    st.monitor_mut(&s.monitor).order = 0;
                    s.settle = Settle::default();
                }
            }
            _ if (CMD_STYLE..CMD_STYLE + Kind::ALL.len() as u32).contains(&id) => st.style = id - CMD_STYLE,
            CMD_COLORED => st.colored = !st.colored,
            CMD_PLATE => st.plate = !st.plate,
            CMD_BYTES => st.bits = false,
            CMD_BITS => st.bits = true,
            CMD_ALL_MONITORS => {
                for m in &self.monitors {
                    st.monitor_mut(&m.id).hidden = false;
                }
            }
            _ if (CMD_MONITOR..CMD_MONITOR + self.monitors.len() as u32).contains(&id) => {
                let m = st.monitor_mut(&self.monitors[(id - CMD_MONITOR) as usize].id);
                m.hidden = !m.hidden;
            }
            _ if (CMD_METRIC..CMD_METRIC + Metric::ALL.len() as u32).contains(&id) => {
                st.metrics ^= Metric::ALL[(id - CMD_METRIC) as usize].bit();
            }
            _ if (CMD_DRIVE..CMD_DRIVE + 26).contains(&id) => st.drives ^= 1 << (id - CMD_DRIVE),
            _ if (CMD_NETWORK..CMD_NETWORK + network_choices().len() as u32).contains(&id) => {
                st.metrics = st.metrics & !network_bits() | network_choices()[(id - CMD_NETWORK) as usize].0;
            }
            _ if (CMD_DISPLAY..CMD_DISPLAY + 4).contains(&id) => st.display = Display::from_u32(id - CMD_DISPLAY),
            _ if (CMD_SIZE..CMD_SIZE + 3).contains(&id) => st.graph_size = id - CMD_SIZE,
            _ if (CMD_INTERVAL..CMD_INTERVAL + 3).contains(&id) => {
                st.interval_ms = INTERVALS[(id - CMD_INTERVAL) as usize];
            }
            _ if (CMD_LANGUAGE..=CMD_LANGUAGE + lang::LANGS.len() as u32).contains(&id) => {
                st.language = match id - CMD_LANGUAGE {
                    0 => String::new(),
                    i => lang::LANGS[i as usize - 1].code.to_string(),
                };
                lang::set(&st.language);
            }
            _ if (CMD_UPDATES..CMD_UPDATES + 3).contains(&id) => st.updates = Updates::from_u32(id - CMD_UPDATES),
            _ if (CMD_HISTORY..CMD_HISTORY + 3).contains(&id) => st.history = HISTORIES[(id - CMD_HISTORY) as usize],
            _ => return true,
        }
        if st.enabled().is_empty() {
            (st.metrics, st.drives) = graphs; // the last graph stays
        }
        self.settings.save();
        self.sampler.set(self.settings.interval_ms, self.settings.counters());
        self.widths.clear(); // the language may have changed
        self.hover = None;
        for s in &mut self.strips {
            s.fit = Fit::default();
        }
        self.reconcile();
        for i in 0..self.strips.len() {
            self.place(i);
        }
        self.paint_all();
        true
    }
}

fn bytes(b: u64) -> String {
    let v = b as f64;
    if v >= 1e9 {
        format!("{:.2} {}", v / 1e9, tr(t::GB))
    } else if v >= 1e6 {
        format!("{:.1} {}", v / 1e6, tr(t::MB))
    } else {
        format!("{:.0} {}", v / 1e3, tr(t::KB))
    }
}

fn open_task_manager() {
    unsafe {
        ShellExecuteW(
            std::ptr::null_mut(),
            wide("open").as_ptr(),
            wide("taskmgr.exe").as_ptr(),
            std::ptr::null(),
            std::ptr::null(),
            SW_SHOWNORMAL,
        );
    }
}

fn lparam_xy(lp: LPARAM) -> (i32, i32) {
    ((lp & 0xFFFF) as i16 as i32, ((lp >> 16) & 0xFFFF) as i16 as i32)
}

// ---------------------------------------------------------------- window procedures

unsafe extern "system" fn strip_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    unsafe {
        match msg {
            WM_MOUSEACTIVATE => return MA_NOACTIVATE as LRESULT,
            WM_MOUSEMOVE => {
                let (x, y) = lparam_xy(lp);
                with_app(|a| a.on_mouse_move(hwnd, x, y));
                return 0;
            }
            WM_MOUSELEAVE => {
                with_app(|a| a.on_mouse_leave(hwnd));
                return 0;
            }
            WM_LBUTTONDOWN => {
                with_app(|a| a.on_left_down(hwnd));
                return 0;
            }
            WM_LBUTTONUP => {
                if with_app(|a| a.on_left_up()) == Some(true) {
                    open_task_manager();
                }
                return 0;
            }
            WM_CAPTURECHANGED => {
                with_app(|a| {
                    if let Some(d) = a.drag.take().filter(|d| d.moved) {
                        a.drop_strip(d);
                    }
                });
                return 0;
            }
            WM_RBUTTONUP => {
                show_menu();
                return 0;
            }
            _ => {}
        }
        DefWindowProcW(hwnd, msg, wp, lp)
    }
}

fn show_menu() {
    let Some((host, menu)) = with_app(|a| {
        a.hover = None;
        a.hide_card();
        a.paint_all();
        (a.host, a.build_menu())
    }) else {
        return;
    };
    let mut pt = POINT { x: 0, y: 0 };
    let cmd = unsafe {
        GetCursorPos(&mut pt);
        // Needed so the menu closes when clicking elsewhere.
        SetForegroundWindow(host);
        let cmd = TrackPopupMenu(menu, TPM_RETURNCMD | TPM_RIGHTBUTTON | TPM_BOTTOMALIGN, pt.x, pt.y, 0, host, std::ptr::null());
        PostMessageW(host, WM_NULL, 0, 0);
        DestroyMenu(menu);
        cmd as u32
    };
    if cmd != 0 && with_app(|a| a.command(cmd)) == Some(false) {
        unsafe { PostQuitMessage(0) };
    }
}

unsafe extern "system" fn host_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    unsafe {
        match msg {
            WM_SAMPLE => {
                with_app(|a| a.on_sample());
                return 0;
            }
            WM_PROTOCOL => {
                with_app(|a| {
                    for i in 0..a.strips.len() {
                        if a.place(i) {
                            a.paint(i);
                        }
                    }
                });
                return 0;
            }
            // Menu commands can also be posted to the host window (handy for scripts).
            WM_COMMAND => {
                if with_app(|a| a.command((wp & 0xFFFF) as u32)) == Some(false) {
                    PostQuitMessage(0);
                }
                return 0;
            }
            WM_TIMER => {
                match wp {
                    TIMER_RECONCILE => {
                        with_app(|a| {
                            if a.strips.is_empty() || !a.seen().is_empty() {
                                a.reconcile();
                            }
                        });
                    }
                    TIMER_CARD => {
                        KillTimer(hwnd, TIMER_CARD);
                        with_app(|a| a.paint_card());
                    }
                    _ => {}
                }
                return 0;
            }
            WM_SETTINGCHANGE | WM_DISPLAYCHANGE | WM_THEMECHANGED => {
                with_app(|a| {
                    if msg == WM_DISPLAYCHANGE {
                        a.monitors = monitors::list();
                    }
                    a.text.clear();
                    a.widths.clear();
                    a.locator.poke();
                    a.reconcile();
                    a.paint_all();
                });
            }
            WM_DESTROY => {
                PostQuitMessage(0);
                return 0;
            }
            _ => {
                let (created, shell) = with_app(|a| (a.msg_taskbar_created, a.msg_shell_hook)).unwrap_or((0, 0));
                // App windows came or went, and app buttons with them.
                if shell != 0 && msg == shell {
                    if matches!(wp as u32, HSHELL_WINDOWCREATED | HSHELL_WINDOWDESTROYED | HSHELL_WINDOWREPLACED | HSHELL_MONITORCHANGED) {
                        with_app(|a| a.locator.poke());
                    }
                    return 0;
                }
                // Explorer restarted: the old strips died with the old taskbar.
                if created != 0 && msg == created {
                    with_app(|a| {
                        a.hover = None;
                        a.hide_card();
                        a.reconcile();
                        a.paint_all();
                    });
                    return 0;
                }
            }
        }
        DefWindowProcW(hwnd, msg, wp, lp)
    }
}

unsafe extern "system" fn card_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    unsafe {
        if msg == WM_MOUSEACTIVATE {
            return MA_NOACTIVATE as LRESULT;
        }
        DefWindowProcW(hwnd, msg, wp, lp)
    }
}

fn register(name: &str, proc_: WNDPROC) {
    unsafe {
        let class = wide(name);
        let wc = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: proc_,
            hInstance: GetModuleHandleW(std::ptr::null()),
            hCursor: LoadCursorW(std::ptr::null_mut(), IDC_ARROW),
            lpszClassName: class.as_ptr(),
            ..std::mem::zeroed()
        };
        RegisterClassExW(&wc);
    }
}

/// Creates the windows and runs the message loop until exit. `startup`: started by
/// Windows, the moment to look for a new version.
pub fn run(startup: bool) {
    register(STRIP_CLASS, Some(strip_proc));
    register(CARD_CLASS, Some(card_proc));
    register(HOST_CLASS, Some(host_proc));
    unsafe {
        let inst = GetModuleHandleW(std::ptr::null());
        // A hidden top-level window: it receives the TaskbarCreated broadcast that
        // child windows never see, and owns the timers.
        let host = CreateWindowExW(
            WS_EX_TOOLWINDOW,
            wide(HOST_CLASS).as_ptr(),
            wide("Barograph").as_ptr(),
            WS_POPUP,
            0,
            0,
            0,
            0,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            inst,
            std::ptr::null(),
        );
        let card = CreateWindowExW(
            WS_EX_LAYERED | WS_EX_TOOLWINDOW | WS_EX_TOPMOST | WS_EX_NOACTIVATE | WS_EX_TRANSPARENT,
            wide(CARD_CLASS).as_ptr(),
            wide("Barograph card").as_ptr(),
            WS_POPUP,
            0,
            0,
            1,
            1,
            host,
            std::ptr::null_mut(),
            inst,
            std::ptr::null(),
        );
        let settings = Settings::load();
        lang::set(&settings.language);
        let sampler = Sampler::start(host as isize, WM_SAMPLE, settings.interval_ms, settings.counters());
        let app = App {
            host,
            card,
            card_visible: false,
            settings,
            sampler,
            strips: Vec::new(),
            monitors: monitors::list(),
            locator: Locator::default(),
            protocol: Protocol::start(host as isize, WM_PROTOCOL),
            text: Text::new(),
            widths: HashMap::new(),
            reconciled: Instant::now(),
            light: settings::taskbar_is_light(),
            hover: None,
            drag: None,
            msg_taskbar_created: RegisterWindowMessageW(wide("TaskbarCreated").as_ptr()),
            msg_shell_hook: RegisterWindowMessageW(wide("SHELLHOOK").as_ptr()),
        };
        APP.with(|a| *a.borrow_mut() = Some(app));
        with_app(|a| {
            a.reconcile();
            a.paint_all();
        });
        RegisterShellHookWindow(host);
        if startup {
            updater::start(host as isize, CMD_EXIT);
        }

        let mut msg: MSG = std::mem::zeroed();
        while GetMessageW(&mut msg, std::ptr::null_mut(), 0, 0) > 0 {
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }

        // Tear down: strips first (they live in Explorer's window tree).
        let app = APP.with(|a| a.borrow_mut().take());
        if let Some(app) = app {
            DeregisterShellHookWindow(app.host);
            for s in &app.strips {
                if IsWindow(s.hwnd) != 0 {
                    DestroyWindow(s.hwnd);
                }
            }
            DestroyWindow(app.card);
            DestroyWindow(app.host);
            drop(app);
        }
    }
}
