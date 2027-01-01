//! Software rendering into a premultiplied BGRA buffer. Showing it and rasterising text
//! are up to the system: gdi.rs and mac/text.rs.

use crate::lang::{t, tr};
#[cfg(windows)]
pub use crate::gdi::Text;
#[cfg(target_os = "macos")]
pub use crate::mac::text::Text;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Rgb(pub u8, pub u8, pub u8);

pub struct Canvas {
    pub w: i32,
    pub h: i32,
    /// Premultiplied BGRA, top-down.
    pub px: Vec<u32>,
}

impl Canvas {
    pub fn new(w: i32, h: i32) -> Canvas {
        let (w, h) = (w.max(1), h.max(1));
        Canvas { w, h, px: vec![0; (w * h) as usize] }
    }

    /// Source-over blend of colour `c` with opacity `a` (0..1).
    #[inline]
    pub fn blend(&mut self, x: i32, y: i32, c: Rgb, a: f32) {
        if x < 0 || y < 0 || x >= self.w || y >= self.h || a <= 0.0 {
            return;
        }
        let a = a.min(1.0);
        let i = (y * self.w + x) as usize;
        let d = self.px[i];
        let inv = 1.0 - a;
        let ch = |shift: u32, s: u8| -> u32 {
            let dv = ((d >> shift) & 0xFF) as f32;
            ((s as f32 * a + dv * inv).round() as u32).min(255) << shift
        };
        let da = ((d >> 24) & 0xFF) as f32;
        let na = ((255.0 * a + da * inv).round() as u32).min(255);
        self.px[i] = ch(0, c.2) | ch(8, c.1) | ch(16, c.0) | (na << 24);
    }

    pub fn fill(&mut self, x: i32, y: i32, w: i32, h: i32, c: Rgb, a: f32) {
        for yy in y.max(0)..(y + h).min(self.h) {
            for xx in x.max(0)..(x + w).min(self.w) {
                self.blend(xx, yy, c, a);
            }
        }
    }

    /// Antialiased rounded rectangle.
    pub fn round_rect(&mut self, x: i32, y: i32, w: i32, h: i32, r: f32, c: Rgb, a: f32) {
        for yy in y.max(0)..(y + h).min(self.h) {
            for xx in x.max(0)..(x + w).min(self.w) {
                self.blend(xx, yy, c, a * round_coverage((x, y, w, h), r, xx, yy));
            }
        }
    }

    /// 1-px outline of a rounded rectangle.
    pub fn round_rect_outline(&mut self, x: i32, y: i32, w: i32, h: i32, r: f32, c: Rgb, a: f32) {
        let (x0, y0, x1, y1) = (x as f32, y as f32, (x + w) as f32, (y + h) as f32);
        for yy in y.max(0)..(y + h).min(self.h) {
            for xx in x.max(0)..(x + w).min(self.w) {
                let (px, py) = (xx as f32 + 0.5, yy as f32 + 0.5);
                let cx = px.clamp(x0 + r, x1 - r);
                let cy = py.clamp(y0 + r, y1 - r);
                let d = ((px - cx).powi(2) + (py - cy).powi(2)).sqrt();
                // distance to the edge from the inside
                let inside_edge = if d > 0.0 { r - d } else { (px - x0).min(x1 - px).min(py - y0).min(y1 - py) };
                let cov = (1.0 - (inside_edge - 0.5).abs()).clamp(0.0, 1.0);
                self.blend(xx, yy, c, a * cov);
            }
        }
    }

    pub fn draw_mask(&mut self, x: i32, y: i32, m: &Mask, c: Rgb, a: f32) {
        for my in 0..m.h {
            for mx in 0..m.w {
                let v = m.data[(my * m.w + mx) as usize];
                if v > 0 {
                    self.blend(x + mx, y + my, c, a * v as f32 / 255.0);
                }
            }
        }
    }

