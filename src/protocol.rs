//! The Taskbar Widgets protocol (https://github.com/Tsprnay/taskbar-widgets-protocol):
//! widgets that support it stand side by side in the order the user set, each in the
//! room the shared layout gives it, instead of stepping around each other.
//!
//! The registry is watched, and the leader measures the taskbar, on a thread of its own:
//! measuring waits for Explorer, and Explorer can wait for our strip.

use std::collections::HashMap;
use std::sync::mpsc::{Receiver, SyncSender, sync_channel};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use taskbar_widgets::{Measure, Place, Taskbar, Widget};
use windows_sys::Win32::Foundation::HWND;
use windows_sys::Win32::UI::WindowsAndMessaging::PostMessageW;

const ID: &str = "tsprnay.barograph";

/// Longest wait without a change: the tray moves without telling anyone (SPEC.md section 5).
const TICK: Duration = Duration::from_secs(1);
/// How often the leader measures the free space, and how often the tray is looked for
/// where only a measure finds it (SPEC.md sections 5 and 7).
const MEASURE: Duration = Duration::from_secs(5);

/// Where the protocol puts the strip on one taskbar.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum Spot {
    /// No place from the protocol (yet): the strip finds one by itself.
    #[default]
    Unknown,
    /// Hidden by the user or squeezed out by the other widgets.
    Hidden,
    /// Left and right edge, screen coordinates.
    At(i32, i32),
}

#[derive(Default)]
struct State {
    /// Width wanted and least width, logical pixels, by monitor name.
    wants: HashMap<String, (u32, u32)>,
    /// By taskbar window.
    spots: HashMap<isize, Spot>,
    poked: bool,
    stop: bool,
}

fn lock(state: &Mutex<State>) -> MutexGuard<'_, State> {
    state.lock().unwrap_or_else(|e| e.into_inner())
}

pub struct Protocol {
    state: Arc<Mutex<State>>,
    done: Option<Receiver<()>>,
}

impl Protocol {
    /// Starts the thread. It posts `msg` to `host` whenever a spot changes.
    pub fn start(host: isize, msg: u32) -> Protocol {
        let state = Arc::new(Mutex::new(State::default()));
        let (tx, rx) = sync_channel(1);
        let shared = state.clone();
        let thread = std::thread::Builder::new().name("protocol".into()).spawn(move || run(&shared, host, msg, tx));
        Protocol { state, done: thread.is_ok().then_some(rx) }
    }

    /// The widths of all strips by monitor name. The strip leaves monitors not listed.
    pub fn want(&self, wants: HashMap<String, (u32, u32)>) {
        lock(&self.state).wants = wants;
    }

    /// App windows came or went: the leader measures again.
    pub fn poke(&self) {
        lock(&self.state).poked = true;
    }

    pub fn spot(&self, bar: isize) -> Spot {
        lock(&self.state).spots.get(&bar).copied().unwrap_or_default()
    }
}

impl Drop for Protocol {
    fn drop(&mut self) {
        lock(&self.state).stop = true;
        // The thread may be waiting for Explorer. If it does not finish in time, the other
        // widgets find out by themselves that this process is gone.
        if let Some(done) = &self.done {
            let _ = done.recv_timeout(Duration::from_secs(2));
        }
    }
}

fn run(state: &Mutex<State>, host: isize, msg: u32, done: SyncSender<()>) {
    // Unregistered, the strip keeps placing itself as it did before the protocol.
    let Ok(widget) = Widget::register(ID) else { return };
    let mut given: HashMap<String, (u32, u32)> = HashMap::new();
    let mut measured: HashMap<isize, (Instant, Measure)> = HashMap::new();
    loop {
        let (wants, poked) = {
            let mut s = lock(state);
            if s.stop {
                break;
            }
            (s.wants.clone(), std::mem::take(&mut s.poked))
        };
        // Both write only what changed, so other widgets are not woken for nothing.
        for (monitor, (want, min)) in &wants {
            let _ = widget.set_width(monitor, *want, *min);
        }
        for monitor in given.keys().filter(|m| !wants.contains_key(*m)) {
            let _ = widget.remove_monitor(monitor);
        }
        given = wants;

        let snapshot = widget.snapshot();
        let bars = Taskbar::all();
        measured.retain(|b, _| bars.iter().any(|t| t.hwnd() as isize == *b));
        let mut spots = HashMap::new();
        for bar in bars.iter().filter(|b| given.contains_key(b.monitor())) {
            let key = bar.hwnd() as isize;
            let layout = snapshot.layout(bar.monitor());
            let leader = layout.is_leader(ID);
            let place = layout.place(ID);
            let mut tray = bar.tray_left();
            if leader || (tray.is_none() && matches!(place, Place::At(_))) {
                let due = poked || measured.get(&key).is_none_or(|(at, _)| at.elapsed() >= MEASURE);
                if due && let Some(m) = bar.measure(&snapshot) {
                    measured.insert(key, (Instant::now(), m));
                }
                if let Some((_, m)) = measured.get(&key) {
                    if leader {
                        let _ = widget.set_space(bar.monitor(), m.space, m.reserved);
                    }
                    tray = tray.or(Some(m.tray_left));
                }
            }
            let spot = match (place, tray) {
                (Place::Hidden, _) => Spot::Hidden,
                (Place::At(slot), Some(tray)) => {
                    let r = bar.rect(tray, &slot);
                    Spot::At(r.left, r.right)
                }
                _ => Spot::Unknown,
            };
            spots.insert(key, spot);
        }
        let changed = {
            let mut s = lock(state);
            let changed = s.spots != spots;
            s.spots = spots;
            changed
        };
        if changed {
            unsafe { PostMessageW(host as HWND, msg, 0, 0) };
        }
        widget.wait(&snapshot, TICK);
    }
    drop(widget);
    let _ = done.send(());
}
