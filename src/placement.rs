//! Where the strip goes along the taskbar. Pure logic, no Win32.
//!
//! The strip sits close to the tray, or close to the nearest widget of another app
//! when that one is in the way. Dragging picks which widgets it stands behind.

use std::time::{Duration, Instant};

/// (start, end) along the bar.
pub type Span = (i32, i32);

/// Free place for the strip.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Slot {
    pub end: i32,
    /// Widgets between this place and the tray.
    pub behind: usize,
}

/// Every place where a strip of length `along` fits, from the tray outwards.
/// `edge` is where a strip right next to the tray would end.
pub fn slots(edge: i32, along: i32, gap: i32, widgets: &[Span]) -> Vec<Slot> {
    let mut spans: Vec<Span> = widgets.iter().copied().filter(|s| s.0 < edge).collect();
    spans.sort_by_key(|s| std::cmp::Reverse(s.1));
    let mut out = Vec::new();
    let mut end = edge;
    for (behind, s) in spans.iter().enumerate() {
        if s.1 + gap + along <= end {
            out.push(Slot { end, behind });
        }
        end = end.min(s.0 - gap);
    }
    out.push(Slot { end, behind: spans.len() });
    out
}

/// The place for a strip the user put behind `order` widgets. With fewer widgets
/// there now, it closes up towards the tray.
pub fn choose(slots: &[Slot], order: usize) -> i32 {
    slots.iter().find(|s| s.behind >= order).or(slots.last()).map_or(0, |s| s.end)
}

/// The place closest to where a dragged strip was let go.
pub fn nearest(slots: &[Slot], end: i32) -> Option<Slot> {
    slots.iter().copied().min_by_key(|s| (s.end - end).abs())
}

/// Something is in the way: a widget caught mid-move gets this long to finish.
const BLOCKED_AFTER: Duration = Duration::from_secs(2);
/// Room was freed: long enough for an app that restarts to come back.
const FREED_AFTER: Duration = Duration::from_secs(5);

/// Moves the strip to a new place only once that place has held for a moment.
/// Works with the distance from the tray, so the strip follows the tray at once.
#[derive(Default)]
pub struct Settle {
    distance: Option<i32>,
    pending: Option<(i32, Instant)>,
}

impl Settle {
    /// Returns the distance from the tray to use now.
    pub fn update(&mut self, target: i32, now: Instant) -> i32 {
        let Some(current) = self.distance else {
            self.distance = Some(target);
            return target;
        };
        if target == current {
            self.pending = None;
            return current;
        }
        let since = match self.pending {
            Some((t, since)) if t == target => since,
            _ => now,
        };
        let wait = if target < current { FREED_AFTER } else { BLOCKED_AFTER };
        if now.duration_since(since) >= wait {
            self.distance = Some(target);
            self.pending = None;
            return target;
        }
        self.pending = Some((target, since));
        current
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
        settle: Settle,
        order: usize,
        mine: Option<Span>,
        /// Steps past anything touching the tray, like many widgets do.
        polite: Option<(i32, Span)>,
        fixed: Option<Span>,
        moves: u32,
    }

    impl Sim {
        fn new() -> Sim {
            Sim { tray: 3188, now: Instant::now(), settle: Settle::default(), order: 0, mine: None, polite: None, fixed: None, moves: 0 }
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

        fn widgets(&self) -> Vec<Span> {
            self.polite.map(|p| p.1).into_iter().chain(self.fixed).collect()
        }

        fn run(&mut self, seconds: u32) {
            for _ in 0..seconds * 2 {
                let edge = self.tray - 2;
                let target = edge - choose(&slots(edge, WIDTH, 2, &self.widgets()), self.order);
                let end = edge - self.settle.update(target, self.now);
                let mine = Some((end - WIDTH, end));
                if self.mine.is_some() && self.mine != mine {
                    self.moves += 1;
                }
                self.mine = mine;
                self.step_polite();
                self.now += Duration::from_millis(500);
            }
        }

        fn drop_at(&mut self, end: i32) {
            let edge = self.tray - 2;
            self.order = nearest(&slots(edge, WIDTH, 2, &self.widgets()), end).unwrap().behind;
            self.settle = Settle::default();
        }

        fn end(&self) -> i32 {
            self.mine.unwrap().1
        }
    }

