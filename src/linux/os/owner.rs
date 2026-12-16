//! The library thread and the X event reader.
//!
//! The reader thread blocks in `wait_for_event` and forwards every event into
//! a channel. It never takes the attach lock, so it keeps reading while the
//! library thread runs a repair; on the way it stamps raw input with its time
//! and the pointer or modifiers at that moment (`input.rs`), and clears a
//! pending map on the window's `MapNotify` (`attach.rs`,
//! [`registry::map_seen`]). The library thread waits on that channel with
//! `recv_timeout`, so it also runs the 8 ms move flush of mirrored input, the
//! 500 ms visibility tick and the debounced work: the guard of attached
//! windows, the stacking check, the re-plan after a desktop manager or window
//! manager change, the re-fit after a monitor change, and the settle of a
//! window `detach` restored late. That settle waits for the window manager to
//! show the window (its `MapNotify`, or a change of its `WM_STATE` or
//! `_NET_WM_STATE`) or for its deadline: the window manager puts its own
//! maximise in place before the window's `MapNotify` (xfwm4), and anything the
//! host asks for after that reaches the window manager after the settle's
//! requests.
//!
//! While the library thread runs a repair, or waits its turn behind host
//! calls, it handles nothing else: a destroyed window's `Detached`, the
//! visibility tick and mirrored input go out after it, up to about 1 s of the
//! repair's waits plus round trips late (plus the host calls it waited
//! behind); mirrored input keeps the time and place it was stamped with. A
//! guard whose fixes ran out looks again when its budget window ends; a
//! restack the waits cut short is checked again 50 ms later, within its
//! budget.
//!
//! A panic in the loop stops the thread cleanly: [`running`] turns false and
//! the connection is dropped. The registry stays, so an attached window stays
//! attached: the next `init` starts the threads again on a new connection,
//! selects the guard's events on every managed window there (selections die
//! with the connection that made them) and checks every attached window at
//! once. Clearing the registry instead would leave those windows looking
//! attached on screen with nothing tracking them, and a later `detach` would
//! refuse them.

use std::collections::HashMap;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use x11rb::connection::Connection;
use x11rb::protocol::randr::{self, ConnectionExt as _};
use x11rb::protocol::xfixes::{self, ConnectionExt as _};
use x11rb::protocol::xproto::{AtomEnum, ChangeWindowAttributesAux, ConnectionExt as _, EventMask};
use x11rb::protocol::Event as XEvent;

use super::attach;
use super::conn::{self, Xc};
use super::input::{Mirror, Stamp, Stamper};
use super::{desk, registry, scan};
use crate::linux::plan::{Desk, SettleTimers};
use crate::{Error, Result};

pub(crate) enum Msg {
    X(XEvent, Option<Stamp>),
    Closed,
    Refresh,
    Guard(isize),
    Settling(isize),
}

const TICK: Duration = Duration::from_millis(500);
const GUARD_DELAY: Duration = Duration::from_millis(20);
const STACK_DELAY: Duration = Duration::from_millis(30);
const CHANGE_DELAY: Duration = Duration::from_millis(300);
const RETRY: Duration = Duration::from_millis(50);

static SENDER: Mutex<Option<Sender<Msg>>> = Mutex::new(None);
static START: OnceLock<Instant> = OnceLock::new();

pub(crate) fn now_ms() -> u32 {
    START.get_or_init(Instant::now).elapsed().as_millis() as u32
}

pub(crate) fn running() -> bool {
    SENDER.lock().unwrap_or_else(|e| e.into_inner()).is_some()
}

pub(crate) fn send(msg: Msg) {
    if let Some(sender) = SENDER.lock().unwrap_or_else(|e| e.into_inner()).as_ref() {
        let _ = sender.send(msg);
    }
}

fn spawn_error(e: std::io::Error) -> Error {
    Error::Os {
        call: "spawn",
        code: e.raw_os_error().unwrap_or(-1),
    }
}

