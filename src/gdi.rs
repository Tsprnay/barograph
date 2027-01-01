//! What the renderer needs from Windows: a canvas is pushed to the screen with
//! UpdateLayeredWindow, or drawn on the acrylic of a glass window. GDI is only used to rasterise text into coverage masks (GDI itself
//! does not write alpha).

use std::collections::HashMap;
use std::rc::Rc;

use crate::render::{Canvas, FontKey, Mask};
use crate::util::wide;
use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::Graphics::Dwm::*;
use windows_sys::Win32::Graphics::Gdi::*;
use windows_sys::Win32::UI::Controls::MARGINS;
use windows_sys::Win32::UI::WindowsAndMessaging::{ULW_ALPHA, UpdateLayeredWindow};

impl Canvas {
    /// Present to a layered window (its size becomes the canvas size).
    pub fn present(&self, hwnd: HWND) -> bool {
        self.with_bitmap(|mem| unsafe {
            let size = SIZE { cx: self.w, cy: self.h };
            let src = POINT { x: 0, y: 0 };
            let bf = BLENDFUNCTION {
                BlendOp: AC_SRC_OVER as u8,
                BlendFlags: 0,
                SourceConstantAlpha: 255,
                AlphaFormat: AC_SRC_ALPHA as u8,
            };
            let none = std::ptr::null_mut();
            UpdateLayeredWindow(hwnd, none, std::ptr::null(), &size, mem, &src, 0, &bf, ULW_ALPHA) != 0
        })
    }

    /// Draws on a visible glass window of the same size. The copy keeps the alpha, and the
    /// acrylic shows through it.
    pub fn draw(&self, hwnd: HWND) -> bool {
        self.with_bitmap(|mem| unsafe {
            let dc = GetDC(hwnd);
            let ok = BitBlt(dc, 0, 0, self.w, self.h, mem, 0, 0, SRCCOPY) != 0;
            ReleaseDC(hwnd, dc);
            ok
        })
    }

    fn with_bitmap(&self, f: impl FnOnce(HDC) -> bool) -> bool {
        unsafe {
            let mem = CreateCompatibleDC(std::ptr::null_mut());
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
                ok = f(mem);
                SelectObject(mem, old);
                DeleteObject(bmp);
            }
            DeleteDC(mem);
            ok
        }
    }
}

/// Puts acrylic behind a window and rounds its corners. False before Windows 11 22H2.
pub fn make_glass(hwnd: HWND) -> bool {
    let all = MARGINS { cxLeftWidth: -1, cxRightWidth: -1, cyTopHeight: -1, cyBottomHeight: -1 };
    attribute(hwnd, DWMWA_SYSTEMBACKDROP_TYPE, DWMSBT_TRANSIENTWINDOW)
        && attribute(hwnd, DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_ROUND)
        && unsafe { DwmExtendFrameIntoClientArea(hwnd, &all) } >= 0
}

/// The acrylic follows this, not the theme of the taskbar.
pub fn set_dark(hwnd: HWND, dark: bool) {
    attribute(hwnd, DWMWA_USE_IMMERSIVE_DARK_MODE, dark as i32);
}

fn attribute(hwnd: HWND, which: i32, value: i32) -> bool {
    unsafe { DwmSetWindowAttribute(hwnd, which as u32, &value as *const i32 as *const _, 4) >= 0 }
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