    /// Text with a soft 1-px halo, readable on top of a graph.
    pub fn draw_mask_halo(&mut self, x: i32, y: i32, m: &Mask, c: Rgb, halo: Rgb) {
        let mut d = vec![0u8; ((m.w + 2) * (m.h + 2)) as usize];
        for my in 0..m.h {
            for mx in 0..m.w {
                let v = m.data[(my * m.w + mx) as usize];
                if v == 0 {
                    continue;
                }
                for dy in 0..3 {
                    for dx in 0..3 {
                        let i = ((my + dy) * (m.w + 2) + mx + dx) as usize;
                        d[i] = d[i].max(v);
                    }
                }
            }
        }
        let dm = Mask { w: m.w + 2, h: m.h + 2, data: d };
        self.draw_mask(x - 1, y - 1, &dm, halo, 0.75);
        self.draw_mask(x, y, m, c, 1.0);
    }
}

/// How much of a pixel a rounded rectangle covers.
fn round_coverage((x, y, w, h): (i32, i32, i32, i32), r: f32, px: i32, py: i32) -> f32 {
    let (px, py) = (px as f32 + 0.5, py as f32 + 0.5);
    let cx = px.clamp(x as f32 + r, (x + w) as f32 - r);
    let cy = py.clamp(y as f32 + r, (y + h) as f32 - r);
    (r - (px - cx).hypot(py - cy) + 0.5).clamp(0.0, 1.0)
}

// ---------------------------------------------------------------- text

pub struct Mask {
    pub w: i32,
    pub h: i32,
    pub data: Vec<u8>,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct FontKey {
    pub px: i32,
    pub bold: bool,
}

// ---------------------------------------------------------------- graphs

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Line {
    /// Solid line, optionally with the area under it filled.
    Solid,
    /// Task Manager draws network "send" as a dashed line.
    Dashed,
}

pub struct Series<'a> {
    /// Oldest first, values 0..1.
    pub values: &'a [f32],
    pub line: Line,
}

/// How a graph is drawn.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Kind {
    /// Just the line, nothing else.
    Line = 0,
    /// Line over a fill that fades out towards the bottom.
    Soft = 1,
    /// One bar per sample.
    Bars = 2,
    /// Task Manager: frame, grid, tinted background and a flat fill.
    Classic = 3,
    /// macOS: a smooth curve on a rounded tinted plate.
    Mac = 4,
    /// Upright capsules that fill up.
    Capsules = 5,
}

impl Kind {
    pub const ALL: [Kind; 6] = [Kind::Line, Kind::Soft, Kind::Bars, Kind::Classic, Kind::Mac, Kind::Capsules];

    pub fn from_u32(v: u32) -> Kind {
        Kind::ALL.get(v as usize).copied().unwrap_or(Kind::Line)
    }

    pub fn title(self) -> &'static str {
        match self {
            Kind::Line => tr(t::STYLE_LINE),
            Kind::Soft => tr(t::STYLE_SOFT),
            Kind::Bars => tr(t::STYLE_BARS),
            Kind::Classic => tr(t::STYLE_CLASSIC),
            Kind::Mac => tr(t::STYLE_MAC),
            Kind::Capsules => tr(t::STYLE_CAPSULES),
        }
    }
}

pub struct GraphStyle {
    pub color: Rgb,
    pub kind: Kind,
    /// Px(1) on this DPI, used for line width, dash length and grid spacing.
    pub unit: f32,
}

/// Width of a line. The graphs in the menu bar of macOS are so small that peaks would run
/// together with a wider one.
const LINE: f32 = if cfg!(target_os = "macos") { 1.0 } else { 1.5 };

