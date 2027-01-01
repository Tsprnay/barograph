//! Barograph on macOS: the graphs are one item in the menu bar. Hovering shows the card,
//! a click opens the menu.

pub mod autostart;
pub mod counters;
pub mod processes;
pub mod store;
pub mod text;

use std::cell::RefCell;
use std::ffi::c_void;
use std::time::{Duration, Instant};

use dispatch2::DispatchQueue;
use objc2::rc::Retained;
use objc2::runtime::{AnyObject, NSObject, NSObjectProtocol, ProtocolObject};
use objc2::{AnyThread, MainThreadMarker, MainThreadOnly, Message, available, define_class, msg_send, sel};
use objc2_app_kit::*;
use objc2_core_graphics::{CGBitmapContextCreateImage, CGColorSpace};
use objc2_foundation::*;

use crate::lang::{self, fill, t, tr};
use crate::metrics::Sampler;
use crate::render::{Canvas, Kind, Text};
use crate::settings::{Display, HISTORIES, INTERVALS, Metric, Settings, network_bits, network_choices};
use crate::view::{self, Rect, Tile, View, Widths, fg, lists_apps, px};

const CARD_DELAY: f64 = 0.4;
const CARD_CORNER: i32 = 16;

/// An item that finds no room in the menu bar (the notch takes a lot of it) is not shown
/// at all. For this long after a start or a change, narrower looks are tried then.
const ROOM_SEARCH: Duration = Duration::from_secs(12);

// Menu command ids.
const CMD_METRIC: isize = 100;
const CMD_NETWORK: isize = 150;
const CMD_DISPLAY: isize = 200;
const CMD_SIZE: isize = 210;
const CMD_INTERVAL: isize = 220;
const CMD_HISTORY: isize = 230;
const CMD_STYLE: isize = 240;
const CMD_COLORED: isize = 248;
const CMD_BYTES: isize = 250;
const CMD_BITS: isize = 251;
const CMD_MONITOR_APP: isize = 271;
const CMD_AUTOSTART: isize = 272;
const CMD_QUIT: isize = 273;
const CMD_LANGUAGE: isize = 1000;

thread_local! {
    static APP: RefCell<Option<App>> = const { RefCell::new(None) };
}

/// Runs `f` on the app state. AppKit can call back while it is in use; such a call skips.
fn with_app<R>(f: impl FnOnce(&mut App) -> R) -> Option<R> {
    APP.with(|a| a.try_borrow_mut().ok().and_then(|mut g| g.as_mut().map(f)))
}

struct App {
    mtm: MainThreadMarker,
    delegate: Retained<Delegate>,
    item: Retained<NSStatusItem>,
    card: Retained<NSPanel>,
    card_image: Retained<NSImageView>,
    /// Blurs what is behind the card before macOS 26, which has real glass.
    blur: Option<Retained<NSVisualEffectView>>,
    settings: Settings,
    sampler: Sampler,
    text: Text,
    widths: Widths,
    tiles: Vec<Tile>,
    /// Pixels per point, times 96.
    dpi: u32,
    size: (i32, i32),
    /// Index into the looks: the chosen one or a narrower one.
    level: usize,
    searching: Instant,
    unseen: u32,
    hover: Option<usize>,
    card_timer: Option<Retained<NSTimer>>,
    menu_open: bool,
    /// Picture in the menu bar, to skip setting the same one again.
    shown: Vec<u32>,
    _awake: Retained<ProtocolObject<dyn NSObjectProtocol>>,
}

impl App {
    fn button(&self) -> Option<Retained<NSStatusBarButton>> {
        self.item.button(self.mtm)
    }

    /// Lays out the tiles for the current settings and sharpest screen.
    fn layout(&mut self) {
        let scale = NSScreen::screens(self.mtm).iter().map(|s| s.backingScaleFactor()).fold(1.0, f64::max);
        self.dpi = (96.0 * scale).round() as u32;
        let looks = self.settings.looks();
        self.level = self.level.min(looks.len() - 1);
        let h = (NSStatusBar::systemStatusBar().thickness() * scale).round() as i32;
        let metrics = self.settings.enabled();
        let (tiles, w) = view::row(&mut self.text, &mut self.widths, &metrics, looks[self.level], h, self.dpi, self.settings.bits);
        self.tiles = tiles;
        if self.size != (w, h) {
            self.size = (w, h);
            self.item.setLength(w as f64 / scale);
        }
    }

