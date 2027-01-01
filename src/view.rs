//! How the tiles and the hover card look. Everything here draws into a canvas; where the
//! canvas goes is up to the system.

use std::collections::HashMap;

use crate::apps;
use crate::lang::{fill, t, tr};
use crate::metrics::{Data, Drive, Sample};
use crate::render::{self, Canvas, FontKey, GraphStyle, Kind, Line, Rgb, Series, Text};
use crate::settings::{Display, Metric, Settings};
use crate::util;

/// Network graphs never scale below this, so idle chatter stays a flat line.
const NET_FLOOR: f64 = 50_000.0;

/// macOS has no active time for disks, so they show how much they read and write, as in
/// Activity Monitor.
const DISK_RATES: bool = cfg!(target_os = "macos");

/// Measures of a tile in 96-DPI pixels.
struct Sizes {
    graph_widths: [i32; 3],
    graph_heights: (i32, i32),
    /// Above and below a graph together.
    margin: i32,
    edge: i32,
    between_tiles: i32,
    before_text: i32,
    caption: i32,
    value: i32,
    overlay: i32,
}

#[cfg(windows)]
const SIZES: Sizes = Sizes {
    graph_widths: [36, 52, 76],
    graph_heights: (16, 34),
    margin: 14,
    edge: 6,
    between_tiles: 14,
    before_text: 6,
    caption: 11,
    value: 12,
    overlay: 11,
};

/// The menu bar is half as high as a taskbar, and its room is scarce.
#[cfg(target_os = "macos")]
const SIZES: Sizes = Sizes {
    graph_widths: [26, 38, 56],
    graph_heights: (12, 18),
    margin: 6,
    edge: 2,
    between_tiles: 9,
    before_text: 4,
    caption: 8,
    value: 9,
    overlay: 9,
};

#[derive(Clone, Copy, Default)]
pub struct Rect {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
}

impl Rect {
    pub fn contains(&self, x: i32, y: i32) -> bool {
        x >= self.x && y >= self.y && x < self.x + self.w && y < self.y + self.h
    }
}

#[derive(Clone, Copy)]
pub struct Tile {
    pub metric: Metric,
    pub rect: Rect,
    pub graph: Option<Rect>,
    /// Text column left edge (GraphAndValue / ValueOnly).
    pub text_x: i32,
    pub overlay: bool,
}

pub fn px(v: i32, dpi: u32) -> i32 {
    (v as i64 * dpi as i64 / 96) as i32
}

/// Snapshot of the data a paint needs, copied out of the sampler's lock.
pub struct View {
    pub s: Vec<Sample>,
    total_rx: u64,
    total_tx: u64,
    ticks: u64,
    points: usize,
}

