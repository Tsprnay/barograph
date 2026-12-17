//! Software rendering into a premultiplied BGRA buffer, pushed to the screen with
//! UpdateLayeredWindow. GDI is only used to rasterise text into coverage masks
//! (GDI itself does not write alpha).

use std::collections::HashMap;
use std::rc::Rc;

use crate::lang::{t, tr};
use crate::util::wide;
use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::Graphics::Gdi::*;
use windows_sys::Win32::UI::WindowsAndMessaging::{ULW_ALPHA, UpdateLayeredWindow};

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
        let (x0, y0, x1, y1) = (x as f32, y as f32, (x + w) as f32, (y + h) as f32);
        for yy in y.max(0)..(y + h).min(self.h) {
            for xx in x.max(0)..(x + w).min(self.w) {
                let (px, py) = (xx as f32 + 0.5, yy as f32 + 0.5);
                let cx = px.clamp(x0 + r, x1 - r);
                let cy = py.clamp(y0 + r, y1 - r);
                let d = ((px - cx).powi(2) + (py - cy).powi(2)).sqrt();
                let cov = (r - d + 0.5).clamp(0.0, 1.0);
                self.blend(xx, yy, c, a * cov);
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

    /// Present to a layered window (its size becomes the canvas size).
    pub fn present(&self, hwnd: HWND) -> bool {
        unsafe {
            let screen = GetDC(std::ptr::null_mut());
            let mem = CreateCompatibleDC(screen);
            let mut bi: BITMAPINFO = std::mem::zeroed();
            bi.bmiHeader = BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: self.w,
                biHeight: -self.h,
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB,
                ..std::mem::zeroed()
            };
            let mut bits: *mut core::ffi::c_void = std::ptr::null_mut();
            let bmp = CreateDIBSection(mem, &bi, DIB_RGB_COLORS, &mut bits, std::ptr::null_mut(), 0);
            let mut ok = false;
            if !bmp.is_null() && !bits.is_null() {
                std::ptr::copy_nonoverlapping(self.px.as_ptr(), bits as *mut u32, self.px.len());
                let old = SelectObject(mem, bmp);
                let size = SIZE { cx: self.w, cy: self.h };
                let src = POINT { x: 0, y: 0 };
                let bf = BLENDFUNCTION {
                    BlendOp: AC_SRC_OVER as u8,
                    BlendFlags: 0,
                    SourceConstantAlpha: 255,
                    AlphaFormat: AC_SRC_ALPHA as u8,
                };
                ok = UpdateLayeredWindow(hwnd, screen, std::ptr::null(), &size, mem, &src, 0, &bf, ULW_ALPHA) != 0;
                SelectObject(mem, old);
                DeleteObject(bmp);
            }
            DeleteDC(mem);
            ReleaseDC(std::ptr::null_mut(), screen);
            ok
        }
    }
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

/// Fonts cached by pixel size; created against the strip's DPI by the caller.
pub struct Text {
    fonts: HashMap<FontKey, HFONT>,
    /// Rasterised texts: captions and most values come back again and again.
    masks: HashMap<(FontKey, String), Rc<Mask>>,
    dc: HDC,
}

const MAX_MASKS: usize = 128;

impl Text {
    pub fn new() -> Text {
        Text { fonts: HashMap::new(), masks: HashMap::new(), dc: unsafe { CreateCompatibleDC(std::ptr::null_mut()) } }
    }

    fn font(&mut self, k: FontKey) -> HFONT {
        if let Some(f) = self.fonts.get(&k) {
            return *f;
        }
        let make = |face: &str| unsafe {
            let face = wide(face);
            CreateFontW(
                -k.px,
                0,
                0,
                0,
                if k.bold { 600 } else { 400 },
                0,
                0,
                0,
                DEFAULT_CHARSET as u32,
                OUT_DEFAULT_PRECIS as u32,
                CLIP_DEFAULT_PRECIS as u32,
                ANTIALIASED_QUALITY as u32,
                0,
                face.as_ptr(),
            )
        };
        // Segoe UI Variable is Windows 11's UI font; GDI silently substitutes a
        // missing face, so check what we actually got.
        let mut f = make("Segoe UI Variable Text");
        unsafe {
            let old = SelectObject(self.dc, f);
            let mut name = [0u16; 64];
            let n = GetTextFaceW(self.dc, name.len() as i32, name.as_mut_ptr());
            SelectObject(self.dc, old);
            if !String::from_utf16_lossy(&name[..n.max(0) as usize]).starts_with("Segoe UI Variable") {
                DeleteObject(f);
                f = make("Segoe UI");
            }
        }
        self.fonts.insert(k, f);
        f
    }

    pub fn measure(&mut self, s: &str, k: FontKey) -> (i32, i32) {
        let f = self.font(k);
        let w: Vec<u16> = s.encode_utf16().collect();
        let mut sz = SIZE { cx: 0, cy: 0 };
        unsafe {
            let old = SelectObject(self.dc, f);
            GetTextExtentPoint32W(self.dc, w.as_ptr(), w.len() as i32, &mut sz);
            SelectObject(self.dc, old);
        }
        (sz.cx, sz.cy)
    }

    /// Coverage mask of the text; its height is the font's line height.
    pub fn mask(&mut self, s: &str, k: FontKey) -> Rc<Mask> {
        let key = (k, s.to_string());
        if let Some(m) = self.masks.get(&key) {
            return m.clone();
        }
        if self.masks.len() >= MAX_MASKS {
            self.masks.clear();
        }
        let m = Rc::new(self.rasterise(s, k));
        self.masks.insert(key, m.clone());
        m
    }

    fn rasterise(&mut self, s: &str, k: FontKey) -> Mask {
        let (w, h) = self.measure(s, k);
        let (w, h) = (w.max(1) + 2, h.max(1));
        let f = self.font(k);
        let txt: Vec<u16> = s.encode_utf16().collect();
        let mut data = vec![0u8; (w * h) as usize];
        unsafe {
            let mut bi: BITMAPINFO = std::mem::zeroed();
            bi.bmiHeader = BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: w,
                biHeight: -h,
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB,
                ..std::mem::zeroed()
            };
            let mut bits: *mut core::ffi::c_void = std::ptr::null_mut();
            let bmp = CreateDIBSection(self.dc, &bi, DIB_RGB_COLORS, &mut bits, std::ptr::null_mut(), 0);
            if bmp.is_null() || bits.is_null() {
                return Mask { w, h, data };
            }
            let oldb = SelectObject(self.dc, bmp);
            let oldf = SelectObject(self.dc, f);
            SetBkMode(self.dc, TRANSPARENT as _);
            SetTextColor(self.dc, 0x00FF_FFFF);
            TextOutW(self.dc, 1, 0, txt.as_ptr(), txt.len() as i32);
            GdiFlush();
            let src = std::slice::from_raw_parts(bits as *const u32, (w * h) as usize);
            for (d, s) in data.iter_mut().zip(src) {
                let v = ((s >> 8) & 0xFF) as f32 / 255.0;
                // Slight gamma lift: grey-scale AA text looks thin on a transparent strip.
                *d = (v.powf(0.85) * 255.0).round() as u8;
            }
            SelectObject(self.dc, oldf);
            SelectObject(self.dc, oldb);
            DeleteObject(bmp);
        }
        Mask { w, h, data }
    }

    pub fn clear(&mut self) {
        self.masks.clear();
        for (_, f) in self.fonts.drain() {
            unsafe { DeleteObject(f) };
        }
    }
}