    /// Settings changed: back to the chosen look.
    fn restart_layout(&mut self) {
        self.level = 0;
        self.unseen = 0;
        self.searching = Instant::now();
        self.hover = None;
        self.hide_card();
        self.layout();
        self.paint();
    }

    fn seen(&self) -> bool {
        let window = self.button().and_then(|b| b.window());
        window.is_some_and(|w| w.occlusionState().contains(NSWindowOcclusionState::Visible))
    }

    fn on_sample(&mut self) {
        let seen = self.seen();
        if self.searching.elapsed() < ROOM_SEARCH {
            self.unseen = if seen { 0 } else { self.unseen + 1 };
            if self.unseen >= 3 && self.level + 1 < self.settings.looks().len() {
                self.level += 1;
                self.unseen = 0;
            }
        } else if !seen {
            return; // a full-screen app, a locked or sleeping screen
        }
        self.layout();
        self.paint();
        if self.card.isVisible() {
            self.paint_card();
        }
    }

    fn view(&self, points: usize) -> View {
        View::take(&self.sampler.data.lock().unwrap_or_else(|e| e.into_inner()), points)
    }

    fn paint(&mut self) {
        let Some(button) = self.button() else { return };
        // The menu bar takes its colour from the wallpaper, not from the system theme.
        let light = is_light(&button.effectiveAppearance());
        let view = self.view(self.settings.history as usize);
        let look = self.settings.looks()[self.level].0;
        let p = |v| px(v, self.dpi);
        let (w, h) = self.size;
        let mut c = Canvas::new(w, h);
        for (i, tile) in self.tiles.iter().enumerate() {
            if Some(i) == self.hover {
                let r = tile.rect;
                c.round_rect(r.x - p(2), 0, r.w + p(4), h, p(4) as f32, fg(light), 0.12);
            }
            view::draw_tile(&mut c, &mut self.text, tile, &view, &self.settings, look, light, self.dpi);
        }
        if c.px != self.shown {
            button.setImage(image(&mut c, self.dpi).as_deref());
            self.shown = c.px;
        }
    }

    // ------------------------------------------------------------ hover card

    fn on_mouse(&mut self, at: Option<NSPoint>) {
        let tile = at.filter(|_| !self.menu_open).and_then(|at| self.tile_at(at));
        if tile == self.hover {
            return;
        }
        self.hover = tile;
        self.sampler.top(tile.map(|i| self.tiles[i].metric).filter(|m| lists_apps(*m)));
        if tile.is_none() {
            self.hide_card();
        } else if self.card.isVisible() {
            self.paint_card();
        } else if self.card_timer.is_none() {
            let target: &AnyObject = &self.delegate;
            self.card_timer = Some(unsafe {
                NSTimer::scheduledTimerWithTimeInterval_target_selector_userInfo_repeats(CARD_DELAY, target, sel!(showCard:), None, false)
            });
        }
        self.paint();
    }

    /// Left edge of the picture in the button, which may be wider.
    fn inset(&self, button: &NSStatusBarButton) -> f64 {
        (button.bounds().size.width - self.points(self.size.0)) / 2.0
    }

    fn points(&self, pixels: i32) -> f64 {
        pixels as f64 * 96.0 / self.dpi as f64
    }

    fn tile_at(&self, in_window: NSPoint) -> Option<usize> {
        let button = self.button()?;
        let at = button.convertPoint_fromView(in_window, None);
        let x = ((at.x - self.inset(&button)) * self.dpi as f64 / 96.0) as i32;
        let p4 = px(4, self.dpi);
        self.tiles.iter().position(|t| Rect { x: t.rect.x - p4, w: t.rect.w + 2 * p4, ..t.rect }.contains(x, 0))
    }