pub(crate) fn start(x: Arc<Xc>) -> Result<()> {
    let mut slot = SENDER.lock().unwrap_or_else(|e| e.into_inner());
    if slot.is_some() {
        return Ok(());
    }
    now_ms();
    x.conn
        .change_window_attributes(
            x.root,
            &ChangeWindowAttributesAux::new().event_mask(EventMask::PROPERTY_CHANGE),
        )
        .map_err(conn::send_error("ChangeWindowAttributes"))?;
    if x.ext.randr {
        let _ = x.conn.randr_select_input(
            x.root,
            randr::NotifyMask::SCREEN_CHANGE
                | randr::NotifyMask::CRTC_CHANGE
                | randr::NotifyMask::OUTPUT_CHANGE,
        );
    }
    if x.ext.xfixes {
        for selection in [x.desk_selection, x.wm_selection] {
            let _ = x.conn.xfixes_select_selection_input(
                x.root,
                selection,
                xfixes::SelectionEventMask::SET_SELECTION_OWNER
                    | xfixes::SelectionEventMask::SELECTION_WINDOW_DESTROY
                    | xfixes::SelectionEventMask::SELECTION_CLIENT_CLOSE,
            );
        }
    }
    scan::watch(&x);
    // Windows managed before a restart (after a panic) are watched again;
    // those destroyed meanwhile are forgotten, their events sent below.
    let gone = attach::watch_managed(&x);
    x.sync();
    // From here on every change of the window manager is seen: a list
    // cached before (`capabilities` before `init`) may be stale.
    x.forget_supported();

    let (sender, receiver) = mpsc::channel();
    let reader_sender = sender.clone();
    let reader_x = x.clone();
    std::thread::Builder::new()
        .name("as-wallpaper-x11".into())
        .spawn(move || {
            let mut stamper = Stamper::default();
            loop {
                match reader_x.conn.wait_for_event() {
                    Ok(event) => {
                        // Here, not on the library thread, which may be busy with a repair: `detach`
                        // reads the flag.
                        if let XEvent::MapNotify(e) = &event {
                            registry::map_seen(e.window as isize, e.sequence);
                        }
                        let stamp = stamper.stamp(&reader_x, &event, now_ms());
                        if reader_sender.send(Msg::X(event, stamp)).is_err() {
                            return;
                        }
                    }
                    Err(_) => {
                        let _ = reader_sender.send(Msg::Closed);
                        return;
                    }
                }
            }
        })
        .map_err(spawn_error)?;
    std::thread::Builder::new()
        .name("as-wallpaper-owner".into())
        .spawn(move || {
            // A panic must not leave a dead thread that still reports
            // running: stop as the loop would.
            if catch_unwind(AssertUnwindSafe(|| Owner::new(x, receiver).run())).is_err() {
                stop();
            }
        })
        .map_err(spawn_error)?;
    *slot = Some(sender);
    drop(slot);
    // With no lock held: the sink may call back into the library.
    registry::emit_all(gone);
    Ok(())
}

struct Owner {
    x: Arc<Xc>,
    receiver: Receiver<Msg>,
    mirror: Mirror,
    tick_at: Instant,
    guards: HashMap<isize, Instant>,
    settles: SettleTimers<Instant>,
    stack_at: Option<Instant>,
    replan_at: Option<Instant>,
    refit_at: Option<Instant>,
    owners_changed: bool,
    wm_changed: bool,
    seen: (Vec<u32>, Desk),
    refresh: bool,
}

fn stop() {
    *SENDER.lock().unwrap_or_else(|e| e.into_inner()) = None;
    conn::forget();
}

fn soonest(at: &mut Option<Instant>, delay: Duration) {
    let due = Instant::now() + delay;
    if at.is_none_or(|current| due < current) {
        *at = Some(due);
    }
}

impl Owner {
    fn new(x: Arc<Xc>, receiver: Receiver<Msg>) -> Self {
        let attached = registry::attached();
        Owner {
            x,
            receiver,
            mirror: Mirror::new(),
            tick_at: Instant::now() + TICK,
            // Empty at the first start; after a restart, every window that
            // stayed attached is checked, and its stacking: their changes
            // went unseen meanwhile.
            guards: attached
                .iter()
                .map(|w| (*w as isize, Instant::now() + GUARD_DELAY))
                .collect(),
            // After a restart, windows restored late are looked at at once:
            // their `MapNotify` may have gone unseen.
            settles: {
                let mut settles = SettleTimers::default();
                for w in registry::settling_ids() {
                    if let Some((generation, _, _)) = registry::settling_state(w as isize) {
                        settles.plan(w as isize, generation, Instant::now());
                    }
                }
                settles
            },
            stack_at: (!attached.is_empty()).then(|| Instant::now() + STACK_DELAY),
            replan_at: None,
            refit_at: None,
            owners_changed: false,
            wm_changed: false,
            seen: (Vec::new(), Desk::None),
            refresh: false,
        }
    }