impl View {
    pub fn take(d: &Data, n: usize) -> View {
        let skip = d.samples.len().saturating_sub(n);
        let s = d.samples.iter().skip(skip).cloned().collect();
        View { s, total_rx: d.total_rx, total_tx: d.total_tx, ticks: d.ticks, points: n }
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

fn pct(x: f32) -> String {
    format!("{:.0}%", (x * 100.0).round())
}

fn tile_data(m: Metric, v: &View, bits: bool) -> TileData {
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
        Metric::Disk if DISK_RATES => rates(
            &[(|s| s.disk.read, Line::Solid), (|s| s.disk.write, Line::Dashed)],
            vec![util::rate(last.disk.read + last.disk.write, false)],
        ),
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

/// Windows tells only administrators which app uses the network or the disk, macOS does
/// not tell about the GPU either.
pub fn lists_apps(m: Metric) -> bool {
    matches!(m, Metric::Cpu | Metric::Memory) || (m == Metric::Gpu && cfg!(windows))
}

fn metric_color(m: Metric, light: bool, kind: Kind) -> Rgb {
    if matches!(kind, Kind::Mac | Kind::Capsules) {
        return system_color(m, light);
    }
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

/// The system colors of macOS, darker where they would be hard to read on a light bar.
fn system_color(m: Metric, light: bool) -> Rgb {
    match (m, light) {
        (Metric::Cpu, true) => Rgb(0, 122, 255),
        (Metric::Cpu, false) => Rgb(10, 132, 255),
        (Metric::Memory, true) => Rgb(175, 82, 222),
        (Metric::Memory, false) => Rgb(191, 90, 242),
        (Metric::Disk | Metric::Drive(_), true) => Rgb(36, 150, 65),
        (Metric::Disk | Metric::Drive(_), false) => Rgb(48, 209, 88),
        (Metric::Network | Metric::Download | Metric::Upload, true) => Rgb(225, 112, 0),
        (Metric::Network | Metric::Download | Metric::Upload, false) => Rgb(255, 159, 10),
        (Metric::Gpu, true) => Rgb(0, 140, 165),
        (Metric::Gpu, false) => Rgb(106, 196, 220),
    }
}

pub fn fg(light: bool) -> Rgb {
    if light { Rgb(0, 0, 0) } else { Rgb(255, 255, 255) }
}

pub fn bg(light: bool) -> Rgb {
    if light { Rgb(243, 243, 243) } else { Rgb(32, 32, 32) }
}

fn f_caption(dpi: u32) -> FontKey {
    FontKey { px: px(SIZES.caption, dpi), bold: false }
}
fn f_value(dpi: u32) -> FontKey {
    FontKey { px: px(SIZES.value, dpi), bold: false }
}
fn f_overlay(dpi: u32) -> FontKey {
    FontKey { px: px(SIZES.overlay, dpi), bold: false }
}

// ---------------------------------------------------------------- tiles

/// Widths of the widest texts by metric, DPI, units and whether on the graph, so the tiles
/// keep a steady width.
#[derive(Default)]
pub struct Widths(HashMap<(Metric, u32, bool, bool), i32>);

impl Widths {
    pub fn clear(&mut self) {
        self.0.clear();
    }

    fn get(&mut self, text: &mut Text, m: Metric, dpi: u32, bits: bool, on_graph: bool) -> i32 {
        *self.0.entry((m, dpi, bits, on_graph)).or_insert_with(|| widest(text, m, dpi, bits, on_graph))
    }
}

fn widest(text: &mut Text, m: Metric, dpi: u32, bits: bool, on_graph: bool) -> i32 {
    let k = if on_graph { f_overlay(dpi) } else { f_value(dpi) };
    let mut rate = |prefix: &str, bits: bool| {
        [888e3, 888e6, 888e9]
            .iter()
            .map(|v| text.measure(&format!("{prefix}{}", util::rate(*v / if bits { 8.0 } else { 1.0 }, bits)), k).0)
            .max()
            .unwrap_or(0)
    };
    let value = match m {
        Metric::Network => return rate("↓ ", bits),
        Metric::Download | Metric::Upload => rate("", bits),
        Metric::Disk if DISK_RATES => rate("", false),
        _ => text.measure("100%", k).0,
    };
    if on_graph { value } else { value.max(text.measure(&m.caption(), f_caption(dpi)).0) }
}

/// Places the tiles side by side on a bar of the given height; returns them and the width.
pub fn row(
    text: &mut Text,
    widths: &mut Widths,
    metrics: &[Metric],
    (display, graph_size): (Display, u32),
    bar_h: i32,
    dpi: u32,
    bits: bool,
) -> (Vec<Tile>, i32) {
    let p = |v| px(v, dpi);
    let gw = p(SIZES.graph_widths[graph_size as usize]);
    let gh = (bar_h - p(SIZES.margin)).clamp(p(SIZES.graph_heights.0), p(SIZES.graph_heights.1));
    let gy = (bar_h - gh) / 2;
    let mut x = p(SIZES.edge);
    let mut tiles = Vec::new();
    for &m in metrics {
        let mut w = 0;
        let mut graph = None;
        if display != Display::ValueOnly {
            // Values written on the graph must fit inside it.
            let gw = if display == Display::ValueOnGraph { gw.max(widths.get(text, m, dpi, bits, true) + p(8)) } else { gw };
            graph = Some(Rect { x, y: gy, w: gw, h: gh });
            w = gw;
        }
        let mut text_x = x;
        if matches!(display, Display::GraphAndValue | Display::ValueOnly) {
            if graph.is_some() {
                w += p(SIZES.before_text);
            }
            text_x = x + w;
            w += widths.get(text, m, dpi, bits, false);
        }
        let rect = Rect { x, y: 0, w, h: bar_h };
        tiles.push(Tile { metric: m, rect, graph, text_x, overlay: display == Display::ValueOnGraph });
        x += w + p(SIZES.between_tiles);
    }
    (tiles, x - p(SIZES.between_tiles) + p(SIZES.edge))
}

pub fn draw_tile(c: &mut Canvas, text: &mut Text, t: &Tile, view: &View, st: &Settings, look: Display, light: bool, dpi: u32) {
    let p = |v| px(v, dpi);
    let fgc = fg(light);
    let data = tile_data(t.metric, view, st.bits);
    let color = if st.colored { metric_color(t.metric, light, Kind::from_u32(st.style)) } else { fgc };
    if let Some(g) = t.graph {
        let series: Vec<Series> = data.series.iter().map(|(v, l)| Series { values: v, line: *l }).collect();
        let style = GraphStyle { color, kind: Kind::from_u32(st.style), unit: dpi as f32 / 96.0 };
        render::graph(c, g.x, g.y, g.w, g.h, &series, view.points, view.ticks, &style);
    }
    if t.overlay {
        // Values written on the graph with a halo for contrast.
        let base = t.graph.unwrap_or(t.rect);
        let mut y = base.y + p(if cfg!(windows) { 2 } else { 0 });
        let k = f_overlay(dpi);
        let halo = if light { Rgb(255, 255, 255) } else { Rgb(0, 0, 0) };
        for v in &data.values {
            let m = text.mask(v, k);
            c.draw_mask_halo(base.x + p(3), y, &m, fgc, halo);
            y += m.h - p(1);
        }
    } else if matches!(look, Display::GraphAndValue | Display::ValueOnly) {
        // Caption above the value, or receive/send lines for network.
        let mut lines: Vec<(String, FontKey, f32)> = Vec::new();
        if t.metric == Metric::Network {
            for v in &data.values {
                lines.push((v.clone(), f_value(dpi), 1.0));
            }
        } else {
            lines.push((t.metric.caption(), f_caption(dpi), 0.72));
            lines.push((data.values[0].clone(), f_value(dpi), 1.0));
        }
        let masks: Vec<_> = lines.iter().map(|(s, k, a)| (text.mask(s, *k), *a)).collect();
        let gap = -p(2);
        let total: i32 = masks.iter().map(|(m, _)| m.h).sum::<i32>() + gap * (masks.len() as i32 - 1);
        let mut y = (t.rect.h - total) / 2;
        for (m, a) in &masks {
            c.draw_mask(t.text_x - 1, y, m, fgc, *a);
            y += m.h + gap;
        }
    }
}

// ---------------------------------------------------------------- hover card

/// Samples a card shows.
pub fn card_points(st: &Settings) -> usize {
    (st.history as usize).max(60)
}

/// Draws the card of a metric. `apps`: the apps that use most of it, if there is such a
/// list; empty until it is there. `glass`: the window has a see-through background of its own.
#[allow(clippy::too_many_arguments)]
pub fn card(
    text: &mut Text,
    m: Metric,
    view: &View,
    apps: &[(String, f64)],
    st: &Settings,
    light: bool,
    dpi: u32,
    glass: bool,
) -> Canvas {
    let p = |v| px(v, dpi);
    let bits = st.bits;
    let data = tile_data(m, view, bits);
    let last = view.last();
    let color = metric_color(m, light, Kind::from_u32(st.style));
    let fgc = fg(light);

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
            let mut rows = vec![
                (tr(t::READ), value(&|d| util::rate(d.read, false))),
                (tr(t::WRITE), value(&|d| util::rate(d.write, false))),
            ];
            if !DISK_RATES {
                rows.insert(0, (tr(t::ACTIVE_TIME), value(&|d| pct(d.active))));
            }
            rows
        }
        Metric::Network | Metric::Download | Metric::Upload => vec![
            (tr(t::RECEIVE), util::rate(last.rx, bits)),
            (tr(t::SEND), util::rate(last.tx, bits)),
            (tr(t::RECEIVED_SINCE_START), util::bytes(view.total_rx)),
            (tr(t::SENT_SINCE_START), util::bytes(view.total_tx)),
        ],
        Metric::Gpu => match last.gpu {
            Some(g) => vec![(tr(if cfg!(windows) { t::USAGE_BUSIEST_ENGINE } else { t::USAGE }), pct(g))],
            None => vec![(tr(t::GPU_UNAVAILABLE), String::new())],
        },
    };
    let headline = match m {
        Metric::Network => format!("{}  {}", data.values[0], data.values[1]),
        _ => data.values[0].clone(),
    };
    let seconds = view.points as u32 * st.interval_ms / 1000;
    let period = fill(t::CARD_PERIOD, &[&seconds]);
    let scale_text = match data.scale {
        Some(s) => format!("{period} · {}", fill(t::CARD_SCALE, &[&util::rate(s, bits && !matches!(m, Metric::Disk))])),
        None => format!("{period} · 0–100%"),
    };
    let has_apps = lists_apps(m) && !(m == Metric::Gpu && last.gpu.is_none());

    let k_title = FontKey { px: p(14), bold: false };
    let k_row = FontKey { px: p(12), bold: false };
    let k_small = FontKey { px: p(11), bold: false };
    let pad = p(12);
    let w = p(280);
    let gh = p(84);
    let title_m = text.mask(&m.title(), k_title);
    let head_m = text.mask(&headline, k_title);
    let scale_m = text.mask(&scale_text, k_small);
    let row_h = text.measure("Ag", k_row).1;
    let h = pad + title_m.h + p(8) + gh + p(4) + scale_m.h + p(6) + rows.len() as i32 * (row_h + p(2)) + pad - p(2);
    // Always the full list's height, so the card does not jump.
    let rule_h = p(9);
    let h = h + if has_apps { rule_h + apps::TOP as i32 * (row_h + p(2)) } else { 0 };

    let mut c = Canvas::new(w, h);
    if glass {
        // Acrylic takes on any color from behind, macOS keeps its glass readable itself.
        c.fill(0, 0, w, h, bg(light), if cfg!(windows) { 0.6 } else { 0.0 });
    } else {
        c.round_rect(0, 0, w, h, p(8) as f32, bg(light), 0.97);
        c.round_rect_outline(0, 0, w, h, p(8) as f32, fgc, if light { 0.14 } else { 0.2 });
    }
    let mut y = pad;
    c.draw_mask(pad, y, &title_m, fgc, 1.0);
    c.draw_mask(w - pad - head_m.w, y, &head_m, color, 1.0);
    y += title_m.h + p(8);
    let series: Vec<Series> = data.series.iter().map(|(v, l)| Series { values: v, line: *l }).collect();
    let kind = Kind::from_u32(st.style);
    let style = GraphStyle { color, kind, unit: dpi as f32 / 96.0 };
    if matches!(kind, Kind::Line | Kind::Soft | Kind::Bars) {
        // A faint baseline so a quiet graph still reads as a graph.
        c.fill(pad, y + gh - 1, w - 2 * pad, 1, fgc, 0.12);
    }
    render::graph(&mut c, pad, y, w - 2 * pad, gh, &series, view.points, view.ticks, &style);
    y += gh + p(4);
    c.draw_mask(pad, y, &scale_m, fgc, 0.6);
    y += scale_m.h + p(6);
    for (label, value) in &rows {
        let lm = text.mask(label, k_row);
        c.draw_mask(pad, y, &lm, fgc, 0.7);
        if !value.is_empty() {
            let vm = text.mask(value, k_row);
            c.draw_mask(w - pad - vm.w, y, &vm, fgc, 1.0);
        }
        y += row_h + p(2);
    }
    if has_apps {
        c.fill(pad, y + rule_h / 2 - p(1), w - 2 * pad, 1, fgc, 0.12);
        y += rule_h;
        for (name, v) in apps {
            let value = if m == Metric::Memory { util::memory(*v as u64) } else { format!("{:.1}%", v * 100.0) };
            let vm = text.mask(&value, k_row);
            let name = shorten(text, name, k_row, w - 2 * pad - vm.w - p(12));
            let nm = text.mask(&name, k_row);
            c.draw_mask(pad, y, &nm, fgc, 0.7);
            c.draw_mask(w - pad - vm.w, y, &vm, fgc, 1.0);
            y += row_h + p(2);
        }
    }
    c
}

/// `s` cut off with an ellipsis if it is wider than `room`.
fn shorten(text: &mut Text, s: &str, k: FontKey, room: i32) -> String {
    if text.measure(s, k).0 <= room {
        return s.to_string();
    }
    let mut s = s.to_string();
    while s.pop().is_some() && text.measure(&format!("{s}…"), k).0 > room {}
    s + "…"
}