    fn paint_card(&mut self) {
        let Some(tile) = self.hover.and_then(|i| self.tiles.get(i)).copied() else { return };
        let Some(button) = self.button() else { return };
        let Some(window) = button.window() else { return };
        let light = is_light(&NSApplication::sharedApplication(self.mtm).effectiveAppearance());
        let apps = {
            let d = self.sampler.data.lock().unwrap_or_else(|e| e.into_inner());
            d.top.as_ref().filter(|t| t.metric == tile.metric).map(|t| t.apps.clone()).unwrap_or_default()
        };
        let view = self.view(view::card_points(&self.settings));
        let mut c = view::card(&mut self.text, tile.metric, &view, &apps, &self.settings, light, self.dpi, true);
        let size = NSSize::new(self.points(c.w), self.points(c.h));
        self.card_image.setImage(image(&mut c, self.dpi).as_deref());
        if let Some(blur) = &self.blur {
            let mut shape = Canvas::new(c.w, c.h);
            shape.round_rect(0, 0, c.w, c.h, px(CARD_CORNER, self.dpi) as f32, fg(true), 1.0);
            blur.setMaskImage(image(&mut shape, self.dpi).as_deref());
        }

        // Under the tile, on the same screen.
        let x = self.inset(&button) + self.points(tile.rect.x);
        let rect = NSRect::new(NSPoint::new(x, 0.0), NSSize::new(self.points(tile.rect.w), 1.0));
        let on_screen = window.convertRectToScreen(button.convertRect_toView(rect, None));
        let mut left = on_screen.origin.x + (on_screen.size.width - size.width) / 2.0;
        if let Some(s) = window.screen() {
            let (from, to) = (s.frame().origin.x + 8.0, s.frame().origin.x + s.frame().size.width - 8.0);
            left = left.clamp(from, (to - size.width).max(from));
        }
        let bottom = window.frame().origin.y - size.height - 6.0;
        self.card.setFrame_display(NSRect::new(NSPoint::new(left.round(), bottom.round()), size), true);
        self.card.orderFrontRegardless();
        self.card.invalidateShadow();
    }

    fn hide_card(&mut self) {
        if let Some(t) = self.card_timer.take() {
            t.invalidate();
        }
        self.sampler.top(None);
        self.card.orderOut(None);
    }

    // ------------------------------------------------------------ menu