    fn run(mut self) {
        self.read_desktop();
        let active = self
            .x
            .get_one(self.x.root, self.x.atoms._NET_ACTIVE_WINDOW)
            .unwrap_or(0);
        self.mirror.set_active(active);
        self.mirror.refresh(&self.x);
        loop {
            let timeout = self.deadline().saturating_duration_since(Instant::now());
            match self.receiver.recv_timeout(timeout) {
                Ok(msg) => {
                    if !self.handle(msg) {
                        break;
                    }
                    while let Ok(msg) = self.receiver.try_recv() {
                        if !self.handle(msg) {
                            return stop();
                        }
                    }
                    self.refresh_now();
                    self.mirror.flush_motion(&self.x, now_ms());
                }
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => break,
            }
            self.run_due();
        }
        stop();
    }

    fn deadline(&self) -> Instant {
        let mut deadline = self.tick_at;
        let timers = self
            .guards
            .values()
            .copied()
            .chain(self.settles.next())
            .chain(self.stack_at)
            .chain(self.replan_at)
            .chain(self.refit_at);
        for at in timers {
            deadline = deadline.min(at);
        }
        if let Some(ms) = self.mirror.next_flush(now_ms()) {
            deadline = deadline.min(Instant::now() + Duration::from_millis(u64::from(ms)));
        }
        deadline
    }

    /// A run of `Refresh` messages makes one refresh, before the next X event or
    /// at the end of the batch: a host calling `set_input` in a loop sends
    /// thousands, and one refresh each (a round trip) would leave the library
    /// thread draining them long after the host stopped.
    fn handle(&mut self, msg: Msg) -> bool {
        match msg {
            Msg::Closed => return false,
            Msg::Refresh => self.refresh = true,
            Msg::Guard(hwnd) => self.guard_soon(hwnd as u32),
            Msg::Settling(hwnd) => self.settle_when_shown(hwnd),
            Msg::X(event, stamp) => {
                self.refresh_now();
                self.event(event, stamp);
            }
        }
        true
    }

    fn refresh_now(&mut self) {
        if std::mem::take(&mut self.refresh) {
            self.mirror.refresh(&self.x);
        }
    }

    fn guarded(&self, atom: u32) -> bool {
        let a = &self.x.atoms;
        [
            a._NET_WM_WINDOW_TYPE,
            a._NET_WM_STATE,
            a._NET_WM_DESKTOP,
            a._MOTIF_WM_HINTS,
            a.WM_STATE,
            a.WM_PROTOCOLS,
            u32::from(AtomEnum::WM_HINTS),
        ]
        .contains(&atom)
    }

    fn attached(window: u32) -> bool {
        registry::get(window as isize).is_some_and(|e| e.state.attached)
    }

    fn replan_soon(&mut self) {
        soonest(&mut self.replan_at, CHANGE_DELAY);
    }

    /// Sooner than a check already planned (a guard out of fixes waits until its
    /// budget window ends, but a host call starts it over).
    fn guard_soon(&mut self, window: u32) {
        let due = Instant::now() + GUARD_DELAY;
        let at = self.guards.entry(window as isize).or_insert(due);
        *at = (*at).min(due);
    }

    fn settle_when_shown(&mut self, hwnd: isize) {
        if let Some((generation, shown, deadline)) = registry::settling_state(hwnd) {
            let at = if shown { Instant::now() } else { deadline };
            self.settles.plan(hwnd, generation, at);
        }
    }