/// Draws a graph. The newest value sits at the right edge and `points` values span
/// the full width. `scroll` (sample counter) moves the Classic grid with the data.
pub fn graph(c: &mut Canvas, x: i32, y: i32, w: i32, h: i32, series: &[Series], points: usize, scroll: u64, st: &GraphStyle) {
    if w < 4 || h < 4 {
        return;
    }
    let col = st.color;
    let classic = st.kind == Kind::Classic;
    if classic {
        c.fill(x, y, w, h, col, 0.07);
    }
    let (ix, iy, iw, ih) = if classic { (x + 1, y + 1, w - 2, h - 2) } else { (x, y, w, h) };
    let mac = st.kind == Kind::Mac;
    let radius = (h as f32 * 0.25).min(8.0 * st.unit);
    if mac {
        c.round_rect(x, y, w, h, radius, col, 0.15);
    }
    let points = points.max(2);
    let step = iw as f32 / (points - 1) as f32; // px per sample

    if classic {
        let cell = (ih as f32 / 4.0).max(4.0 * st.unit);
        let mut gy = iy as f32 + ih as f32 - cell;
        while gy > iy as f32 + 0.5 {
            c.fill(ix, gy.round() as i32, iw, 1, col, 0.16);
            gy -= cell;
        }
        // Vertical lines move left with the data, one sample per tick.
        let shift = (scroll as f32 * step) % cell;
        let mut gx = ix as f32 + iw as f32 - shift;
        while gx > ix as f32 {
            c.fill(gx.round() as i32, iy, 1, ih, col, 0.16);
            gx -= cell;
        }
    }

    if st.kind == Kind::Capsules {
        // Two series share the height and grow away from the middle.
        let half = if series.len() > 1 { (ih - (1.5 * st.unit).round().max(1.0) as i32) / 2 } else { ih };
        for (i, s) in series.iter().enumerate() {
            let top = if i == 0 { iy } else { iy + ih - half };
            capsules(c, (ix, top, iw, half), s.values, step, i > 0, st);
        }
        return;
    }

    // Half the line width, plus a little for antialiasing.
    let half = if classic { 0.6 } else { (LINE / 2.0 * st.unit).max(0.6) };
    // The plate keeps the curve off its rounded edges.
    let edge = if mac { half + 1.5 * st.unit } else { half };
    let yof = |val: f32| iy as f32 + ih as f32 - val.clamp(0.0, 1.0) * (ih as f32 - 2.0 * edge) - edge;

    let inside = |px: i32, py: i32| if mac { round_coverage((x, y, w, h), radius, px, py) } else { 1.0 };

    for s in series {
        let v = s.values;
        if v.is_empty() {
            continue;
        }
        if st.kind == Kind::Bars && s.line == Line::Solid {
            // Whole-pixel bars with a 1-px gap, newest at the right edge. When samples
            // are denser than bars, a bar shows the peak of the samples it covers.
            let pitch = step.max(3.0 * st.unit).round().max(2.0) as i32;
            let per_bar = pitch as f32 / step;
            let mut k = 0;
            loop {
                let right = ix + iw - k * pitch;
                let left = (right - pitch + 1).max(ix);
                if right <= ix {
                    break;
                }
                let from = (k as f32 * per_bar).floor() as usize;
                let to = (((k + 1) as f32 * per_bar).ceil() as usize).max(from + 1);
                if from >= v.len() {
                    break;
                }
                let peak = v.iter().rev().skip(from).take(to - from).fold(0f32, |m, x| m.max(*x));
                let top = iy as f32 + ih as f32 - peak.clamp(0.0, 1.0) * ih as f32;
                let top = top.min((iy + ih) as f32 - 1.0); // a 1-px stub for zero
                for px in left..right {
                    for ry in (top.floor() as i32).max(iy)..iy + ih {
                        let vcov = ((ry + 1) as f32 - top).clamp(0.0, 1.0);
                        c.blend(px, ry, col, 0.85 * vcov);
                    }
                }
                k += 1;
            }
            continue;
        }

        let n = v.len();
        if n < 2 {
            continue;
        }
        // Where samples are denser than the line is wide, it follows their mean.
        let calm = mac || (cfg!(target_os = "macos") && !classic);
        let v = &averaged(v, if calm { (2.5 * st.unit / step).round() as usize } else { 0 });
        let right = (ix + iw) as f32;
        // Points sit on pixel centres, so flat stretches stay one crisp pixel row.
        let (pts, per_sample) = if mac {
            let pts: Vec<_> = (0..n).map(|j| (right - (n - 1 - j) as f32 * step - 0.5, yof(v[j]))).collect();
            let parts = (step / 2.0).ceil().max(1.0) as usize;
            (smooth(&pts, parts), parts)
        } else {
            let at = |j: usize| ((right - (n - 1 - j) as f32 * step - 1.0).round() + 0.5, (yof(v[j]) - 0.5).round() + 0.5);
            ((0..n).map(at).collect(), 1)
        };
        let first = pts.iter().rposition(|p| p.0 <= ix as f32).unwrap_or(0);

        if s.line == Line::Solid && matches!(st.kind, Kind::Soft | Kind::Classic | Kind::Mac) {
            // Mean height of the line over each column, so no sample is skipped.
            let mut area = vec![(0f32, 0f32); iw as usize];
            for w in pts[first..].windows(2) {
                let ((x0, y0), (x1, y1)) = (w[0], w[1]);
                let from = (x0.max(ix as f32) as i32 - ix).max(0);
                let to = ((x1.min(right).ceil() as i32) - ix).min(iw);
                for cx in from..to {
                    let (a, b) = (x0.max((ix + cx) as f32), x1.min((ix + cx + 1) as f32));
                    if b > a {
                        let ym = y0 + (y1 - y0) * ((a + b) / 2.0 - x0) / (x1 - x0);
                        let e = &mut area[cx as usize];
                        e.0 += ym * (b - a);
                        e.1 += b - a;
                    }
                }
            }
            let bottom = (iy + ih) as f32;
            for (cx, &(sum, width)) in area.iter().enumerate() {
                if width <= 0.0 {
                    continue;
                }
                let top = sum / width;
                for ry in (top.floor() as i32).max(iy)..iy + ih {
                    let cov = ((ry + 1) as f32 - top).clamp(0.0, 1.0);
                    let a = if classic {
                        0.22
                    } else {
                        // Fades from the line down to nothing.
                        let t = ((ry as f32 + 0.5 - top) / (bottom - top).max(1.0)).clamp(0.0, 1.0);
                        if mac { 0.5 * (1.0 - t) * inside(ix + cx as i32, ry) } else { 0.32 * (1.0 - t) }
                    };
                    c.blend(ix + cx as i32, ry, col, a * cov * width);
                }
            }
        }

        // The line keeps its width on slopes, and dashes are measured along it.
        // They restart every few samples, so the pattern moves with the data.
        let (dash_on, dash_period) = (3.5 * st.unit, 6.0 * st.unit);
        let block = ((4.0 * dash_period / step).ceil() as i64).max(1);
        let mut cov = vec![0f32; (iw * ih) as usize];
        let mut along = 0f32;
        for j in first..pts.len() - 1 {
            let age = (n - 1) as i64 - (j / per_sample) as i64;
            if j % per_sample == 0 && (scroll as i64 - age).rem_euclid(block) == 0 {
                along = 0.0;
            }
            let ((x0, y0), (x1, y1)) = (pts[j], pts[j + 1]);
            let (dx, dy) = (x1 - x0, y1 - y0);
            let len2 = dx * dx + dy * dy;
            let len = len2.sqrt();
            let px0 = ((x0.min(x1) - half - 1.0).floor() as i32).max(ix);
            let px1 = ((x0.max(x1) + half + 1.0).ceil() as i32).min(ix + iw);
            let py0 = ((y0.min(y1) - half - 1.0).floor() as i32).max(iy);
            let py1 = ((y0.max(y1) + half + 1.0).ceil() as i32).min(iy + ih);
            for py in py0..py1 {
                for px in px0..px1 {
                    let (cx, cy) = (px as f32 + 0.5, py as f32 + 0.5);
                    let t = (((cx - x0) * dx + (cy - y0) * dy) / len2).clamp(0.0, 1.0);
                    let d = (cx - x0 - t * dx).hypot(cy - y0 - t * dy);
                    let a = (half + 0.5 - d).clamp(0.0, 1.0);
                    if a <= 0.0 || (s.line == Line::Dashed && (along + t * len) % dash_period >= dash_on) {
                        continue;
                    }
                    let k = ((py - iy) * iw + px - ix) as usize;
                    cov[k] = cov[k].max(a);
                }
            }
            along += len;
        }
        for (k, &a) in cov.iter().enumerate() {
            if a > 0.0 {
                let (px, py) = (ix + k as i32 % iw, iy + k as i32 / iw);
                c.blend(px, py, col, a * inside(px, py));
            }
        }
    }

    if classic {
        c.fill(x, y, w, 1, col, 1.0);
        c.fill(x, y + h - 1, w, 1, col, 1.0);
        c.fill(x, y + 1, 1, h - 2, col, 1.0);
        c.fill(x + w - 1, y + 1, 1, h - 2, col, 1.0);
    }
}