    fn fill_menu(&self, menu: &NSMenu) {
        let st = &self.settings;
        menu.removeAllItems();
        let add = |to: &NSMenu, id: isize, text: &str, on: bool, enabled: bool| {
            let item = unsafe {
                NSMenuItem::initWithTitle_action_keyEquivalent(
                    NSMenuItem::alloc(self.mtm),
                    &NSString::from_str(text),
                    Some(sel!(command:)),
                    ns_string!(""),
                )
            };
            let target: &AnyObject = &self.delegate;
            unsafe { item.setTarget(Some(target)) };
            item.setTag(id);
            item.setState(if on { NSControlStateValueOn } else { NSControlStateValueOff });
            item.setEnabled(enabled);
            to.addItem(&item);
            item
        };
        let sep = |to: &NSMenu| to.addItem(&NSMenuItem::separatorItem(self.mtm));
        let sub = |to: &NSMenu, text: &str, on: bool| {
            let child = NSMenu::new(self.mtm);
            child.setAutoenablesItems(false);
            add(to, 0, text, on, true).setSubmenu(Some(&child));
            child
        };
        menu.setAutoenablesItems(false);

        let graphs = sub(menu, tr(t::GRAPHS), false);
        let only_one = st.enabled().len() == 1;
        let metric = |m: Metric| {
            let on = st.metrics & m.bit() != 0;
            let i = Metric::ALL.iter().position(|a| *a == m).unwrap_or(0);
            add(&graphs, CMD_METRIC + i as isize, &m.title(), on, !(on && only_one));
        };
        metric(Metric::Cpu);
        metric(Metric::Memory);
        metric(Metric::Disk);
        let now = st.metrics & network_bits();
        let network = sub(&graphs, &Metric::Network.title(), now != 0);
        let others = st.enabled().iter().any(|m| m.bit() & network_bits() == 0);
        for (i, (bits, text)) in network_choices().into_iter().enumerate() {
            add(&network, CMD_NETWORK + i as isize, tr(text), now == bits, bits != 0 || others);
        }
        metric(Metric::Gpu);

        let views = sub(menu, tr(t::VIEW), false);
        for (i, text) in [t::GRAPH_AND_VALUE, t::VALUE_OVER_GRAPH, t::GRAPH_ONLY, t::VALUE_ONLY].into_iter().enumerate() {
            add(&views, CMD_DISPLAY + i as isize, tr(text), st.display as usize == i, true);
        }
        let size = sub(menu, tr(t::GRAPH_WIDTH), false);
        for (i, text) in [t::NARROW, t::MEDIUM, t::WIDE].into_iter().enumerate() {
            add(&size, CMD_SIZE + i as isize, tr(text), st.graph_size as usize == i, true);
        }
        let style = sub(menu, tr(t::STYLE), false);
        for k in Kind::ALL {
            // The same look goes by the name of Task Manager on Windows.
            let title = if k == Kind::Classic { tr(t::STYLE_GRID) } else { k.title() };
            add(&style, CMD_STYLE + k as isize, title, st.style == k as u32, true);
        }
        sep(&style);
        add(&style, CMD_COLORED, tr(t::COLORED_GRAPHS), st.colored, true);
        let rate = sub(menu, tr(t::REFRESH_RATE), false);
        for (i, ms) in INTERVALS.iter().enumerate() {
            add(&rate, CMD_INTERVAL + i as isize, &fill(t::EVERY_SECONDS, &[&(*ms as f32 / 1000.0)]), st.interval_ms == *ms, true);
        }
        sep(&rate);
        for (i, n) in HISTORIES.iter().enumerate() {
            add(&rate, CMD_HISTORY + i as isize, &fill(t::HISTORY_POINTS, &[n]), st.history == *n, true);
        }
        let units = sub(menu, tr(t::NETWORK_UNITS), false);
        add(&units, CMD_BYTES, tr(t::BYTES_PER_SECOND), !st.bits, true);
        add(&units, CMD_BITS, tr(t::BITS_PER_SECOND), st.bits, true);

        let title = tr(t::LANGUAGE);
        let english = lang::LANGS[0].text[t::LANGUAGE];
        let langs = sub(menu, &if title == english { title.to_string() } else { format!("{title} / {english}") }, false);
        add(&langs, CMD_LANGUAGE, tr(t::SAME_AS_MACOS), st.language.is_empty(), true);
        for (i, l) in lang::LANGS.iter().enumerate() {
            add(&langs, CMD_LANGUAGE + 1 + i as isize, l.name, st.language.eq_ignore_ascii_case(l.code), true);
        }

        sep(menu);
        add(menu, CMD_MONITOR_APP, tr(t::OPEN_ACTIVITY_MONITOR), false, true);
        add(menu, CMD_AUTOSTART, tr(t::OPEN_AT_LOGIN), autostart::enabled(), autostart::possible());
        sep(menu);
        add(menu, 0, concat!("Barograph ", env!("APP_VERSION")), false, false);
        add(menu, CMD_QUIT, tr(t::QUIT), false, true);
    }

    fn command(&mut self, id: isize) {
        let st = &mut self.settings;
        let before = st.metrics;
        // Position of the id in a group of `n`.
        let of = |first: isize, n: usize| usize::try_from(id - first).ok().filter(|i| *i < n);
        if let Some(i) = of(CMD_METRIC, Metric::ALL.len()) {
            st.metrics ^= Metric::ALL[i].bit();
        } else if let Some(i) = of(CMD_NETWORK, network_choices().len()) {
            st.metrics = st.metrics & !network_bits() | network_choices()[i].0;
        } else if let Some(i) = of(CMD_DISPLAY, 4) {
            st.display = Display::from_u32(i as u32);
        } else if let Some(i) = of(CMD_SIZE, 3) {
            st.graph_size = i as u32;
        } else if let Some(i) = of(CMD_INTERVAL, INTERVALS.len()) {
            st.interval_ms = INTERVALS[i];
        } else if let Some(i) = of(CMD_HISTORY, HISTORIES.len()) {
            st.history = HISTORIES[i];
        } else if let Some(i) = of(CMD_STYLE, Kind::ALL.len()) {
            st.style = i as u32;
        } else if let Some(i) = of(CMD_LANGUAGE, lang::LANGS.len() + 1) {
            st.language = if i == 0 { String::new() } else { lang::LANGS[i - 1].code.to_string() };
            lang::set(&st.language);
        } else {
            match id {
                CMD_COLORED => st.colored = !st.colored,
                CMD_BYTES => st.bits = false,
                CMD_BITS => st.bits = true,
                CMD_AUTOSTART => autostart::set(!autostart::enabled()),
                CMD_MONITOR_APP => open_activity_monitor(),
                _ => {}
            }
        }
        if st.enabled().is_empty() {
            st.metrics = before; // the last graph stays
        }
        st.save();
        self.sampler.set(st.interval_ms, st.counters());
        self.widths.clear(); // the language may have changed
        self.restart_layout();
    }
}

