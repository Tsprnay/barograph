//! Finds where Explorer's own things are on each taskbar: the clock, the app buttons
//! and the Widgets (weather) button.
//!
//! Windows 11 draws them with XAML, without windows, so their places can only be read
//! through UI Automation. Those calls wait for Explorer, and Explorer can wait for our
//! strip, so they run on a thread of their own, never on the UI thread.
//!
//! A look costs some 20 ms of processor time, most of it in Explorer. So the taskbar is
//! looked at when something happened that may have changed it (see `poke`), and
//! otherwise only once in a while.

use std::collections::HashMap;
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

use windows::Win32::Foundation::{HWND, RECT};
use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx};
use windows::Win32::System::Variant::VARIANT;
use windows::Win32::UI::Accessibility::*;
use windows::core::{BSTR, Interface};

// UI Automation ids of the taskbar's parts, and the class of an app button.
const TRAY_ICON: &str = "SystemTrayIcon";
const WIDGETS: &str = "WidgetsButton";
const START: &str = "StartButton";
const SEARCH: &str = "SearchButton";
const TASK_VIEW: &str = "TaskViewButton";
const APP_BUTTON: &str = "Taskbar.TaskListButtonAutomationPeer";

/// For what nobody tells us about: a pinned app, a longer date.
const EVERY: Duration = Duration::from_secs(30);
/// After a poke: lets the taskbar finish its animation, and gathers several pokes.
const SETTLE: Duration = Duration::from_millis(700);
/// Until the next look when the last one failed or saw things still changing.
const AGAIN: Duration = Duration::from_secs(2);

/// Screen coordinates of the left and top edge of the clock and tray icons.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Clock {
    At(i32, i32),
    /// The taskbar shows no clock.
    Absent,
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Parts {
    pub clock: Clock,
    /// Start, search and the app buttons together, screen coordinates.
    pub apps: Option<RECT>,
    pub widgets: Option<RECT>,
}

#[derive(Default)]
struct State {
    bars: Vec<isize>,
    found: HashMap<isize, Parts>,
    poked: bool,
}

#[derive(Default)]
pub struct Locator {
    shared: Arc<(Mutex<State>, Condvar)>,
    started: bool,
}

impl Locator {
    /// Sets which taskbars to look at; the thread starts with the first one.
    pub fn watch(&mut self, bars: Vec<isize>) {
        let mut s = self.shared.0.lock().unwrap_or_else(|e| e.into_inner());
        if s.bars == bars {
            return;
        }
        s.found.retain(|b, _| bars.contains(b));
        s.bars = bars;
        drop(s);
        if !self.started {
            self.started = true;
            let shared = self.shared.clone();
            // Not joined at exit: it may be waiting for Explorer.
            let _ = std::thread::Builder::new().name("explorer".into()).spawn(move || run(&shared));
        }
        self.shared.1.notify_one();
    }

    /// Something happened that may have moved things on a taskbar.
    pub fn poke(&self) {
        self.shared.0.lock().unwrap_or_else(|e| e.into_inner()).poked = true;
        self.shared.1.notify_one();
    }

    /// None until the taskbar has been looked at.
    pub fn get(&self, bar: isize) -> Option<Parts> {
        self.shared.0.lock().unwrap_or_else(|e| e.into_inner()).found.get(&bar).copied()
    }
}

fn run(shared: &(Mutex<State>, Condvar)) {
    let Ok(finder) = Finder::new() else { return };
    let mut empty: HashMap<isize, u32> = HashMap::new();
    loop {
        let bars = shared.0.lock().unwrap_or_else(|e| e.into_inner()).bars.clone();
        let mut again = false;
        for bar in &bars {
            // A failed read keeps the last known place.
            let Ok(c) = finder.find(*bar) else {
                again = true;
                continue;
            };
            // Explorer rebuilding its taskbar looks like "no clock" for a moment.
            let misses = empty.entry(*bar).or_default();
            *misses = if c.clock == Clock::Absent { *misses + 1 } else { 0 };
            if *misses == 1 {
                again = true;
                continue;
            }
            let mut s = shared.0.lock().unwrap_or_else(|e| e.into_inner());
            if s.bars.contains(bar) {
                again |= s.found.insert(*bar, c) != Some(c);
            }
        }
        empty.retain(|b, _| bars.contains(b));

        let s = shared.0.lock().unwrap_or_else(|e| e.into_inner());
        let quiet = |s: &mut State| s.bars == bars && !s.poked;
        // With nothing to watch there is nothing to wake up for.
        let mut s = if bars.is_empty() {
            shared.1.wait_while(s, |s| s.bars == bars).unwrap_or_else(|e| e.into_inner())
        } else {
            shared.1.wait_timeout_while(s, if again { AGAIN } else { EVERY }, quiet).unwrap_or_else(|e| e.into_inner()).0
        };
        // A new taskbar is looked at right away, its strip is waiting for the answer.
        if s.poked && s.bars == bars {
            // A poke during the pause gets a look of its own.
            s.poked = false;
            drop(s);
            std::thread::sleep(SETTLE);
        }
    }
}

struct Finder {
    uia: IUIAutomation,
    parts: IUIAutomationCondition,
    cache: IUIAutomationCacheRequest,
}

impl Finder {
    fn new() -> windows::core::Result<Finder> {
        unsafe {
            CoInitializeEx(None, COINIT_MULTITHREADED).ok()?;
            let uia: IUIAutomation = CoCreateInstance(&CUIAutomation8, None, CLSCTX_INPROC_SERVER)?;
            if let Ok(u2) = uia.cast::<IUIAutomation2>() {
                let _ = u2.SetConnectionTimeout(2000);
                let _ = u2.SetTransactionTimeout(2000);
            }
            let is = |property, value: &str| uia.CreatePropertyCondition(property, &VARIANT::from(BSTR::from(value)));
            let mut parts = is(UIA_ClassNamePropertyId, APP_BUTTON)?;
            for id in [TRAY_ICON, WIDGETS, START, SEARCH, TASK_VIEW] {
                parts = uia.CreateOrCondition(&parts, &is(UIA_AutomationIdPropertyId, id)?)?;
            }
            let cache = uia.CreateCacheRequest()?;
            cache.AddProperty(UIA_BoundingRectanglePropertyId)?;
            cache.AddProperty(UIA_AutomationIdPropertyId)?;
            Ok(Finder { uia, parts, cache })
        }
    }

    fn find(&self, bar: isize) -> windows::core::Result<Parts> {
        unsafe {
            let root = self.uia.ElementFromHandle(HWND(bar as *mut _))?;
            let all = root.FindAllBuildCache(TreeScope_Descendants, &self.parts, &self.cache)?;
            let (mut tray, mut apps, mut widgets) = (None, None, None);
            for i in 0..all.Length()? {
                let e = all.GetElement(i)?;
                let r = e.CachedBoundingRectangle()?;
                if r.right <= r.left || r.bottom <= r.top {
                    continue;
                }
                let id = e.CachedAutomationId()?.to_string();
                let part = match id.as_str() {
                    TRAY_ICON => &mut tray,
                    WIDGETS => &mut widgets,
                    _ => &mut apps,
                };
                *part = Some(part.map_or(r, |p| union(p, r)));
            }
            Ok(Parts { clock: tray.map_or(Clock::Absent, |r: RECT| Clock::At(r.left, r.top)), apps, widgets })
        }
    }
}

fn union(a: RECT, b: RECT) -> RECT {
    RECT { left: a.left.min(b.left), top: a.top.min(b.top), right: a.right.max(b.right), bottom: a.bottom.max(b.bottom) }
}