/// Each capsule shows the peak of the samples it covers, the newest at the right edge.
/// `down`: they fill from the top.
fn capsules(c: &mut Canvas, (x, y, w, h): (i32, i32, i32, i32), v: &[f32], step: f32, down: bool, st: &GraphStyle) {
    let wide = (3.0 * st.unit).round().max(2.0) as i32;
    let gap = (1.5 * st.unit).round().max(1.0) as i32;
    let count = (w + gap) / (wide + gap);
    let samples = (wide + gap) as f32 / step;
    for k in 0..count {
        let left = x + w - wide - k * (wide + gap);
        let from = (k as f32 * samples).floor() as usize;
        let to = (((k + 1) as f32 * samples).ceil() as usize).max(from + 1);
        let peak = v.iter().rev().skip(from).take(to - from).fold(0f32, |m, x| m.max(*x));
        let level = peak.clamp(0.0, 1.0) * h as f32;
        for py in y..y + h {
            let from_start = if down { py - y } else { y + h - 1 - py };
            let full = (level - from_start as f32).clamp(0.0, 1.0);
            for px in left..left + wide {
                c.blend(px, py, st.color, (0.2 + 0.75 * full) * round_coverage((left, y, wide, h), wide as f32 / 2.0, px, py));
            }
        }
    }
}