    fn event(&mut self, event: XEvent, stamp: Option<Stamp>) {
        if self.mirror.event(&self.x, &event, stamp, now_ms()) {
            return;
        }
        let a = &self.x.atoms;
        match event {
            XEvent::PropertyNotify(e) if e.window == self.x.root => {
                // The client list too: xfwm4 writes no stacking list until
                // the stacking first changes (`desk.rs`).
                if e.atom == a._NET_CLIENT_LIST_STACKING || e.atom == a._NET_CLIENT_LIST {
                    soonest(&mut self.stack_at, STACK_DELAY);
                } else if e.atom == a._NET_ACTIVE_WINDOW {
                    let active = self.x.get_one(self.x.root, e.atom).unwrap_or(0);
                    self.mirror.set_active(active);
                } else if e.atom == a._NET_WORKAREA
                    || e.atom == u32::from(AtomEnum::RESOURCE_MANAGER)
                {
                    soonest(&mut self.refit_at, CHANGE_DELAY);
                } else if e.atom == a._NET_SUPPORTING_WM_CHECK {
                    self.x.forget_supported();
                    self.wm_changed = true;
                    self.replan_soon();
                } else if e.atom == a._NET_SUPPORTED {
                    // The states the guard asks for follow the list.
                    self.x.forget_supported();
                    self.replan_soon();
                }
            }
            XEvent::PropertyNotify(e) if self.guarded(e.atom) && Self::attached(e.window) => {
                self.guard_soon(e.window);
            }
            // A window restored late: the window manager may write its
            // `WM_STATE` after the `MapNotify`.
            XEvent::PropertyNotify(e) if e.atom == a.WM_STATE || e.atom == a._NET_WM_STATE => {
                self.settle_when_shown(e.window as isize);
            }
            XEvent::ConfigureNotify(e) if Self::attached(e.window) => self.guard_soon(e.window),
            XEvent::MapNotify(e) if Self::attached(e.window) => {
                self.guard_soon(e.window);
                soonest(&mut self.stack_at, STACK_DELAY);
            }
            XEvent::MapNotify(e) => self.settle_when_shown(e.window as isize),
            XEvent::DestroyNotify(e) => {
                let hwnd = e.window as isize;
                self.settles.remove(hwnd);
                registry::take_settling(hwnd);
                if registry::get(hwnd).is_some() {
                    self.guards.remove(&hwnd);
                    attach::gone(hwnd);
                    self.mirror.refresh(&self.x);
                }
            }
            XEvent::XfixesSelectionNotify(e) => {
                self.owners_changed = true;
                if e.selection == self.x.wm_selection {
                    self.x.forget_supported();
                    self.wm_changed = true;
                }
                self.replan_soon();
                soonest(&mut self.stack_at, STACK_DELAY);
            }
            XEvent::RandrScreenChangeNotify(_) | XEvent::RandrNotify(_) => {
                soonest(&mut self.refit_at, CHANGE_DELAY);
            }
            XEvent::ScreensaverNotify(_) => self.tick_at = Instant::now(),
            _ => {}
        }
    }

    fn read_desktop(&mut self) -> bool {
        let desktop = desk::read(&self.x, &registry::ids());
        let seen = (desktop.ids(), desktop.kind());
        self.mirror.set_desks(seen.0.clone());
        let changed = seen != self.seen;
        self.seen = seen;
        changed
    }

    fn run_due(&mut self) {
        let now = Instant::now();
        let ms = now_ms();
        self.mirror.flush(ms);
        let due = |at: Option<Instant>| at.is_some_and(|at| at <= now);
        let mut worked = false;
        if due(self.refit_at) {
            worked = true;
            self.refit_at = None;
            attach::refit(&self.x);
        }
        let mut replan = due(self.replan_at);
        let mut restack_later = false;
        if due(self.stack_at) {
            worked = true;
            self.stack_at = None;
            replan |= self.read_desktop();
            if !replan {
                restack_later = attach::check_stacking(&self.x, ms);
            }
        }
        if replan {
            worked = true;
            self.replan_at = None;
            self.read_desktop();
            let owners = std::mem::take(&mut self.owners_changed);
            attach::desks_changed();
            if std::mem::take(&mut self.wm_changed) {
                attach::wm_changed();
                for hwnd in registry::attached() {
                    self.guard_soon(hwnd);
                }
            }
            restack_later |= attach::replan(&self.x, owners, ms);
        }
        if restack_later {
            soonest(&mut self.stack_at, RETRY);
        }
        let ready: Vec<isize> = self
            .guards
            .iter()
            .filter(|(_, at)| **at <= now)
            .map(|(hwnd, _)| *hwnd)
            .collect();
        for hwnd in ready {
            worked = true;
            self.guards.remove(&hwnd);
            if let Some(after) = attach::guard(&self.x, hwnd, ms) {
                // From now: the repair may have taken a while.
                self.guards.insert(hwnd, Instant::now() + after);
            }
        }
        for (hwnd, generation) in self.settles.take_due(now) {
            worked = true;
            // Not shown yet: look again at the deadline, or sooner when the
            // window manager shows it.
            if let Some(deadline) = attach::settle_late(&self.x, hwnd, generation) {
                self.settles.plan(hwnd, generation, deadline);
            }
        }
        if worked {
            self.mirror.refresh(&self.x);
            self.tick_at = self.tick_at.min(now + STACK_DELAY);
        }
        if self.tick_at <= Instant::now() {
            self.tick_at = Instant::now() + TICK;
            if registry::attached().is_empty() {
                scan::reset();
            } else {
                scan::tick(&self.x);
            }
        }
    }
}
