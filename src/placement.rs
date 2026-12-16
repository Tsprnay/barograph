//! Where the strip goes along the taskbar. Pure logic, no Win32.
//!
//! Other apps' taskbar widgets often step past whatever touches the notification
//! area. If we did the same, whoever came back first after a restart or a hide would
//! take the spot and the two would swap sides. So the strip never competes for it: it
//! keeps room ("reserve") for the widgets it finds there.
//!
//! The reserve follows the widgets by itself. It grows soon after a widget needs
//! room, and shrinks only once the widget has been away for a while, so a restart
//! does not move anything.

use std::time::{Duration, Instant};

/// (start, end) along the bar.
pub type Span = (i32, i32);

#[derive(Clone, Copy, Debug)]
pub struct Widget {
    /// Window handle, only compared.
    pub id: isize,
    pub span: Span,
}

/// A new need must hold this long, so a widget caught mid-move does not push us.
const GROW_AFTER: Duration = Duration::from_secs(3);
/// A widget we left room for is gone: long enough for an app to restart or update.
const GONE_AFTER: Duration = Duration::from_secs(60);
/// Still there, only narrower (a hidden icon, fewer digits): not worth moving for soon.
const NARROWER_AFTER: Duration = Duration::from_secs(600);
/// Time a widget gets to move to the tray side once we made room for it.
const SWAP_TIME: Duration = Duration::from_secs(5);

pub struct Geometry {
    /// Where a strip right next to the tray would end.
    pub edge: i32,
    /// Length of our strip.
    pub along: i32,
    /// Our current span, None before the first placement.
    pub mine: Option<Span>,
    /// Distance from `edge` the user dragged the strip to.
    pub offset: i32,
    /// How far apart two widgets may be and still count as side by side.
    pub tolerance: i32,
    pub gap: i32,
}

struct Need {
    room: i32,
    /// How many widgets that room is for.
    count: usize,
    /// Widgets on our far side that were only pushed there because we sat at the tray.
    behind: Vec<isize>,
}

fn need(g: &Geometry, widgets: &[Widget], fixed: &[isize]) -> Need {
    let mut left = widgets.to_vec();
    let mut behind = Vec::new();
    let mut cursor = g.edge;
    let mut room = 0;
    let mut count = 0;
    let mut past_us = false;
    loop {
        let touches = |s: Span| s.1 >= cursor - g.tolerance && s.0 < cursor;
        if let Some(i) = left.iter().position(|w| touches(w.span) && !(past_us && fixed.contains(&w.id))) {
            let w = left.swap_remove(i);
            room += w.span.1 - w.span.0 + g.gap;
            cursor = w.span.0;
            count += 1;
            if past_us {
                behind.push(w.id);
            }
        } else if room == 0 && !past_us && g.mine.is_some_and(touches) {
            past_us = true;
            cursor = g.mine.unwrap().0;
        } else {
            break;
        }
    }
    // With less than this between us and the tray, polite widgets would still take us
    // for a neighbour of the tray and jump over us.
    if room > 0 {
        room = room.max(g.tolerance);
    }
    // The rest are elsewhere on the bar; they only matter if we would cover them.
    let from = g.offset.max(room);
    let mut end = g.edge - from;
    while let Some(a) = left.iter().map(|w| w.span).filter(|s| s.0 < end && s.1 > end - g.along).map(|s| s.0).min() {
        end = a - g.gap;
        count += 1;
    }
    let cleared = g.edge - end;
    Need { room: if cleared > from { cleared } else { room }, count, behind }
}

/// Room kept free between the tray and one strip.
#[derive(Default)]
pub struct Reserve {
    pub room: i32,
    count: usize,
    grow: Option<(i32, Instant)>,
    /// Largest need seen since it dropped below `room`, the widget count, since when.
    shrink: Option<(i32, usize, Instant)>,
    /// Widgets we just made room for, and since when.
    yielded: Option<(Vec<isize>, Instant)>,
    /// Widgets that did not take the room: they stay where they are.
    fixed: Vec<isize>,
}

impl Reserve {
    pub fn new(room: i32) -> Reserve {
        Reserve { room, ..Default::default() }
    }