impl Drop for Text {
    fn drop(&mut self) {
        self.clear();
        unsafe { DeleteDC(self.dc) };
    }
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
}

impl Kind {
    pub const ALL: [Kind; 4] = [Kind::Line, Kind::Soft, Kind::Bars, Kind::Classic];

    pub fn from_u32(v: u32) -> Kind {
        Kind::ALL.get(v as usize).copied().unwrap_or(Kind::Line)
    }

    pub fn title(self) -> &'static str {
        match self {
            Kind::Line => tr(t::STYLE_LINE),
            Kind::Soft => tr(t::STYLE_SOFT),
            Kind::Bars => tr(t::STYLE_BARS),
            Kind::Classic => tr(t::STYLE_CLASSIC),
        }
    }
}

pub struct GraphStyle {
    pub color: Rgb,
    pub kind: Kind,
    /// Px(1) on this DPI, used for line width, dash length and grid spacing.
    pub unit: f32,
}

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

    // Half the line width, plus a little for antialiasing.
    let half = if classic { 0.6 } else { (0.75 * st.unit).max(0.7) };
    let yof = |val: f32| iy as f32 + ih as f32 - val.clamp(0.0, 1.0) * (ih as f32 - 2.0 * half) - half;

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
        let right = (ix + iw) as f32;
        // Points sit on pixel centres, so flat stretches stay one crisp pixel row.
        let pts: Vec<(f32, f32)> = (0..n)
            .map(|j| ((right - (n - 1 - j) as f32 * step - 1.0).round() + 0.5, (yof(v[j]) - 0.5).round() + 0.5))
            .collect();
        let first = pts.iter().rposition(|p| p.0 <= ix as f32).unwrap_or(0);

        if s.line == Line::Solid && matches!(st.kind, Kind::Soft | Kind::Classic) {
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
                        0.32 * (1.0 - t)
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
        for j in first..n - 1 {
            if (scroll as i64 - (n - 1 - j) as i64).rem_euclid(block) == 0 {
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
                c.blend(ix + k as i32 % iw, iy + k as i32 / iw, col, a);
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
