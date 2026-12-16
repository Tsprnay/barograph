//! Connected monitors: a stable id to remember settings by, and a readable name.

use crate::lang::tr;
use windows_sys::Win32::Devices::Display::*;
use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::Graphics::Gdi::*;

#[derive(Clone, Debug)]
pub struct Monitor {
    /// Follows the physical monitor and port, unlike "DISPLAY1", which is renumbered.
    pub id: String,
    /// Empty when Windows has no name for it.
    name: String,
    builtin: bool,
    gdi: String,
    size: (i32, i32),
    left: i32,
    pub primary: bool,
}

impl Monitor {
    /// Text for the menu; `number` counts from 1.
    pub fn label(&self, number: usize) -> String {
        let name = match (self.name.as_str(), self.builtin) {
            ("", true) => tr("Built-in display", "Встроенный экран"),
            ("", false) => tr("Monitor", "Монитор"),
            (n, _) => n,
        };
        let main = if self.primary { tr(", main", ", основной") } else { "" };
        format!("{number}. {name} ({}×{}{main})", self.size.0, self.size.1)
    }
}

fn text(buf: &[u16]) -> String {
    let n = buf.iter().position(|c| *c == 0).unwrap_or(buf.len());
    String::from_utf16_lossy(&buf[..n])
}

/// Device name ("\\.\DISPLAY1") of the monitor a window is on.
pub fn gdi_name(hwnd: HWND) -> String {
    unsafe { info(MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST)) }.map(|i| text(&i.szDevice)).unwrap_or_default()
}

pub fn find<'a>(list: &'a [Monitor], gdi: &str) -> Option<&'a Monitor> {
    list.iter().find(|m| m.gdi == gdi)
}

fn info(m: HMONITOR) -> Option<MONITORINFOEXW> {
    let mut i = MONITORINFOEXW::default();
    i.monitorInfo.cbSize = std::mem::size_of::<MONITORINFOEXW>() as u32;
    (unsafe { GetMonitorInfoW(m, &mut i as *mut _ as *mut MONITORINFO) } != 0).then_some(i)
}

/// All monitors, the main one first, then left to right.
pub fn list() -> Vec<Monitor> {
    unsafe extern "system" fn add(m: HMONITOR, _: HDC, _: *mut RECT, out: LPARAM) -> i32 {
        unsafe { (*(out as *mut Vec<HMONITOR>)).push(m) };
        1
    }
    let mut handles: Vec<HMONITOR> = Vec::new();
    unsafe { EnumDisplayMonitors(std::ptr::null_mut(), std::ptr::null(), Some(add), &mut handles as *mut _ as LPARAM) };

    let names = names();
    let mut out: Vec<Monitor> = handles
        .into_iter()
        .filter_map(info)
        .map(|i| {
            let gdi = text(&i.szDevice);
            let r = i.monitorInfo.rcMonitor;
            let known = names.iter().find(|n| n.gdi == gdi);
            Monitor {
                // Remote sessions have no display paths: the device name has to do.
                id: known.map(|n| n.path.clone()).filter(|p| !p.is_empty()).unwrap_or_else(|| gdi.clone()),
                name: known.map(|n| n.name.clone()).unwrap_or_default(),
                builtin: known.is_some_and(|n| n.builtin),
                gdi,
                size: (r.right - r.left, r.bottom - r.top),
                left: r.left,
                primary: i.monitorInfo.dwFlags & 1 != 0, // MONITORINFOF_PRIMARY
            }
        })
        .collect();
    out.sort_by_key(|m| (!m.primary, m.left));
    out
}

struct Name {
    gdi: String,
    path: String,
    name: String,
    builtin: bool,
}

fn names() -> Vec<Name> {
    let mut out = Vec::new();
    unsafe {
        let (mut np, mut nm) = (0u32, 0u32);
        if GetDisplayConfigBufferSizes(QDC_ONLY_ACTIVE_PATHS, &mut np, &mut nm) != 0 {
            return out;
        }
        let mut paths = vec![DISPLAYCONFIG_PATH_INFO::default(); np as usize];
        let mut modes = vec![DISPLAYCONFIG_MODE_INFO::default(); nm as usize];
        let r = QueryDisplayConfig(
            QDC_ONLY_ACTIVE_PATHS,
            &mut np,
            paths.as_mut_ptr(),
            &mut nm,
            modes.as_mut_ptr(),
            std::ptr::null_mut(),
        );
        if r != 0 {
            return out;
        }
        for p in paths.iter().take(np as usize) {
            let mut src = DISPLAYCONFIG_SOURCE_DEVICE_NAME::default();
            src.header = DISPLAYCONFIG_DEVICE_INFO_HEADER {
                r#type: DISPLAYCONFIG_DEVICE_INFO_GET_SOURCE_NAME,
                size: std::mem::size_of_val(&src) as u32,
                adapterId: p.sourceInfo.adapterId,
                id: p.sourceInfo.id,
            };
            let mut dst = DISPLAYCONFIG_TARGET_DEVICE_NAME::default();
            dst.header = DISPLAYCONFIG_DEVICE_INFO_HEADER {
                r#type: DISPLAYCONFIG_DEVICE_INFO_GET_TARGET_NAME,
                size: std::mem::size_of_val(&dst) as u32,
                adapterId: p.targetInfo.adapterId,
                id: p.targetInfo.id,
            };
            if DisplayConfigGetDeviceInfo(&mut src.header) != 0 || DisplayConfigGetDeviceInfo(&mut dst.header) != 0 {
                continue;
            }
            out.push(Name {
                gdi: text(&src.viewGdiDeviceName),
                path: text(&dst.monitorDevicePath),
                name: text(&dst.monitorFriendlyDeviceName),
                builtin: matches!(
                    dst.outputTechnology,
                    DISPLAYCONFIG_OUTPUT_TECHNOLOGY_INTERNAL | DISPLAYCONFIG_OUTPUT_TECHNOLOGY_DISPLAYPORT_EMBEDDED
                ),
            });
        }
    }
    out
}