    /// Looks at the widgets again; returns true if `room` changed.
    pub fn update(&mut self, g: &Geometry, widgets: &[Widget], now: Instant) -> bool {
        self.fixed.retain(|id| widgets.iter().any(|w| w.id == *id));
        let mut settle_now = g.mine.is_none();

        if let Some((ids, since)) = self.yielded.take() {
            if now.duration_since(since) < SWAP_TIME {
                self.yielded = Some((ids, since));
                return false;
            }
            let our_end = g.edge - g.offset.max(self.room);
            for w in widgets.iter().filter(|w| ids.contains(&w.id) && w.span.0 < our_end) {
                self.fixed.push(w.id);
                settle_now = true; // take the room back
            }
        }

        let n = need(g, widgets, &self.fixed);
        if n.room > self.room {
            self.shrink = None;
            let since = match self.grow {
                Some((room, t)) if room == n.room => t,
                _ => now,
            };
            self.grow = Some((n.room, since));
            if !settle_now && now.duration_since(since) < GROW_AFTER {
                return false;
            }
            self.grow = None;
            self.room = n.room;
            self.count = n.count;
            if !n.behind.is_empty() {
                self.yielded = Some((n.behind, now));
            }
            return true;
        }
        self.grow = None;
        if n.room == self.room {
            self.count = n.count;
            self.shrink = None;
            return false;
        }
        // At the first placement a smaller need may just mean the others have not
        // started yet, so only a widget that refused the room shrinks it at once.
        if settle_now && g.mine.is_some() {
            self.shrink = None;
            self.room = n.room;
            self.count = n.count;
            return true;
        }
        let (most, since) = match self.shrink {
            Some((most, count, t)) if count == n.count => (most.max(n.room), t),
            _ => (n.room, now),
        };
        self.shrink = Some((most, n.count, since));
        let gone = n.count < self.count || n.room == 0;
        if now.duration_since(since) < if gone { GONE_AFTER } else { NARROWER_AFTER } {
            return false;
        }
        self.shrink = None;
        self.room = most;
        self.count = n.count;
        true
    }
}

/// Space left over before a narrowed strip widens again, and for how long: app
/// buttons come and go all the time.
const ROOMY_FOR: Duration = Duration::from_secs(10);

/// Picks how compact the strip must be not to reach over the app buttons.
#[derive(Default)]
pub struct Fit {
    /// Index into the widths: 0 is the look the user chose.
    pub level: usize,
    roomy: Option<Instant>,
}