fn open_activity_monitor() {
    let url = NSURL::fileURLWithPath(ns_string!("/System/Applications/Utilities/Activity Monitor.app"));
    NSWorkspace::sharedWorkspace().openURL(&url);
}

fn is_light(a: &NSAppearance) -> bool {
    let (light, dark) = unsafe { (NSAppearanceNameAqua, NSAppearanceNameDarkAqua) };
    a.bestMatchFromAppearancesWithNames(&NSArray::from_slice(&[light, dark])).is_none_or(|n| *n == *light)
}

fn image(c: &mut Canvas, dpi: u32) -> Option<Retained<NSImage>> {
    /// kCGImageAlphaPremultipliedFirst and kCGBitmapByteOrder32Little: BGRA in memory.
    const BGRA: u32 = 2 | 2 << 12;
    let rgb = CGColorSpace::new_device_rgb();
    let data = c.px.as_mut_ptr() as *mut c_void;
    let context = unsafe { text::bitmap(data, (c.w, c.h), 8, c.w as usize * 4, rgb.as_deref(), BGRA) }?;
    let picture = CGBitmapContextCreateImage(Some(&context))?;
    let points = |v: i32| v as f64 * 96.0 / dpi as f64;
    Some(NSImage::initWithCGImage_size(NSImage::alloc(), &picture, NSSize::new(points(c.w), points(c.h))))
}

define_class!(
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "BarographDelegate"]
    struct Delegate;

    unsafe impl NSObjectProtocol for Delegate {}

    unsafe impl NSApplicationDelegate for Delegate {
        #[unsafe(method(applicationDidFinishLaunching:))]
        fn did_finish_launching(&self, _: &NSNotification) {
            start(self.mtm(), self);
        }
    }

    unsafe impl NSMenuDelegate for Delegate {
        #[unsafe(method(menuNeedsUpdate:))]
        fn menu_needs_update(&self, menu: &NSMenu) {
            with_app(|a| a.fill_menu(menu));
        }

        #[unsafe(method(menuWillOpen:))]
        fn menu_will_open(&self, _: &NSMenu) {
            with_app(|a| {
                a.menu_open = true;
                a.on_mouse(None);
                a.hide_card();
            });
        }

        #[unsafe(method(menuDidClose:))]
        fn menu_did_close(&self, _: &NSMenu) {
            with_app(|a| a.menu_open = false);
        }
    }

    impl Delegate {
        #[unsafe(method(command:))]
        fn command(&self, item: &NSMenuItem) {
            if item.tag() == CMD_QUIT {
                NSApplication::sharedApplication(self.mtm()).terminate(None);
            } else {
                with_app(|a| a.command(item.tag()));
            }
        }

        #[unsafe(method(mouseEntered:))]
        fn mouse_entered(&self, e: &NSEvent) {
            with_app(|a| a.on_mouse(Some(e.locationInWindow())));
        }

        #[unsafe(method(mouseMoved:))]
        fn mouse_moved(&self, e: &NSEvent) {
            with_app(|a| a.on_mouse(Some(e.locationInWindow())));
        }

        #[unsafe(method(mouseExited:))]
        fn mouse_exited(&self, _: &NSEvent) {
            with_app(|a| a.on_mouse(None));
        }

        #[unsafe(method(showCard:))]
        fn show_card(&self, _: &NSTimer) {
            with_app(|a| {
                a.card_timer = None;
                a.paint_card();
            });
        }
    }
);

