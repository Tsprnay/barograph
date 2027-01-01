//! Rasterises text into coverage masks with Core Text.

use std::collections::HashMap;
use std::ffi::c_void;
use std::rc::Rc;

use objc2::AnyThread;
use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2_app_kit::{NSFont, NSFontAttributeName, NSFontWeightMedium};
use objc2_core_foundation::{CFAttributedString, CFRetained};
use objc2_core_graphics::{CGColorSpace, CGContext};
use objc2_core_text::{CTLine, kCTForegroundColorFromContextAttributeName};
use objc2_foundation::{NSAttributedString, NSDictionary, NSNumber, NSString};

use crate::render::{FontKey, Mask};

const MAX_MASKS: usize = 128;

pub struct Text {
    fonts: HashMap<FontKey, Retained<NSFont>>,
    /// Rasterised texts: captions and most values come back again and again.
    masks: HashMap<(FontKey, String), Rc<Mask>>,
}

impl Text {
    pub fn new() -> Text {
        Text { fonts: HashMap::new(), masks: HashMap::new() }
    }

    fn line(&mut self, s: &str, k: FontKey) -> (CFRetained<CTLine>, Retained<NSFont>) {
        let font = self.fonts.entry(k).or_insert_with(|| NSFont::systemFontOfSize_weight(k.px as f64, unsafe { NSFontWeightMedium }));
        unsafe {
            // NSString and CFString are the same thing, as are the attributed ones.
            let from_context = &*(kCTForegroundColorFromContextAttributeName as *const _ as *const NSString);
            let yes = NSNumber::new_bool(true);
            let values: [&AnyObject; 2] = [font, &yes];
            let attributes = NSDictionary::from_slices(&[NSFontAttributeName, from_context], &values);
            let text = NSAttributedString::initWithString_attributes(NSAttributedString::alloc(), &NSString::from_str(s), Some(&attributes));
            let text = &*(Retained::as_ptr(&text) as *const CFAttributedString);
            (CTLine::with_attributed_string(text), font.clone())
        }
    }

    /// Width of the text and line height of the font.
    pub fn measure(&mut self, s: &str, k: FontKey) -> (i32, i32) {
        let (line, font) = self.line(s, k);
        let none = std::ptr::null_mut();
        let w = unsafe { line.typographic_bounds(none, none, none) };
        (w.ceil() as i32, (font.ascender().ceil() - font.descender().floor()) as i32)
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
        let (line, font) = self.line(s, k);
        let mut data = vec![0u8; (w * h) as usize];
        let gray = CGColorSpace::new_device_gray();
        let c = unsafe { bitmap(data.as_mut_ptr() as *mut c_void, (w, h), 8, w as usize, gray.as_deref(), 0) };
        if let Some(c) = &c {
            CGContext::set_should_smooth_fonts(Some(c), false);
            CGContext::set_gray_fill_color(Some(c), 1.0, 1.0);
            CGContext::set_text_position(Some(c), 1.0, -font.descender().floor());
            unsafe { line.draw(c) };
        }
        drop(c);
        Mask { w, h, data }
    }
}

/// A context that draws into `data`, which must outlive it.
pub unsafe fn bitmap(data: *mut c_void, (w, h): (i32, i32), bits: usize, row: usize, space: Option<&CGColorSpace>, info: u32) -> Option<CFRetained<CGContext>> {
    #[link(name = "CoreGraphics", kind = "framework")]
    unsafe extern "C" {
        fn CGBitmapContextCreate(data: *mut c_void, w: usize, h: usize, bits: usize, row: usize, space: Option<&CGColorSpace>, info: u32) -> *mut CGContext;
    }
    let c = unsafe { CGBitmapContextCreate(data, w as usize, h as usize, bits, row, space, info) };
    std::ptr::NonNull::new(c).map(|c| unsafe { CFRetained::from_raw(c) })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn text_leaves_ink() {
        let mut t = Text::new();
        let k = FontKey { px: 24, bold: false };
        let (w, h) = t.measure("100%", k);
        assert!(w > 30 && w < 120 && (24..40).contains(&h), "{w} {h}");
        let m = t.mask("100%", k);
        assert!(m.data.iter().any(|v| *v > 200));
        // Nothing is cut off at the sides.
        assert!((0..m.h).all(|y| m.data[(y * m.w) as usize] < 128 && m.data[(y * m.w + m.w - 1) as usize] < 128));
    }
}