impl Fit {
    /// `widths` go from the chosen look to the most compact one; `space` is None when
    /// nothing limits the strip. Returns true if `level` changed.
    pub fn update(&mut self, widths: &[i32], space: Option<i32>, slack: i32, now: Instant) -> bool {
        let last = widths.len().saturating_sub(1);
        let before = self.level;
        self.level = self.level.min(last);
        let fitting = |extra: i32| match space {
            Some(s) => widths.iter().position(|w| w + extra <= s).unwrap_or(last),
            None => 0,
        };
        let tight = fitting(0);
        let comfortable = fitting(slack);
        if tight > self.level {
            self.level = tight;
            self.roomy = None;
        } else if comfortable < self.level {
            let since = *self.roomy.get_or_insert(now);
            if now.duration_since(since) >= ROOMY_FOR {
                self.level = comfortable;
                self.roomy = None;
            }
        } else {
            self.roomy = None;
        }
        self.level != before
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const WIDTH: i32 = 327;

    /// A taskbar with our strip and neighbours, stepped twice a second.
    struct Sim {
        tray: i32,
        now: Instant,
        reserve: Reserve,
        mine: Option<Span>,
        offset: i32,
        /// Steps past anything touching the tray, like many widgets do.
        polite: Option<(i32, Span)>,
        fixed: Option<Span>,
        moves: u32,
    }

    impl Sim {
        fn new(room: i32) -> Sim {
            Sim { tray: 3188, now: Instant::now(), reserve: Reserve::new(room), mine: None, offset: 0, polite: None, fixed: None, moves: 0 }
        }

        fn polite(&mut self, width: i32) {
            self.polite = Some((width, (0, 0)));
            self.step_polite();
        }

        fn step_polite(&mut self) {
            if let Some((w, span)) = &mut self.polite {
                let mut edge = self.tray;
                if let Some(m) = self.mine {
                    if m.1 >= edge - 16 && m.1 <= edge + 4 {
                        edge = m.0;
                    }
                }
                *span = (edge - 2 - *w, edge - 2);
            }
        }

        fn run(&mut self, seconds: u32) {
            for _ in 0..seconds * 2 {
                let mut widgets = Vec::new();
                widgets.extend(self.polite.map(|(_, span)| Widget { id: 1, span }));
                widgets.extend(self.fixed.map(|span| Widget { id: 2, span }));
                let edge = self.tray - 2;
                let g = Geometry { edge, along: WIDTH, mine: self.mine, offset: self.offset, tolerance: 24, gap: 2 };
                self.reserve.update(&g, &widgets, self.now);
                let end = edge - self.offset.max(self.reserve.room);
                let mine = Some((end - WIDTH, end));
                if self.mine.is_some() && self.mine != mine {
                    self.moves += 1;
                }
                self.mine = mine;
                self.step_polite();
                self.now += Duration::from_millis(500);
            }
        }

        fn end(&self) -> i32 {
            self.mine.unwrap().1
        }
    }

    #[test]
    fn alone_sits_at_the_tray() {
        let mut s = Sim::new(0);
        s.run(120);
        assert_eq!((s.end(), s.moves), (3186, 0));
    }

    #[test]
    fn widget_already_there() {
        let mut s = Sim::new(0);
        s.polite(100);
        s.run(1000);
        assert_eq!((s.end(), s.moves), (3084, 0));
    }

    #[test]
    fn widget_started_later_gets_the_tray_side() {
        let mut s = Sim::new(0);
        s.run(10);
        s.polite(100);
        assert_eq!(s.polite.unwrap().1, (2757, 2857)); // pushed behind us
        s.run(1000);
        assert_eq!(s.polite.unwrap().1, (3086, 3186));
        assert_eq!((s.end(), s.moves), (3084, 1));
    }

    #[test]
    fn widget_restart_moves_nothing() {
        let mut s = Sim::new(102);
        s.polite(100);
        s.run(60);
        s.polite = None;
        s.run(40);
        s.polite(100);
        s.run(1000);
        assert_eq!(s.polite.unwrap().1, (3086, 3186));
        assert_eq!((s.end(), s.moves), (3084, 0));
    }

    #[test]
    fn widget_removed_frees_the_room() {
        let mut s = Sim::new(0);
        s.polite(100);
        s.run(60);
        s.polite = None;
        s.run(70);
        assert_eq!((s.end(), s.moves), (3186, 1));
    }

    #[test]
    fn widget_width_changes() {
        let mut s = Sim::new(0);
        s.polite(100);
        s.run(10);
        s.polite(160);
        s.run(10);
        assert_eq!((s.end(), s.moves), (3024, 1));
        // Briefly narrower: stay. For good: follow.
        s.polite(100);
        s.run(120);
        assert_eq!(s.moves, 1);
        s.run(600);
        assert_eq!((s.end(), s.moves), (3084, 2));
    }

    #[test]
    fn widget_that_does_not_move() {
        // Where we would go: step past it, once.
        let mut s = Sim::new(0);
        s.run(5);
        s.fixed = Some((3000, 3100));
        s.run(2000);
        assert_eq!((s.end(), s.moves), (2998, 1));
        // Right behind us: we offer the tray side, it stays, we return for good.
        let mut s = Sim::new(0);
        s.run(5);
        s.fixed = Some((2757, 2857));
        s.run(2000);
        assert_eq!((s.end(), s.moves), (3186, 2));
        // Far away: ignored.
        let mut s = Sim::new(0);
        s.run(5);
        s.fixed = Some((100, 200));
        s.run(2000);
        assert_eq!((s.end(), s.moves), (3186, 0));
    }

    #[test]
    fn one_of_two_widgets_removed() {
        let mut s = Sim::new(0);
        s.polite(100);
        s.run(5);
        s.fixed = Some((2900, 2960));
        s.run(10);
        assert_eq!((s.end(), s.moves), (2898, 1));
        s.fixed = None;
        s.run(50);
        assert_eq!(s.moves, 1);
        s.run(20);
        assert_eq!((s.end(), s.moves), (3084, 2));
    }

    #[test]
    fn dragged_strip_stays_where_the_user_put_it() {
        let mut s = Sim::new(0);
        s.offset = 400;
        s.polite(100);
        s.run(60);
        s.polite = None;
        s.run(2000);
        assert_eq!((s.end(), s.moves), (2786, 0));
    }

    #[test]
    fn tray_resize_keeps_the_order() {
        let mut s = Sim::new(0);
        s.polite(100);
        s.run(10);
        for tray in [3150, 3000, 3260, 3188] {
            s.tray = tray;
            s.run(30);
            assert_eq!(s.polite.unwrap().1, (tray - 102, tray - 2));
            assert_eq!(s.end(), tray - 104);
        }
    }

    #[test]
    fn narrows_at_once_and_widens_later() {
        let widths = [320, 280, 200, 140];
        let t = Instant::now();
        let at = |s| t + Duration::from_secs(s);
        let mut f = Fit::default();
        assert!(!f.update(&widths, Some(600), 24, at(0)));
        assert!(f.update(&widths, Some(210), 24, at(1)));
        assert_eq!(f.level, 2);
        // Not quite enough slack: no flipping back and forth.
        f.update(&widths, Some(290), 24, at(2));
        f.update(&widths, Some(290), 24, at(60));
        assert_eq!(f.level, 2);
        // Room for a moment, then for good.
        f.update(&widths, Some(600), 24, at(61));
        f.update(&widths, Some(210), 24, at(65));
        f.update(&widths, Some(600), 24, at(66));
        f.update(&widths, Some(600), 24, at(75));
        assert_eq!(f.level, 2);
        assert!(f.update(&widths, Some(600), 24, at(76)));
        assert_eq!(f.level, 0);
        // Nothing fits: the most compact look.
        f.update(&widths, Some(-50), 24, at(80));
        assert_eq!(f.level, 3);
        // Other settings, fewer looks.
        f.update(&[100], Some(50), 24, at(81));
        assert_eq!(f.level, 0);
    }
}