    #[test]
    fn alone_sits_at_the_tray() {
        let mut s = Sim::new();
        s.run(120);
        assert_eq!((s.end(), s.moves), (3186, 0));
    }

    #[test]
    fn widget_already_there() {
        let mut s = Sim::new();
        s.polite(100);
        s.run(100);
        assert_eq!((s.end(), s.moves), (3084, 0));
    }

    #[test]
    fn widget_started_later_goes_behind() {
        let mut s = Sim::new();
        s.run(10);
        s.polite(100);
        s.run(100);
        assert_eq!(s.polite.unwrap().1, (2757, 2857));
        assert_eq!((s.end(), s.moves), (3186, 0));
    }

    #[test]
    fn widget_closed_frees_the_room() {
        let mut s = Sim::new();
        s.polite(100);
        s.run(60);
        s.polite = None;
        s.run(3);
        assert_eq!(s.moves, 0);
        s.run(10);
        assert_eq!((s.end(), s.moves), (3186, 1));
    }

    #[test]
    fn quick_restart_moves_nothing() {
        let mut s = Sim::new();
        s.polite(100);
        s.run(60);
        s.polite = None;
        s.run(3);
        s.polite(100);
        s.run(100);
        assert_eq!((s.end(), s.moves), (3084, 0));
    }

    #[test]
    fn widget_width_changes() {
        let mut s = Sim::new();
        s.polite(100);
        s.run(10);
        s.polite(160);
        s.run(1);
        assert_eq!(s.moves, 0);
        s.run(5);
        assert_eq!((s.end(), s.moves), (3024, 1));
        s.polite(100);
        s.run(10);
        assert_eq!((s.end(), s.moves), (3084, 2));
    }

    #[test]
    fn widget_that_does_not_move() {
        // In the way: step past it.
        let mut s = Sim::new();
        s.run(5);
        s.fixed = Some((3000, 3100));
        s.run(100);
        assert_eq!((s.end(), s.moves), (2998, 1));
        // Not in the way: ignored.
        let mut s = Sim::new();
        s.run(5);
        s.fixed = Some((2500, 2600));
        s.run(100);
        assert_eq!((s.end(), s.moves), (3186, 0));
    }

    #[test]
    fn gap_between_widgets_is_used_when_it_fits() {
        let mut s = Sim::new();
        s.fixed = Some((2600, 2700));
        s.polite(100);
        s.run(10);
        assert_eq!(s.end(), 3084);
        s.fixed = Some((2700, 2800));
        s.run(10);
        assert_eq!(s.end(), 2698);
    }

    #[test]
    fn dragged_behind_a_widget() {
        let mut s = Sim::new();
        s.fixed = Some((2500, 2600));
        s.run(5);
        s.drop_at(2300);
        s.run(5);
        assert_eq!(s.end(), 2498);
        // Gone: closes up to the tray. Back: behind it again.
        s.fixed = None;
        s.run(10);
        assert_eq!(s.end(), 3186);
        s.fixed = Some((2500, 2600));
        s.run(10);
        assert_eq!(s.end(), 2498);
        // Dragged back to the tray.
        s.drop_at(3100);
        s.run(5);
        assert_eq!(s.end(), 3186);
    }

    #[test]
    fn follows_the_tray() {
        let mut s = Sim::new();
        s.polite(100);
        s.run(10);
        let moves = s.moves;
        for tray in [3150, 3000, 3260, 3188] {
            s.tray = tray;
            s.run(1);
            assert_eq!(s.polite.unwrap().1, (tray - 102, tray - 2));
            assert_eq!(s.end(), tray - 104);
        }
        assert_eq!(s.moves, moves + 4);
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