/// Mean of `n` neighbours around each value.
fn averaged(v: &[f32], n: usize) -> Vec<f32> {
    let side = n / 2;
    let mean = |i: usize| {
        let near = &v[i.saturating_sub(side)..(i + side + 1).min(v.len())];
        near.iter().sum::<f32>() / near.len() as f32
    };
    (0..v.len()).map(mean).collect()
}

/// A curve through evenly spaced points, in `parts` pieces from point to point. It never
/// goes above or below its neighbours (monotone cubic interpolation).
fn smooth(pts: &[(f32, f32)], parts: usize) -> Vec<(f32, f32)> {
    let rise = |i: usize| pts[i + 1].1 - pts[i].1;
    let slope = |i: usize| {
        if i == 0 || i == pts.len() - 1 {
            return 0.0;
        }
        let (a, b) = (rise(i - 1), rise(i));
        if a * b <= 0.0 { 0.0 } else { 2.0 * a * b / (a + b) }
    };
    let mut out = vec![pts[0]];
    for i in 0..pts.len() - 1 {
        let ((x0, y0), (x1, y1), m0, m1) = (pts[i], pts[i + 1], slope(i), slope(i + 1));
        for k in 1..=parts {
            let t = k as f32 / parts as f32;
            let (t2, t3) = (t * t, t * t * t);
            let y = (2.0 * t3 - 3.0 * t2 + 1.0) * y0 + (t3 - 2.0 * t2 + t) * m0 + (3.0 * t2 - 2.0 * t3) * y1 + (t3 - t2) * m1;
            out.push((x0 + (x1 - x0) * t, y));
        }
    }
    out
}

/// Rounds up to 1, 2 or 5 times a power of ten.
pub fn nice_ceiling(v: f64) -> f64 {
    if v <= 0.0 {
        return 1.0;
    }
    let p = 10f64.powf(v.log10().floor());
    for m in [1.0, 2.0, 5.0, 10.0] {
        if v <= m * p {
            return m * p;
        }
    }
    10.0 * p
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn curves_stay_between_their_points() {
        let pts = [(0.0, 5.0), (4.0, 5.0), (8.0, 0.0), (12.0, 9.0), (16.0, 10.0)];
        let curve = smooth(&pts, 4);
        assert_eq!(curve.len(), 17);
        for (i, w) in pts.windows(2).enumerate() {
            assert_eq!(curve[i * 4], w[0]);
            let (low, high) = (w[0].1.min(w[1].1), w[0].1.max(w[1].1));
            assert!(curve[i * 4..=i * 4 + 4].iter().all(|p| p.1 >= low - 1e-4 && p.1 <= high + 1e-4));
        }
    }
}