fn start(mtm: MainThreadMarker, delegate: &Delegate) {
    let settings = Settings::load();
    lang::set(&settings.language);
    autostart::repair();

    let item = NSStatusBar::systemStatusBar().statusItemWithLength(NSVariableStatusItemLength);
    let menu = NSMenu::new(mtm);
    menu.setDelegate(Some(ProtocolObject::from_ref(delegate)));
    item.setMenu(Some(&menu));
    if let Some(button) = item.button(mtm) {
        button.setImagePosition(NSCellImagePosition::ImageOnly);
        let options = NSTrackingAreaOptions::MouseEnteredAndExited
            | NSTrackingAreaOptions::MouseMoved
            | NSTrackingAreaOptions::ActiveAlways
            | NSTrackingAreaOptions::InVisibleRect;
        let owner: &AnyObject = delegate;
        let area = unsafe {
            NSTrackingArea::initWithRect_options_owner_userInfo(NSTrackingArea::alloc(), NSRect::ZERO, options, Some(owner), None)
        };
        button.addTrackingArea(&area);
    }

    let card = NSPanel::initWithContentRect_styleMask_backing_defer(
        NSPanel::alloc(mtm),
        NSRect::ZERO,
        NSWindowStyleMask::Borderless | NSWindowStyleMask::NonactivatingPanel,
        NSBackingStoreType::Buffered,
        false,
    );
    card.setOpaque(false);
    card.setBackgroundColor(Some(&NSColor::clearColor()));
    card.setHasShadow(true);
    card.setIgnoresMouseEvents(true);
    card.setHidesOnDeactivate(false);
    card.setLevel(NSPopUpMenuWindowLevel);
    card.setCollectionBehavior(NSWindowCollectionBehavior::CanJoinAllSpaces | NSWindowCollectionBehavior::FullScreenAuxiliary);
    let card_image = NSImageView::new(mtm);
    let blur = if available!(macos = 26.0) {
        let glass = NSGlassEffectView::new(mtm);
        glass.setCornerRadius(CARD_CORNER as f64);
        glass.setContentView(Some(&card_image));
        card.setContentView(Some(&glass));
        None
    } else {
        let blur = NSVisualEffectView::new(mtm);
        blur.setMaterial(NSVisualEffectMaterial::Popover);
        blur.setBlendingMode(NSVisualEffectBlendingMode::BehindWindow);
        blur.setState(NSVisualEffectState::Active);
        card_image.setAutoresizingMask(NSAutoresizingMaskOptions::ViewWidthSizable | NSAutoresizingMaskOptions::ViewHeightSizable);
        blur.addSubview(&card_image);
        card.setContentView(Some(&blur));
        Some(blur)
    };

    // Drawing goes on in the main thread; a sample that finds it busy is drawn with the next.
    let notify = || DispatchQueue::main().exec_async(|| { with_app(App::on_sample); });
    let sampler = Sampler::start(notify, settings.interval_ms, settings.counters());
    // Otherwise macOS slows down the timing of an app without windows.
    let awake = NSProcessInfo::processInfo()
        .beginActivityWithOptions_reason(NSActivityOptions::UserInitiatedAllowingIdleSystemSleep, ns_string!("Graphs in the menu bar"));

    let app = App {
        mtm,
        delegate: delegate.retain(),
        item,
        card,
        card_image,
        blur,
        settings,
        sampler,
        text: Text::new(),
        widths: Widths::default(),
        tiles: Vec::new(),
        dpi: 96,
        size: (0, 0),
        level: 0,
        searching: Instant::now(),
        unseen: 0,
        hover: None,
        card_timer: None,
        menu_open: false,
        shown: Vec::new(),
        _awake: awake,
    };
    APP.with(|a| *a.borrow_mut() = Some(app));
    with_app(App::restart_layout);
}

pub fn run() {
    let mtm = MainThreadMarker::new().expect("the main thread");
    // One copy only, for example when it also starts at login.
    if let Some(id) = NSBundle::mainBundle().bundleIdentifier()
        && NSRunningApplication::runningApplicationsWithBundleIdentifier(&id).len() > 1
    {
        return;
    }
    let app = NSApplication::sharedApplication(mtm);
    app.setActivationPolicy(NSApplicationActivationPolicy::Accessory);
    let delegate: Retained<Delegate> = unsafe { msg_send![Delegate::alloc(mtm), init] };
    app.setDelegate(Some(ProtocolObject::from_ref(&*delegate)));
    app.run();
}
