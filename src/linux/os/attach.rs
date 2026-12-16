//! Attach, detach, levels, placement and input options of host windows, and
//! the guard that keeps an attached window as attached.
//!
//! Attach: verify the window; withdraw it (unmap plus the ICCCM synthetic
//! `UnmapNotify`, then wait until the window manager writes `WM_STATE`
//! withdrawn); write `_NET_WM_WINDOW_TYPE_DESKTOP`, `_NET_WM_STATE` (sticky,
//! skip taskbar and pager, `BELOW` per [`plan::plan`], each only when the
//! window manager lists it: [`plan::Support`]), `_NET_WM_DESKTOP` all, Motif
//! no decorations and the geometry; map; restack against the desktop
//! manager's window. Changing the type of a mapped window works on xfwm4 but
//! keeps the focus; the withdraw-and-map path is clean everywhere. The guard
//! checks the same listed states, so it never fights for one the window
//! manager cannot hold (openbox lists no `STICKY`; the workspace property
//! keeps the window on every workspace there).
//!
//! Locking: every change of a host window happens under [`lock`], which hands
//! the lock out in the order it was asked for. A host call holds it from start
//! to end and may wait there for the window manager (a withdraw, a map, a
//! configure, a restack: only `attach` and `detach` wait), each wait capped at
//! [`HOST_WAIT`] (1 s) and all of them together at [`HOST_WAITS`] (3 s), plus
//! its round trips. A repair of the library thread (the guard's fixes and its
//! clean re-attach, an iconic restore, a restack with its remap or raise of
//! the desk windows, a re-plan, a re-fit, the settle of a window restored
//! late) holds it from start to end too, one window at a time, so no host call
//! lands inside one: a window the library thread withdraws has its map sent
//! before the lock is let go. Each wait of a repair is capped at [`WAIT`]
//! (250 ms) and all its waits together at [`REPAIR_WAITS`] (1 s) ([`Waits`]);
//! a restack shares its waits out before it starts, so a remap always gets
//! both of its own ([`plan::chain_waits`]). A wait that runs out ends the
//! repair; when it was the wait for the map, the window manager still holds
//! that map and shows the window when it gets to it, and the entry says so
//! ([`Entry::map_pending`]) until then. The guard or the stacking check tries
//! again later within its budget. So a host call waits for at most one repair
//! (1 s of waits plus round trips) and for the host calls other threads made
//! before it (each up to 3 s of waits plus round trips), and the library
//! thread for at most the host calls that asked before it: neither can lock
//! the other out, however often it calls.
//!
//! Hidden windows: the library thread unmaps a window only inside a repair, so
//! a withdrawn window seen outside one was hidden by the host or the window
//! manager, unless its map is pending. The guard never maps a hidden one, a
//! restack leaves it alone, and `detach` keeps it hidden ([`found`]); a window
//! whose map is pending counts as shown, and `detach` waits for that map
//! ([`restore`]). A toolkit hides or shows a window on its own connection, and
//! the X server orders the requests of two connections as it likes: a hide or
//! a show the host sent just before calling `attach` or `detach` may be
//! handled after the call's first reads. So both calls first make a round
//! trip, after which the server has in practice handled what the host sent
//! before (a host that needs certainty syncs its own connection first); then
//! both decide whether the window is shown from the read their [`withdraw`]
//! makes just before its unmap ([`found`]). A window `detach` read as
//! withdrawn but finds mapped, managed or framed once it has written the
//! restored properties (the window manager handled a show the host had
//! flushed, maybe with the properties it read before) is withdrawn, written
//! again and mapped. One that still reads withdrawn may have a show the server
//! handled queued at a busy window manager, which maps it after `detach`
//! returned, at the attached size (the rect `detach` asked for reaches it
//! after that map; xfwm4 maximises it): `detach` keeps a [`Settling`] record
//! with no pending map for [`SHOW_WATCH`] (1 s), and the library thread
//! settles such a map as a late restore's (below).
//!
//! Limits of that: a toolkit's hide on another connection that lands inside a
//! running repair, between that repair's unmap and its map, or while that map
//! is pending, is undone by the map; so is one the server handles between
//! `detach`'s unmap and its map (a hide the host had not flushed when it
//! called `detach` lands after the map and sticks). The host sees the window
//! shown and can hide it again. A window manager that acts on such a queued
//! show more than 1 s after `detach` leaves the window at the attached size
//! (measured: xfwm4 acting 0.8 s after it is settled, 1.5 s after it stays
//! maximised). One that read the attached properties of a window the host
//! showed before `detach` wrote the restored ones, and frames, manages or maps
//! it only after `detach` has looked, maps it as it read them: the settle asks
//! again only for the states, the workspace and the rect, not the type or the
//! decorations. A maximise, a fullscreen, or a move to exactly the attached
//! rect, that the host asks for and shows within that second after a `detach`
//! that left the window hidden is taken for the window manager's and undone,
//! with every state the window was not restored with. While the desktop is
//! shown, `attach` of a window the host has just hidden and the window manager
//! has not let go of yet reads it as one the window manager hid, and shows it.
//! A window manager that hides a window the same way for another reason
//! (unmapped, `WM_STATE` normal, on the shown workspace), as a tabbed layout
//! may, has it taken for in between: withdrawn after the waits and counted
//! hidden (not measured).
//!
//! Late restores: when the window manager is still stalled as `detach`
//! returns, it still holds the map and shows the window later, at the size it
//! had attached (xfwm4 then maximises it, before the window's `MapNotify`).
//! `detach` keeps a [`Settling`] record with the original and the pending
//! maps, and the window's events stay selected. As soon as the library thread
//! reads the window's `MapNotify` (or a change of its `WM_STATE` or
//! `_NET_WM_STATE`) it puts the restored states and rect back as a repair
//! ([`settle_late`]), only while the window looks as that map left it and
//! `set_level` did not change the XID since, then lets the record and the
//! events go. A window not shown yet keeps its record until the deadline
//! ([`SETTLE_DEADLINE`], or [`SHOW_WATCH`] for a window `detach` left hidden).
//! A successful `attach` of that XID takes the record over: the window counts
//! as shown when a map is pending, and keeps the record's original and its
//! pending maps. Limit: a move, a resize or a maximise the host asks for while
//! the window manager is still stalled reaches the window manager after that
//! map, and the settle cannot tell it from the window manager's own: it may be
//! undone. So may one the host asks for in the few milliseconds after the
//! window manager shows the window again, until the settle has put it back
//! (measured: a maximise sent at once is undone, one sent 5 ms later stays).
//! What the host asks for after that stays.
//!
//! Events go to the sink only after the lock is released, so the sink may call
//! back into the library; `Detached` still arrives before `detach` returns,
//! and only from the call (a host `detach` or the library thread seeing the
//! window destroyed) that cleared `attached`. An event of the library thread is
//! dropped when the window is no longer attached by the same attach
//! ([`Entry::generation`]), and a `Geometry` also when a host call changed the
//! rect since: the host's own events describe the window from then on. The
//! check and the send are not one step: an event checked just before a
//! `detach` on another thread clears `attached` can still reach the sink after
//! that call's `Detached`.
//!
//! Limits of the guard: when the fixes of a window run out, the guard looks at
//! it again when the budget window ends; it stops fixing a window whose fixes
//! ran out in two budget windows in a row ([`plan::Fixes`]) and reports it
//! once as [`Event::AttachFailed`]; `attach`, `set_placement`, `set_level` or
//! a new window manager start it again. A restack chain that failed is not
//! tried again until the desktop manager's windows or the holder of a
//! selection change, and [`Restack::RaiseDesks`], which moves the focus, runs at most
//! once per such change (and once per host attach).

use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use x11rb::connection::Connection as _;
use x11rb::protocol::shape::{self, ConnectionExt as _};
use x11rb::protocol::xproto::{
    AtomEnum, ChangeWindowAttributesAux, ClipOrdering, ConfigWindow, ConfigureRequestEvent,
    ConfigureWindowAux, ConnectionExt as _, EventMask, GetWindowAttributesReply, MapState,
    StackMode, UnmapNotifyEvent, Window, CONFIGURE_REQUEST_EVENT, UNMAP_NOTIFY_EVENT,
};

use super::conn::{self, Xc};
use super::registry::{self, Entry, Original, Pin, Settling};
use super::{desk, dump, monitors, owner};
use crate::linux::plan::{self, NetState, Plan, Restack, Stack, Take};
use crate::linux::props::{self, WmState};
use crate::{
    geometry, AttachOptions, Attached, Cause, DesktopMode, Error, Event, Icons, InputOptions,
    Level, Monitor, Placement, Rect, Result,
};

/// [`Restack::RaiseDesks`] ran since the last desktop change or host attach.
static DESKS_RAISED: AtomicBool = AtomicBool::new(false);
static RAISE_RUNS: AtomicU32 = AtomicU32::new(0);

const HOST_WAIT: Duration = Duration::from_secs(1);
const HOST_WAITS: Duration = Duration::from_secs(3);
const WAIT: Duration = Duration::from_millis(250);
const REPAIR_WAITS: Duration = Duration::from_secs(1);
const STACK_WAIT: Duration = Duration::from_millis(300);
const ROUND_TRIPS: Duration = Duration::from_millis(50);
const SETTLE_DEADLINE: Duration = Duration::from_secs(10);
const SHOW_WATCH: Duration = Duration::from_secs(1);

fn ms(duration: Duration) -> u32 {
    u32::try_from(duration.as_millis()).unwrap_or(u32::MAX)
}

const GUARD_STOPPED: &str =
    "the window manager or another client keeps undoing the attached state; the guard stopped";

struct Turns {
    next: u64,
    serving: u64,
}

static TURNS: Mutex<Turns> = Mutex::new(Turns {
    next: 0,
    serving: 0,
});
static TURN_ENDED: Condvar = Condvar::new();

fn turns() -> MutexGuard<'static, Turns> {
    TURNS.lock().unwrap_or_else(|e| e.into_inner())
}

#[must_use]
struct Turn;

impl Drop for Turn {
    fn drop(&mut self) {
        turns().serving += 1;
        TURN_ENDED.notify_all();
    }
}

/// First come first served: a host calling in a loop cannot keep the library
/// thread out, nor its repairs one after another a host call. Not reentrant:
/// never taken by a thread that holds it, which is why the sink is called only
/// after it is let go.
fn lock() -> Turn {
    let mut turns = turns();
    let ticket = turns.next;
    turns.next += 1;
    drop(
        TURN_ENDED
            .wait_while(turns, |t| t.serving != ticket)
            .unwrap_or_else(|e| e.into_inner()),
    );
    Turn
}

struct Waits {
    each: Duration,
    end: Instant,
}

impl Waits {
    fn host() -> Self {
        Waits {
            each: HOST_WAIT,
            end: Instant::now() + HOST_WAITS,
        }
    }

    fn repair() -> Self {
        Waits {
            each: WAIT,
            end: Instant::now() + REPAIR_WAITS,
        }
    }

    fn left(&self) -> Duration {
        self.end.saturating_duration_since(Instant::now())
    }

    fn until(&self, x: &Xc, cap: Duration, done: impl FnMut() -> bool) -> bool {
        x.wait_until(cap.min(self.each).min(self.left()), done)
    }
}

pub(crate) fn window_id(hwnd: isize) -> Result<Window> {
    u32::try_from(hwnd)
        .ok()
        .filter(|w| *w != 0)
        .ok_or(Error::InvalidWindow)
}

fn ready() -> Result<Arc<Xc>> {
    if !owner::running() {
        return Err(Error::NotInitialized);
    }
    conn::get()
}

fn exists(x: &Xc, w: Window) -> Result<GetWindowAttributesReply> {
    x.conn
        .get_window_attributes(w)
        .map_err(conn::send_error("GetWindowAttributes"))?
        .reply()
        .map_err(conn::reply_error("GetWindowAttributes"))
}

fn check_ours(x: &Xc, w: Window) -> Result<()> {
    match x.get_one(w, x.atoms._NET_WM_PID) {
        Some(pid) if pid != std::process::id() => Err(Error::InvalidArgument(
            "the window belongs to another process",
        )),
        _ => Ok(()),
    }
}

/// Whether a window is a client window a window manager places: it has
/// `WM_STATE` (a managed client), it is a top-level window of another client
/// than the window manager that is not a frame (an unmapped client), or it
/// sits in a window manager's frame (its parent belongs to the window
/// manager: the client of the `_NET_SUPPORTING_WM_CHECK` window) and has no
/// `WM_STATE` yet (openbox reparents a window it starts to manage, then
/// writes `WM_STATE` when it shows it). A window of the window manager's own
/// (its decoration windows and unmapped top-levels included), a child window
/// of its own client's window or embedded in another client's window, or a
/// frame (a top-level holding a client), is not.
fn is_client(x: &Xc, w: Window) -> Result<bool> {
    if x.get32(w, x.atoms.WM_STATE).is_some() {
        return Ok(true);
    }
    let tree = x
        .conn
        .query_tree(w)
        .map_err(conn::send_error("QueryTree"))?
        .reply()
        .map_err(conn::reply_error("QueryTree"))?;
    // The server hands each client its XIDs under one base: the bits outside
    // the resource mask.
    let base = !x.conn.setup().resource_id_mask;
    let wm_base = x.wm_check().map(|check| check & base);
    if wm_base == Some(w & base) {
        return Ok(false);
    }
    if tree.parent == x.root {
        return Ok(!holds_client(x, &tree.children, 2));
    }
    Ok(wm_base == Some(tree.parent & base))
}

/// A client (a window with `WM_STATE`) among `windows` or their children,
/// `depth` levels down: xfwm4 reparents a client into its frame, openbox
/// one level deeper.
fn holds_client(x: &Xc, windows: &[Window], depth: u8) -> bool {
    windows.iter().any(|w| {
        x.get32(*w, x.atoms.WM_STATE).is_some()
            || (depth > 1
                && x.conn
                    .query_tree(*w)
                    .ok()
                    .and_then(|c| c.reply().ok())
                    .is_some_and(|t| holds_client(x, &t.children, depth - 1)))
    })
}

fn verify(x: &Xc, w: Window) -> Result<GetWindowAttributesReply> {
    let attributes = exists(x, w)?;
    if attributes.override_redirect {
        return Err(Error::InvalidArgument(
            "an override-redirect window has no window manager to place it",
        ));
    }
    if !is_client(x, w)? {
        return Err(Error::InvalidWindow);
    }
    check_ours(x, w)?;
    Ok(attributes)
}

fn not_attached(x: &Xc, w: Window) -> Error {
    match exists(x, w) {
        Ok(_) => Error::NotAttached,
        Err(error) => error,
    }
}

fn monitor_info(monitors: &[Monitor], rect: Rect) -> (f32, Option<String>) {
    geometry::monitor_for(monitors, rect)
        .map(|m| (m.scale, Some(m.device.clone())))
        .unwrap_or((1.0, None))
}

fn ours(w: Window) -> Vec<Window> {
    let mut ours = registry::ids();
    if !ours.contains(&w) {
        ours.push(w);
    }
    ours
}

fn select(x: &Xc, w: Window, on: bool) {
    let mask = if on {
        EventMask::PROPERTY_CHANGE | EventMask::STRUCTURE_NOTIFY
    } else {
        EventMask::NO_EVENT
    };
    let _ = x
        .conn
        .change_window_attributes(w, &ChangeWindowAttributesAux::new().event_mask(mask));
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Found {
    Shown,
    /// In between: not mapped, with `WM_STATE` normal or in a window
    /// manager's frame ([`framed`]). The host hid it and the window manager
    /// has not let it go yet, or the window manager is mapping it (xfwm4
    /// writes `WM_STATE` normal before it maps the window; openbox reads
    /// the properties and reparents the window into its frame, then maps it
    /// a few milliseconds later; measured). Withdrawn now, when the window
    /// manager did not get to either within the wait.
    Hiding,
    Withdrawn,
}

/// Whether the window itself is mapped (viewable, or mapped inside a frame
/// the window manager has not mapped yet); false when it is destroyed.
fn mapped_self(x: &Xc, w: Window) -> bool {
    x.conn
        .get_window_attributes(w)
        .ok()
        .and_then(|c| c.reply().ok())
        .is_some_and(|a| a.map_state != MapState::UNMAPPED)
}

/// Whether the window sits in a window manager's frame: its parent is not
/// the root window. A window manager reparents a client into its frame when
/// it starts to manage it and back to the root when it lets it go (ICCCM
/// 4.1.4), so a withdrawn window in a frame is being managed or let go.
/// False when it is destroyed.
fn framed(x: &Xc, w: Window) -> bool {
    x.conn
        .query_tree(w)
        .ok()
        .and_then(|c| c.reply().ok())
        .is_some_and(|t| t.parent != x.root)
}

/// What the window reads as now. [`Found::Shown`]: shown, or held shown by the
/// window manager: mapped itself (viewable, or mapped inside a frame the window
/// manager maps next: a window manager may map the client in its frame before
/// the frame; only the host unmaps the client to hide it), iconic (minimised:
/// unmapped by the window manager), or managed on a workspace other than
/// `_NET_CURRENT_DESKTOP` ([`props::on_hidden_desktop`]: xfwm4 unmaps a window
/// on a hidden workspace and keeps `WM_STATE` normal), or managed while the
/// window manager shows the desktop (`_NET_SHOWING_DESKTOP`: openbox unmaps
/// the windows and keeps `WM_STATE` normal), unless it has the desktop type:
/// show desktop never hides an attached window, so only the host hid it. Not a window that is only
/// managed, on the shown workspace or on every one, or only in a frame
/// ([`Found::Hiding`]): a normal window the host just hid reads so until the
/// window manager handles the hide. `detach` reads an attached window's
/// visibility with this test under the lock, so never in the middle of a
/// repair, and only when no map of the window is pending
/// ([`Entry::map_pending`]): a repair maps the window again before it lets go
/// of the lock, and one whose map the window manager has not handled yet
/// leaves the window shown as far as the host knows, though it reads as hidden
/// here. It reads it in its [`withdraw`], just before the unmap.
fn found(x: &Xc, w: Window) -> Found {
    if mapped_self(x, w) {
        return Found::Shown;
    }
    match x.wm_state(w) {
        WmState::Iconic => Found::Shown,
        WmState::Normal
            if props::on_hidden_desktop(
                x.get_one(w, x.atoms._NET_WM_DESKTOP),
                current_desktop(x),
            ) =>
        {
            Found::Shown
        }
        WmState::Normal
            if x.get_one(x.root, x.atoms._NET_SHOWING_DESKTOP) == Some(1)
                && x.get_one(w, x.atoms._NET_WM_WINDOW_TYPE)
                    != Some(x.atoms._NET_WM_WINDOW_TYPE_DESKTOP) =>
        {
            Found::Shown
        }
        WmState::Normal => Found::Hiding,
        WmState::Withdrawn if framed(x, w) => Found::Hiding,
        WmState::Withdrawn => Found::Withdrawn,
    }
}

/// ICCCM 4.1.4: unmaps and sends the synthetic `UnmapNotify` (it also
/// withdraws an iconic window), then waits until the window manager lets go (a
/// destroyed window reads as withdrawn). Returns what it read just before the
/// unmap ([`found`]); nothing is sent when that is [`Found::Withdrawn`].
///
/// A window caught in between ([`Found::Hiding`]) is first given up to three
/// waits, within `waits`, for the window manager to finish either way; one
/// still in between after them (the window manager kept starting over, or the
/// waits ran out) is withdrawn and counts as hidden. The last read and the
/// unmap run under a server grab, so no other client's request (a show or a
/// hide from the host's toolkit, a map by the window manager) lands between
/// them: what the read says is what the unmap acts on. The grab covers only
/// those requests, which the server answers itself, never a wait.
fn withdraw(x: &Xc, w: Window, waits: &Waits) -> Found {
    let mut settled = true;
    let mut tries = 0;
    loop {
        let _ = x.conn.grab_server();
        let now = found(x, w);
        if now == Found::Hiding && settled && tries < 3 {
            tries += 1;
            let _ = x.conn.ungrab_server();
            x.flush();
            settled = waits.until(x, Duration::MAX, || found(x, w) != Found::Hiding);
            continue;
        }
        if now != Found::Withdrawn {
            let _ = x.conn.unmap_window(w);
            let event = UnmapNotifyEvent {
                response_type: UNMAP_NOTIFY_EVENT,
                sequence: 0,
                event: x.root,
                window: w,
                from_configure: false,
            };
            let _ = x.conn.send_event(
                false,
                x.root,
                EventMask::SUBSTRUCTURE_REDIRECT | EventMask::SUBSTRUCTURE_NOTIFY,
                event,
            );
        }
        let _ = x.conn.ungrab_server();
        x.flush();
        if now != Found::Withdrawn && settled {
            waits.until(x, Duration::MAX, || x.wm_state(w) == WmState::Withdrawn);
        }
        return now;
    }
}

fn mapped(x: &Xc, w: Window) -> bool {
    match x
        .conn
        .get_window_attributes(w)
        .ok()
        .and_then(|c| c.reply().ok())
    {
        Some(a) => a.map_state == MapState::VIEWABLE && x.wm_state(w) == WmState::Normal,
        None => true,
    }
}

/// The entry marks the map pending ([`Entry::map_pending`]) before the request
/// goes out, so the window's `MapNotify` clears it whenever the reader thread
/// reads it, also during the wait. When the wait runs out with the map pending
/// still, the window manager holds the map and handles it when it gets to it,
/// and neither the guard nor `detach` takes the window for one the host hid.
fn map(x: &Xc, w: Window, waits: &Waits) -> bool {
    if let Ok(cookie) = x.conn.map_window(w) {
        registry::ask_map(w as isize, cookie.sequence_number() as u16);
    }
    x.flush();
    wait_shown(x, w, waits)
}

/// Until every map the library asked for is done, each map waits for its own
/// `MapNotify` ([`PendingMaps`]), so a stalled window manager that shows the
/// window for the first of two maps does not end the wait while it still holds
/// the second.
///
/// [`PendingMaps`]: plan::PendingMaps
fn wait_shown(x: &Xc, w: Window, waits: &Waits) -> bool {
    let hwnd = w as isize;
    let shown = waits.until(x, Duration::MAX, || {
        mapped(x, w) && registry::maps_settled_by_sight(hwnd)
    });
    if shown {
        registry::maps_shown(hwnd);
    }
    shown
}

/// A window this unmapped is always mapped again, whatever the withdraw's wait
/// gave. `None` when it was withdrawn already (hidden by the host or the
/// window manager: not ours to show) or is not managed.
fn remap(x: &Xc, hwnd: isize, waits: &Waits) -> Option<bool> {
    let entry = registry::get(hwnd)?;
    let w = hwnd as Window;
    if withdraw(x, w, waits) == Found::Withdrawn {
        return None;
    }
    write_attached(x, w, entry.state.rect, entry.below);
    if entry.focus_blocked {
        block_focus(x, w);
    }
    Some(map(x, w, waits))
}

fn configure(x: &Xc, w: Window, rect: Rect) {
    let _ = x.conn.configure_window(
        w,
        &ConfigureWindowAux::new()
            .x(rect.x)
            .y(rect.y)
            .width(rect.width.max(1) as u32)
            .height(rect.height.max(1) as u32),
    );
}

fn request_rect(x: &Xc, w: Window, rect: Rect) {
    let hints = x.get32(w, AtomEnum::WM_NORMAL_HINTS.into());
    x.set32(
        w,
        AtomEnum::WM_NORMAL_HINTS.into(),
        AtomEnum::WM_SIZE_HINTS,
        &props::placed_normal_hints(hints.as_deref(), rect),
    );
    configure(x, w, rect);
}

/// Never sent to xfwm4 (it lists `STICKY`), which puts a window moved to every
/// workspace this way on its last one (see [`guard`]).
fn move_to_desktop(x: &Xc, w: Window, desktop: u32) {
    if x.wm_state(w) != WmState::Withdrawn {
        x.root_message(w, x.atoms._NET_WM_DESKTOP, [desktop, 2, 0, 0, 0]);
    } else {
        x.set32(w, x.atoms._NET_WM_DESKTOP, AtomEnum::CARDINAL, &[desktop]);
    }
}

fn change_states(x: &Xc, w: Window, add: bool, states: &[NetState]) {
    if states.is_empty() {
        return;
    }
    if x.wm_state(w) != WmState::Withdrawn {
        x.change_states(w, add, states);
        return;
    }
    let mut atoms = x.state_of(w);
    for state in states {
        let atom = x.state_atom(*state);
        atoms.retain(|a| *a != atom);
        if add {
            atoms.push(atom);
        }
    }
    x.set_atoms(w, x.atoms._NET_WM_STATE, &atoms);
}

/// `_NET_WM_DESKTOP` all is written whatever the window manager lists: it is
/// read at the map, and is what keeps the window on every workspace where
/// `STICKY` is not listed.
fn write_attached(x: &Xc, w: Window, rect: Rect, below: bool) {
    let a = &x.atoms;
    let states = x.net_states(&x.state_of(w));
    x.set_atoms(w, a._NET_WM_WINDOW_TYPE, &[a._NET_WM_WINDOW_TYPE_DESKTOP]);
    x.set_atoms(
        w,
        a._NET_WM_STATE,
        &x.state_atoms(&plan::attached_state_list(&states, below, &x.support())),
    );
    x.set32(
        w,
        a._NET_WM_DESKTOP,
        AtomEnum::CARDINAL,
        &[props::ALL_DESKTOPS],
    );
    x.set32(
        w,
        a._MOTIF_WM_HINTS,
        a._MOTIF_WM_HINTS,
        &props::MOTIF_UNDECORATED,
    );
    request_rect(x, w, rect);
}

fn capture(x: &Xc, w: Window, pin: Option<Pin>) -> Result<Original> {
    let a = &x.atoms;
    let rect = x.root_rect(w).ok_or(Error::InvalidWindow)?;
    let mut state = x.state_of(w);
    let mut desktop = x.get32(w, a._NET_WM_DESKTOP);
    if let Some(pin) = pin {
        if !pin.had_above {
            state.retain(|s| *s != a._NET_WM_STATE_ABOVE);
        }
        if !pin.had_sticky {
            state.retain(|s| *s != a._NET_WM_STATE_STICKY);
        }
        if let Some(from) = pin.moved_from {
            desktop = Some(vec![from]);
        }
    }
    Ok(Original {
        window_type: x.get32(w, a._NET_WM_WINDOW_TYPE),
        state,
        desktop,
        motif: x.get32(w, a._MOTIF_WM_HINTS),
        normal_hints: x.get32(w, AtomEnum::WM_NORMAL_HINTS.into()),
        hints: x.get32(w, AtomEnum::WM_HINTS.into()),
        protocols: x.get32(w, a.WM_PROTOCOLS),
        frame: x.get32(w, a._NET_FRAME_EXTENTS),
        rect,
    })
}

enum Sent {
    Waiting,
    NoSibling,
    Skipped,
}

fn send_restack(x: &Xc, w: Window, ours: &[Window], stack: Stack, step: Restack) -> Sent {
    let d = desk::read(x, ours);
    let Some((sibling, above)) = plan::restack_sibling(&d.stacking, &d.ids(), stack) else {
        return Sent::NoSibling;
    };
    match step {
        Restack::Message => {
            let detail = if above { 0 } else { 1 };
            x.root_message(w, x.atoms._NET_RESTACK_WINDOW, [2, sibling, detail, 0, 0]);
        }
        Restack::Configure => {
            let event = ConfigureRequestEvent {
                response_type: CONFIGURE_REQUEST_EVENT,
                stack_mode: if above {
                    StackMode::ABOVE
                } else {
                    StackMode::BELOW
                },
                sequence: 0,
                parent: x.root,
                window: w,
                sibling,
                x: 0,
                y: 0,
                width: 0,
                height: 0,
                border_width: 0,
                value_mask: ConfigWindow::SIBLING | ConfigWindow::STACK_MODE,
            };
            let _ = x.conn.send_event(
                false,
                x.root,
                EventMask::SUBSTRUCTURE_REDIRECT | EventMask::SUBSTRUCTURE_NOTIFY,
                event,
            );
        }
        Restack::RaiseDesks => {
            if DESKS_RAISED.swap(true, Ordering::Relaxed) {
                return Sent::Skipped;
            }
            RAISE_RUNS.fetch_add(1, Ordering::Relaxed);
            let active = x.get_one(x.root, x.atoms._NET_ACTIVE_WINDOW).unwrap_or(0);
            let desks = d.ids();
            let in_order = d.stacking.iter().filter(|s| desks.contains(s));
            for desk in in_order {
                x.root_message(*desk, x.atoms._NET_ACTIVE_WINDOW, [2, 0, 0, 0, 0]);
            }
            if let Some(previous) = plan::focus_after_raise(active, ours, &desks) {
                x.root_message(previous, x.atoms._NET_ACTIVE_WINDOW, [2, 0, 0, 0, 0]);
            }
        }
        Restack::Remap => return Sent::Skipped,
    }
    x.flush();
    Sent::Waiting
}

/// `Some(true)` when it stacks as asked afterwards (or is hidden: a hidden
/// window stacks nowhere), `Some(false)` when the chain failed, `None` when
/// the waits ran out before the chain was through (try again later). A remap
/// that would not get both its waits is not started, so a restack never leaves
/// the window unmapped.
fn restack(x: &Xc, hwnd: isize, stack: Stack, waits: &Waits) -> Option<bool> {
    let w = hwnd as Window;
    let ours = ours(w);
    let check = || {
        let d = desk::read(x, &ours);
        plan::stack_ok(&d.stacking, w, &d.ids(), stack)
    };
    if check() {
        return Some(true);
    }
    let net = x.supported().contains(&x.atoms._NET_RESTACK_WINDOW);
    let steps = plan::restack_steps(net, stack);
    let shares = plan::chain_waits(
        &steps,
        ms(waits.left()),
        ms(waits.each),
        ms(STACK_WAIT),
        ms(ROUND_TRIPS),
    );
    for (step, share) in steps.into_iter().zip(shares) {
        if step == Restack::Remap {
            if !plan::remap_fits(ms(waits.left()), ms(waits.each)) {
                return None;
            }
            if remap(x, hwnd, waits).is_none() {
                return Some(true);
            }
        } else {
            match send_restack(x, w, &ours, stack, step) {
                Sent::Waiting => {}
                Sent::NoSibling => return Some(true),
                Sent::Skipped => continue,
            }
        }
        if waits.until(x, Duration::from_millis(u64::from(share)), check) {
            return Some(true);
        }
        if waits.left().is_zero() {
            return None;
        }
    }
    Some(false)
}

fn apply_input(x: &Xc, hwnd: isize, w: Window) {
    let Some(entry) = registry::get(hwnd).filter(|e| e.state.attached) else {
        return;
    };
    let mirrored = entry.state.icons == Icons::Above;
    let empty = x.ext.shape && (mirrored || !entry.state.input.mouse);
    if empty {
        let _ = x.conn.shape_rectangles(
            shape::SO::SET,
            shape::SK::INPUT,
            ClipOrdering::UNSORTED,
            w,
            0,
            0,
            &[],
        );
    } else if entry.shaped {
        let _ = x
            .conn
            .shape_mask(shape::SO::SET, shape::SK::INPUT, w, 0, 0, x11rb::NONE);
    }
    let block = !mirrored && !entry.state.input.keyboard;
    if block {
        block_focus(x, w);
    } else if entry.focus_blocked {
        if let Some(original) = &entry.original {
            unblock_focus(x, w, original);
        }
    }
    registry::modify(hwnd, |e| {
        e.shaped = empty;
        e.focus_blocked = block;
    });
    x.flush();
}

fn block_focus(x: &Xc, w: Window) {
    let hints = x.get32(w, AtomEnum::WM_HINTS.into());
    if !props::refuses_focus(hints.as_deref()) {
        x.set32(
            w,
            AtomEnum::WM_HINTS.into(),
            AtomEnum::WM_HINTS,
            &props::hints_without_focus(hints.as_deref()),
        );
    }
    let take_focus = x.atoms.WM_TAKE_FOCUS;
    if let Some(protocols) = x.get32(w, x.atoms.WM_PROTOCOLS) {
        if protocols.contains(&take_focus) {
            x.set_atoms(
                w,
                x.atoms.WM_PROTOCOLS,
                &props::protocols_without(&protocols, take_focus),
            );
        }
    }
}

fn unblock_focus(x: &Xc, w: Window, original: &Original) {
    x.restore32(
        w,
        AtomEnum::WM_HINTS.into(),
        AtomEnum::WM_HINTS,
        original.hints.as_deref(),
    );
    x.restore32(
        w,
        x.atoms.WM_PROTOCOLS,
        AtomEnum::ATOM,
        original.protocols.as_deref(),
    );
}

/// Keeps the window's visibility as its [`withdraw`] reads it just before the
/// unmap ([`found`]): a window the host hid while attached stays hidden
/// (withdrawn), and a window the host hid or showed before that read (a
/// request the X server handled only after the round trip of `detach`) counts
/// as the host left it. A window that reads withdrawn then gets no unmap; when
/// it is mapped or managed by the time the properties are written (the window
/// manager handled a show the host had flushed, after the read), it is
/// withdrawn and the properties are written again, so the window manager maps
/// it with them, then mapped as a shown window.
///
/// A window whose map is pending ([`Entry::map_pending`]) is shown as far as
/// the host knows, whatever it reads now. The restore first waits for the
/// window manager to show it, so it comes after that map. When the window
/// manager is not back in time, it still holds that map and handles it later,
/// after anything sent now: no withdraw then (it would handle it after the map
/// and hide the window again), and the properties written here are the ones it
/// maps the window with. Either way, once the window manager shows it, the
/// states and the rect are asked for again ([`settle_restored`]): a window
/// manager that handled the map late maps the window at the attached size, and
/// xfwm4 maximises a window that large. When it is still not back at the end of
/// the restore's waits, the restore is late, and the library thread does that
/// once the window manager shows the window ([`Settling`], [`settle_late`]):
/// returns [`SETTLE_DEADLINE`], how long the record is kept.
///
/// A window left hidden because it read withdrawn may still have a show of the
/// host's queued at a busy window manager (the server handled it, the window
/// manager had not acted on it when the properties were written): the window
/// manager then maps it after the restore, at the attached size, as the rect
/// asked for here reaches it after that map, and xfwm4 maximises it. Returns
/// [`SHOW_WATCH`]: a record with no pending map is kept that long and such a
/// late map is settled as a late restore's.
fn restore(x: &Xc, w: Window, original: &Original, entry: &Entry) -> Option<Duration> {
    let waits = Waits::host();
    let pending = entry.map_pending.pending();
    let pinned = entry.state.level == Level::Pinned;
    let late = pending && !wait_shown(x, w, &waits);
    let found = if late {
        Found::Shown
    } else {
        withdraw(x, w, &waits)
    };
    let mut visible = found == Found::Shown;
    write_restored(x, w, original, entry);
    // Read withdrawn, so nothing was sent, and now mapped, managed or in a
    // frame: the window manager is showing it (only the window manager
    // manages or frames a withdrawn window), maybe with the properties it
    // read before these. Not [`found`]: the workspace written just now is
    // not the window manager's. After a hide that the window manager has
    // not handled in time ([`Found::Hiding`]) `WM_STATE` still reads
    // normal, and that window stays hidden.
    let showing = || mapped_self(x, w) || x.wm_state(w) != WmState::Withdrawn || framed(x, w);
    if found == Found::Withdrawn && showing() {
        let _ = withdraw(x, w, &waits);
        write_restored(x, w, original, entry);
        visible = true;
    }
    if !visible {
        x.flush();
        return (found == Found::Withdrawn).then_some(SHOW_WATCH);
    }
    let in_time = if late {
        // The window manager shows the window once for this map and the
        // pending one: no mark of its own, so the pending one's
        // `MapNotify` ends the wait.
        let _ = x.conn.map_window(w);
        x.flush();
        wait_shown(x, w, &waits)
    } else {
        map(x, w, &waits)
    };
    if pending && in_time {
        settle_restored(x, w, original, pinned, &waits);
    }
    (pending && !in_time).then_some(SETTLE_DEADLINE)
}

fn write_restored(x: &Xc, w: Window, original: &Original, entry: &Entry) {
    let a = &x.atoms;
    x.restore32(
        w,
        a._NET_WM_WINDOW_TYPE,
        AtomEnum::ATOM,
        original.window_type.as_deref(),
    );
    let known = x.state_atoms(&plan::ALL_STATES);
    let pinned = entry.state.level == Level::Pinned;
    let support = x.support();
    let mut atoms: Vec<u32> = original
        .state
        .iter()
        .copied()
        .filter(|s| !known.contains(s))
        .collect();
    atoms.extend(x.state_atoms(&plan::restored_state_list(
        &x.net_states(&original.state),
        pinned,
        &support,
    )));
    if atoms.is_empty() {
        x.delete(w, a._NET_WM_STATE);
    } else {
        x.set_atoms(w, a._NET_WM_STATE, &atoms);
    }
    if pinned && plan::pin_moves_desktop(&support) {
        // Withdrawn here: the window manager reads it at the map.
        x.set32(
            w,
            a._NET_WM_DESKTOP,
            AtomEnum::CARDINAL,
            &[props::ALL_DESKTOPS],
        );
    } else {
        x.restore32(
            w,
            a._NET_WM_DESKTOP,
            AtomEnum::CARDINAL,
            original.desktop.as_deref(),
        );
    }
    x.restore32(
        w,
        a._MOTIF_WM_HINTS,
        a._MOTIF_WM_HINTS,
        original.motif.as_deref(),
    );
    x.restore32(
        w,
        AtomEnum::WM_NORMAL_HINTS.into(),
        AtomEnum::WM_SIZE_HINTS,
        original.normal_hints.as_deref(),
    );
    if entry.focus_blocked {
        unblock_focus(x, w, original);
    }
    if entry.shaped {
        let _ = x
            .conn
            .shape_mask(shape::SO::SET, shape::SK::INPUT, w, 0, 0, x11rb::NONE);
    }
    // With decorations back, the window manager puts the frame where the
    // client was asked to go (north-west gravity): ask for the frame's
    // origin so the client lands where it was.
    let frame = props::frame_rect(original.rect, original.frame.as_deref());
    configure(
        x,
        w,
        Rect::new(frame.x, frame.y, original.rect.width, original.rect.height),
    );
}

fn settle_restored(x: &Xc, w: Window, original: &Original, pinned: bool, waits: &Waits) {
    if !mapped(x, w) || !x.viewable(w) {
        return;
    }
    let support = x.support();
    let wanted = plan::restored_state_list(&x.net_states(&original.state), pinned, &support);
    let current = x.net_states(&x.state_of(w));
    let (add, remove) = plan::restore_fixes(&current, &wanted, &support);
    x.change_states(w, false, &remove);
    x.change_states(w, true, &add);
    let desktop = if pinned && plan::pin_moves_desktop(&support) {
        Some(props::ALL_DESKTOPS)
    } else {
        original.desktop.as_ref().and_then(|d| d.first().copied())
    };
    if let Some(desktop) = desktop.filter(|_| support.desktop()) {
        if x.get_one(w, x.atoms._NET_WM_DESKTOP) != Some(desktop) {
            move_to_desktop(x, w, desktop);
        }
    }
    if x.root_rect(w) != Some(original.rect) {
        let frame = props::frame_rect(original.rect, original.frame.as_deref());
        configure(
            x,
            w,
            Rect::new(frame.x, frame.y, original.rect.width, original.rect.height),
        );
    }
    x.flush();
    waits.until(x, Duration::MAX, || x.root_rect(w) == Some(original.rect));
}

fn info(entry: &Entry) -> Attached {
    let s = &entry.state;
    Attached {
        mode: DesktopMode::DesktopType,
        rect: s.rect,
        scale: s.scale,
        monitor: s.monitor.clone(),
        pending: false,
        icons: s.icons,
    }
}

/// The window is shown when its map is `pending` or its withdraw read it shown
/// ([`found`]), so a show or a hide the host flushed before the call counts; a
/// hidden window is left for the host to map.
fn apply_attach(x: &Xc, hwnd: isize, rect: Rect, plan: Plan, pending: bool) -> Icons {
    let w = hwnd as Window;
    let waits = Waits::host();
    let shown = withdraw(x, w, &waits) == Found::Shown || pending;
    write_attached(x, w, rect, plan.below);
    x.flush();
    if !shown {
        // The host maps it later; the properties are in place for that.
        return plan.icons;
    }
    let _ = map(x, w, &waits);
    if x.root_rect(w) != Some(rect) {
        configure(x, w, rect);
        x.flush();
        waits.until(x, Duration::MAX, || x.root_rect(w) == Some(rect));
    }
    let stacked = restack(x, hwnd, plan.stack, &waits).unwrap_or(false);
    plan::icons_after_stacking(plan, stacked)
}

fn host_touched(hwnd: isize) {
    registry::modify(hwnd, |e| e.fixes.resume());
}

pub(crate) fn attach(hwnd: isize, options: AttachOptions) -> Result<Attached> {
    let x = ready()?;
    let w = window_id(hwnd)?;
    let mut events = Vec::new();
    let result = {
        let _op = lock();
        attach_locked(&x, hwnd, w, options, &mut events)
    };
    registry::emit_all(events);
    if result.is_ok() {
        owner::send(owner::Msg::Refresh);
        owner::send(owner::Msg::Guard(hwnd));
    }
    result
}

fn attach_locked(
    x: &Xc,
    hwnd: isize,
    w: Window,
    options: AttachOptions,
    events: &mut Vec<Event>,
) -> Result<Attached> {
    // What the host sent on its own connection before this call (a
    // toolkit's show or hide) is handled before the reads below.
    x.sync();
    verify(x, w)?;
    if let Some(entry) = registry::get(hwnd).filter(|e| e.state.attached) {
        return reattach(x, hwnd, w, entry, options, events);
    }
    if !x.wm_supports_desktop() {
        return Err(Error::DesktopNotFound);
    }
    // A `detach` that restored the window late, or left it hidden less than
    // `SHOW_WATCH` ago: the window manager may still hold a map, and what it
    // reads now is the attached window, not the one from before. Take the
    // original over and keep any map pending.
    // The record stays until the entry replaces it, so an attach that fails
    // before (no such monitor) leaves the late map to the library's settle.
    // A pinned window kept its entry, and with it its level.
    let settling = registry::settling_record(hwnd);
    let existing = registry::get(hwnd);
    let level = existing.as_ref().map(|e| e.state.level).unwrap_or_default();
    let original = match &settling {
        Some(s) => s.original.clone(),
        None => capture(x, w, existing.as_ref().and_then(|e| e.pin))?,
    };
    let monitors = monitors::read(x);
    let rect = geometry::target(&options.placement, &monitors, original.rect)?;
    let (scale, monitor) = monitor_info(&monitors, rect);
    let plan = plan::plan(desk::read(x, &ours(w)).kind());

    let mut entry = registry::new_entry(level, rect);
    entry.state.placement = options.placement;
    entry.state.input = options.input;
    entry.state.scale = scale;
    entry.state.monitor = monitor;
    entry.state.icons = plan.icons;
    entry.original = Some(original);
    entry.below = plan.below;
    entry.stack = plan.stack;
    // A pending map shows the window: the host still has it shown.
    let pending = registry::insert_over_settling(hwnd, entry);
    select(x, w, true);
    // The host's own request: raising the desk windows may run once for it.
    DESKS_RAISED.store(false, Ordering::Relaxed);

    let icons = apply_attach(x, hwnd, rect, plan, pending);
    let entry = registry::modify(hwnd, |e| {
        e.state.attached = true;
        e.state.icons = icons;
        e.clone()
    })
    .ok_or(Error::InvalidWindow)?;
    apply_input(x, hwnd, w);
    let attached = info(&entry);
    events.push(Event::Attached {
        hwnd,
        info: attached.clone(),
    });
    Ok(attached)
}

fn reattach(
    x: &Xc,
    hwnd: isize,
    w: Window,
    entry: Entry,
    options: AttachOptions,
    events: &mut Vec<Event>,
) -> Result<Attached> {
    let original = entry.original.clone().ok_or(Error::NotAttached)?;
    let monitors = monitors::read(x);
    let rect = geometry::target(&options.placement, &monitors, original.rect)?;
    host_touched(hwnd);
    registry::modify(hwnd, |e| {
        e.state.placement = options.placement;
        e.state.input = options.input;
    });
    events.extend(place(x, hwnd, w, rect, &monitors));
    apply_input(x, hwnd, w);
    let entry = registry::get(hwnd).ok_or(Error::NotAttached)?;
    Ok(info(&entry))
}

fn place(x: &Xc, hwnd: isize, w: Window, rect: Rect, monitors: &[Monitor]) -> Option<Event> {
    let (scale, monitor) = monitor_info(monitors, rect);
    request_rect(x, w, rect);
    x.flush();
    let changed = registry::modify(hwnd, |e| {
        let s = &mut e.state;
        let changed = s.rect != rect || s.scale != scale || s.monitor != monitor;
        s.rect = rect;
        s.scale = scale;
        s.monitor = monitor.clone();
        changed
    })
    .unwrap_or(false);
    changed.then_some(Event::Geometry {
        hwnd,
        rect,
        scale,
        monitor,
    })
}

pub(crate) fn detach(hwnd: isize) -> Result<()> {
    let x = ready()?;
    let w = window_id(hwnd)?;
    let watched = {
        let _op = lock();
        // Only the call that clears `attached` sends `Detached`: the library thread
        // may have seen the window destroyed meanwhile ([`gone`]).
        let Some(entry) = registry::take_attached(hwnd) else {
            return Err(not_attached(&x, w));
        };
        // What the host sent on its own connection before this call (a
        // toolkit's hide) is handled before the restore reads the window.
        x.sync();
        let watch = entry
            .original
            .as_ref()
            .and_then(|original| restore(&x, w, original, &entry));
        release(&x, hwnd, w, &entry, watch);
        watch.is_some()
    };
    if watched {
        owner::send(owner::Msg::Settling(hwnd));
    }
    owner::send(owner::Msg::Refresh);
    // After the lock, before returning: a host may wait for it.
    registry::emit(Event::Detached { hwnd });
    Ok(())
}

fn current_desktop(x: &Xc) -> Option<u32> {
    x.get_one(x.root, x.atoms._NET_CURRENT_DESKTOP)
}

fn release(x: &Xc, hwnd: isize, w: Window, entry: &Entry, watch: Option<Duration>) {
    let pinned = entry.state.level == Level::Pinned;
    if pinned {
        let had = |atom: u32| {
            entry
                .original
                .as_ref()
                .is_some_and(|o| o.state.contains(&atom))
        };
        let moved_from = plan::pin_moves_desktop(&x.support())
            .then(|| {
                let desktop = entry
                    .original
                    .as_ref()
                    .and_then(|o| o.desktop.as_ref())
                    .and_then(|d| d.first().copied());
                plan::pin_moved_from(desktop, current_desktop(x))
            })
            .flatten();
        let pin = Pin {
            had_above: had(x.atoms._NET_WM_STATE_ABOVE),
            had_sticky: had(x.atoms._NET_WM_STATE_STICKY),
            moved_from,
        };
        registry::modify(hwnd, |e| {
            e.original = None;
            e.shaped = false;
            e.focus_blocked = false;
            e.pin = Some(pin);
        });
    }
    if let Some((original, watch)) = entry.original.clone().zip(watch) {
        let record = Settling {
            generation: entry.generation,
            original,
            pinned,
            attached: entry.state.rect,
            maps: Default::default(),
            deadline: Instant::now() + watch,
            touched: false,
        };
        registry::start_settling(hwnd, record, pinned);
    } else if !pinned {
        registry::remove(hwnd);
        select(x, w, false);
    }
}

pub(crate) fn set_level(hwnd: isize, level: Level) -> Result<()> {
    let x = ready()?;
    let w = window_id(hwnd)?;
    let resumed = {
        let _op = lock();
        let step = set_level_locked(&x, hwnd, w, level)?;
        // A window detached late is the host's again once this changed it:
        // no settle after that. A call that changes nothing leaves it.
        if step.changes() {
            registry::touch_settling(hwnd);
        }
        matches!(step, plan::LevelStep::Attached { .. })
    };
    if resumed {
        owner::send(owner::Msg::Guard(hwnd));
    }
    Ok(())
}

fn set_level_locked(x: &Xc, hwnd: isize, w: Window, level: Level) -> Result<plan::LevelStep> {
    exists(x, w)?;
    let pinned = match level {
        Level::Desktop => {
            return Err(Error::Unsupported("Level::Desktop is not implemented yet"));
        }
        Level::Pinned => {
            check_ours(x, w)?;
            true
        }
        Level::Normal => false,
    };
    let entry = registry::get(hwnd);
    let step = plan::level_step(
        entry.as_ref().map(|e| (e.state.attached, e.state.level)),
        pinned,
    );
    match step {
        plan::LevelStep::Attached { .. } => {
            registry::modify(hwnd, |e| e.state.level = level);
            host_touched(hwnd);
        }
        plan::LevelStep::Nothing => {}
        plan::LevelStep::Pin => {
            let states = x.net_states(&x.state_of(w));
            let support = x.support();
            let moved_from = plan::pin_moves_desktop(&support)
                .then(|| {
                    plan::pin_moved_from(x.get_one(w, x.atoms._NET_WM_DESKTOP), current_desktop(x))
                })
                .flatten();
            let pin = Pin {
                had_above: states.contains(&NetState::Above),
                had_sticky: states.contains(&NetState::Sticky),
                moved_from,
            };
            change_states(x, w, true, &plan::pin_states(&support));
            if moved_from.is_some() {
                move_to_desktop(x, w, props::ALL_DESKTOPS);
            }
            x.flush();
            let rect = x.root_rect(w).unwrap_or_default();
            let mut entry = registry::new_entry(Level::Pinned, rect);
            entry.pin = Some(pin);
            registry::insert(hwnd, entry);
            select(x, w, true);
        }
        plan::LevelStep::Unpin => {
            if let Some(pin) = entry.and_then(|e| e.pin) {
                // Whatever is listed now: the pin may date from another
                // window manager, and removing a state the current one
                // does not list changes nothing.
                let mut remove = Vec::new();
                if !pin.had_above {
                    remove.push(NetState::Above);
                }
                if !pin.had_sticky {
                    remove.push(NetState::Sticky);
                }
                change_states(x, w, false, &remove);
                if let Some(from) = pin.moved_from {
                    move_to_desktop(x, w, from);
                }
                x.flush();
            }
            registry::remove(hwnd);
            // A window detached late keeps its events until its settle.
            if registry::settling_record(hwnd).is_none() {
                select(x, w, false);
            }
        }
    }
    Ok(step)
}

pub(crate) fn set_placement(hwnd: isize, placement: Placement) -> Result<()> {
    let x = ready()?;
    let w = window_id(hwnd)?;
    let event = {
        let _op = lock();
        let Some(entry) = registry::get(hwnd).filter(|e| e.state.attached) else {
            return Err(not_attached(&x, w));
        };
        let keep = entry
            .original
            .as_ref()
            .map(|o| o.rect)
            .unwrap_or(entry.state.rect);
        let monitors = monitors::read(&x);
        let rect = geometry::target(&placement, &monitors, keep)?;
        host_touched(hwnd);
        registry::modify(hwnd, |e| e.state.placement = placement);
        place(&x, hwnd, w, rect, &monitors)
    };
    registry::emit_all(event.into_iter().collect());
    owner::send(owner::Msg::Refresh);
    owner::send(owner::Msg::Guard(hwnd));
    Ok(())
}

/// Unlike `attach`, `set_placement` and `set_level`, it does not start a
/// stopped guard over, so a stop the guard reports meanwhile still goes out
/// ([`guard`]).
pub(crate) fn set_input(hwnd: isize, input: InputOptions) -> Result<()> {
    let x = ready()?;
    let w = window_id(hwnd)?;
    {
        let _op = lock();
        if !registry::get(hwnd).is_some_and(|e| e.state.attached) {
            return Err(not_attached(&x, w));
        }
        registry::modify(hwnd, |e| e.state.input = input);
        apply_input(&x, hwnd, w);
    }
    owner::send(owner::Msg::Refresh);
    Ok(())
}

/// Limited per window by [`plan::Fixes`]: when it stops, [`Event::AttachFailed`]
/// reports it once. Returns when to look again: the fixes ran out until then,
/// or a re-attach's map was not shown in time.
pub(crate) fn guard(x: &Xc, hwnd: isize, now: u32) -> Option<Duration> {
    let lock = lock();
    let entry = registry::get(hwnd).filter(|e| e.state.attached)?;
    if entry.fixes.stopped() {
        return None;
    }
    let w = hwnd as Window;
    let a = &x.atoms;
    let attributes = exists(x, w).ok()?;
    // Only what the window manager lists is checked: it drops a state it
    // does not list at once, and fighting that only ends in a stop.
    let support = x.support();
    let managed = x.wm_state(w);
    let types = x.get32(w, a._NET_WM_WINDOW_TYPE).unwrap_or_default();
    let states = x.net_states(&x.state_of(w));
    let desktop = x.get_one(w, a._NET_WM_DESKTOP);
    let motif = x.get32(w, a._MOTIF_WM_HINTS);
    let type_ok = types.first() == Some(&a._NET_WM_WINDOW_TYPE_DESKTOP);
    let (add, remove) = plan::state_fixes(&states, entry.below, &support);
    let desktop_ok = plan::desktop_ok(desktop, &support);
    let motif_ok = props::motif_undecorated(motif.as_deref());
    let focus_ok = !entry.focus_blocked
        || props::refuses_focus(x.get32(w, AtomEnum::WM_HINTS.into()).as_deref());
    let viewable = attributes.map_state == MapState::VIEWABLE;
    if viewable && entry.map_pending.pending() {
        registry::maps_shown(hwnd);
    }
    let rect_ok = !viewable || x.root_rect(w) == Some(entry.state.rect);
    let iconic = managed == WmState::Iconic;
    let all_ok = type_ok
        && add.is_empty()
        && remove.is_empty()
        && desktop_ok
        && motif_ok
        && focus_ok
        && rect_ok
        && !iconic;
    if all_ok {
        return None;
    }
    match registry::modify(hwnd, |e| (e.fixes.take(now), e.fixes.retry_in(now)))? {
        (Take::Granted, _) => {}
        (Take::Stopped, _) => {
            drop(lock);
            let dump = dump::dump();
            // Not when the window was detached or attached again since, or
            // a host call started the guard over (`attach`, `set_placement`,
            // `set_level`; `set_input` does not).
            let still_stopped = registry::get(hwnd).is_some_and(|e| {
                e.state.attached && e.generation == entry.generation && e.fixes.stopped()
            });
            if still_stopped {
                registry::emit(Event::AttachFailed {
                    hwnd,
                    error: Error::Unsupported(GUARD_STOPPED),
                    dump,
                });
            }
            return None;
        }
        // Out of fixes for now: look again when the budget window ends, so
        // a client that undoes each fix once and then waits cannot leave
        // the guard quiet with the window wrong.
        (Take::Refused, retry_in) => {
            return Some(Duration::from_millis(u64::from(retry_in)));
        }
    }
    // The library thread unmaps a window only inside a repair, which maps it again
    // before the lock is let go: an unmapped window here was hidden by the
    // host (`WM_STATE` follows its unmap) and is never mapped again, unless
    // that map is still pending (the window manager has not handled it
    // yet: `map_pending`), which is not the host's doing. One the window
    // manager parked on a workspace other than the shown one is unmapped too
    // (xfwm4). An iconic one (`WM_STATE` iconic:
    // the window manager unmapped it to minimise it) is shown again.
    let parked = props::on_hidden_desktop(desktop, current_desktop(x));
    let host_hid = !viewable && !parked && !iconic && !entry.map_pending.pending();
    if managed != WmState::Withdrawn && !host_hid && (!type_ok || !desktop_ok) {
        // Shown again with other properties (GTK's hide and show writes its
        // own states and type), or moved to one workspace: a window manager
        // that maps a non-sticky window with workspace 0xFFFFFFFF puts it on
        // its last workspace (xfwm4), and fixing the type afterwards leaves
        // it there, hidden. Attach again the clean way; the map makes the
        // stacking check restack it.
        let shown = remap(x, hwnd, &Waits::repair());
        return (shown == Some(false)).then_some(WAIT);
    }
    if !type_ok {
        x.set_atoms(w, a._NET_WM_WINDOW_TYPE, &[a._NET_WM_WINDOW_TYPE_DESKTOP]);
    }
    if managed == WmState::Withdrawn {
        // Hidden by the host, or its map pending: fix the properties the
        // window manager maps it with.
        if !add.is_empty() || !remove.is_empty() {
            x.set_atoms(
                w,
                a._NET_WM_STATE,
                &x.state_atoms(&plan::attached_state_list(&states, entry.below, &support)),
            );
        }
        if !desktop_ok {
            x.set32(
                w,
                a._NET_WM_DESKTOP,
                AtomEnum::CARDINAL,
                &[props::ALL_DESKTOPS],
            );
        }
    } else {
        x.change_states(w, true, &add);
        x.change_states(w, false, &remove);
    }
    if !motif_ok {
        x.set32(
            w,
            a._MOTIF_WM_HINTS,
            a._MOTIF_WM_HINTS,
            &props::MOTIF_UNDECORATED,
        );
    }
    if !focus_ok {
        block_focus(x, w);
    }
    if iconic {
        // ICCCM 4.1.4: mapping an iconic window asks for the normal state.
        let _ = x.conn.map_window(w);
    }
    if !rect_ok {
        request_rect(x, w, entry.state.rect);
    }
    x.flush();
    None
}

/// Once the window manager shows it, or drops its record at the deadline: a
/// window manager that handled the map late mapped it at the attached size,
/// and xfwm4 maximises a window that large. Only while it looks as that map
/// left it, and never after a `set_level` that changed the XID
/// ([`plan::LevelStep::changes`]), a hide or a move ([`plan::late_settle`]). A
/// window not shown yet keeps its record while the deadline is ahead
/// ([`plan::late_step`]): returns that deadline, for the library thread to look
/// again then (or sooner, when the window manager shows it). Otherwise the
/// record goes, and the window's events are let go unless it is managed again
/// (pinned, or attached anew). Nothing when the window's record is no longer
/// the one of `generation` (a timer left over from an earlier record).
pub(crate) fn settle_late(x: &Xc, hwnd: isize, generation: u64) -> Option<Instant> {
    let _lock = lock();
    let record = registry::settling_record(hwnd).filter(|r| r.generation == generation)?;
    let w = hwnd as Window;
    let attributes = exists(x, w).ok();
    let support = x.support();
    let wanted = plan::restored_state_list(
        &x.net_states(&record.original.state),
        record.pinned,
        &support,
    );
    let (_, remove) = plan::restore_fixes(&x.net_states(&x.state_of(w)), &wanted, &support);
    let facts = plan::LateMap {
        exists: attributes.is_some(),
        attached: registry::get(hwnd)
            .is_some_and(|e| e.state.attached && e.generation != record.generation),
        touched: record.touched,
        shown: attributes
            .as_ref()
            .is_some_and(|a| a.map_state == MapState::VIEWABLE)
            && x.wm_state(w) == WmState::Normal
            && record.maps.settled_by_sight(),
        rect: x.root_rect(w),
        attached_rect: record.attached,
        original_rect: record.original.rect,
        maximised: plan::maximised_late(&remove),
    };
    match plan::late_step(&facts, Instant::now() < record.deadline) {
        plan::LateStep::Wait => return Some(record.deadline),
        plan::LateStep::Settle => {
            settle_restored(x, w, &record.original, record.pinned, &Waits::repair());
        }
        plan::LateStep::Leave(_) => {}
    }
    registry::end_settling(hwnd, generation);
    if attributes.is_some() && registry::get(hwnd).is_none() {
        select(x, w, false);
        x.flush();
    }
    None
}

/// The desktop manager's windows or the holder of a selection changed: a failed
/// restack may work now, and raising the desk windows may run once more.
pub(crate) fn desks_changed() {
    DESKS_RAISED.store(false, Ordering::Relaxed);
    registry::modify_all(|e| {
        e.stack_failed = false;
        e.stack_cut = 0;
    });
}

pub(crate) fn wm_changed() {
    registry::modify_all(|e| e.fixes.resume());
}

pub(crate) fn raise_runs() -> u32 {
    RAISE_RUNS.load(Ordering::Relaxed)
}

pub(crate) fn replan(x: &Xc, owners_changed: bool, now: u32) -> bool {
    let plan = plan::plan(desk::read(x, &registry::ids()).kind());
    let mut later = false;
    for w in registry::attached() {
        let hwnd = w as isize;
        let lock = lock();
        let Some(entry) = registry::get(hwnd).filter(|e| e.state.attached) else {
            continue;
        };
        let waits = Waits::repair();
        if entry.below != plan.below && x.support().has(NetState::Below) {
            change_states(x, w, plan.below, &[NetState::Below]);
            x.flush();
        }
        registry::modify(hwnd, |e| {
            e.below = plan.below;
            e.stack = plan.stack;
        });
        let (icons, left) = settle(x, hwnd, plan, now, &waits);
        later |= left;
        let old = store_icons(x, hwnd, icons, true);
        drop(lock);
        if plan::reattached(owners_changed, old, icons)
            && registry::same_attach(hwnd, entry.generation)
        {
            registry::emit(Event::Reattached {
                hwnd,
                cause: Cause::ShellRestarted,
            });
        }
    }
    later
}

fn store_icons(x: &Xc, hwnd: isize, icons: Icons, always: bool) -> Icons {
    let old =
        registry::modify(hwnd, |e| std::mem::replace(&mut e.state.icons, icons)).unwrap_or(icons);
    if always || old != icons {
        apply_input(x, hwnd, hwnd as Window);
    }
    old
}

/// Restacks one window when it is needed and allowed: not after a failed chain
/// until the desktop changes, and within the restack budget. True when the
/// waits ran out before the chain was through: the caller checks the stacking
/// again soon, within the budget. A second chain in a row cut short so counts
/// as failed ([`plan::chain_cut`]).
fn settle(x: &Xc, hwnd: isize, plan: Plan, now: u32, waits: &Waits) -> (Icons, bool) {
    let w = hwnd as Window;
    let icons = |stacked| plan::icons_after_stacking(plan, stacked);
    // A hidden window stacks nowhere: never shown for a restack.
    if !x.viewable(w) {
        return (icons(true), false);
    }
    let ok = {
        let d = desk::read(x, &ours(w));
        plan::stack_ok(&d.stacking, w, &d.ids(), plan.stack)
    };
    if ok {
        return (icons(true), false);
    }
    let allowed =
        registry::modify(hwnd, |e| !e.stack_failed && e.restacks.take(now)).unwrap_or(false);
    if !allowed {
        return (icons(false), false);
    }
    match restack(x, hwnd, plan.stack, waits) {
        Some(true) => {
            registry::modify(hwnd, |e| e.stack_cut = 0);
            (icons(true), false)
        }
        Some(false) => {
            registry::modify(hwnd, |e| {
                e.stack_failed = true;
                e.stack_cut = 0;
            });
            (icons(false), false)
        }
        None => {
            let failed = registry::modify(hwnd, |e| {
                let (cut, failed) = plan::chain_cut(e.stack_cut);
                e.stack_cut = if failed { 0 } else { cut };
                e.stack_failed |= failed;
                failed
            })
            .unwrap_or(true);
            (icons(false), !failed)
        }
    }
}

pub(crate) fn check_stacking(x: &Xc, now: u32) -> bool {
    let plan = plan::plan(desk::read(x, &registry::ids()).kind());
    let mut later = false;
    for w in registry::attached() {
        let hwnd = w as isize;
        let lock = lock();
        let Some(entry) = registry::get(hwnd).filter(|e| e.state.attached) else {
            continue;
        };
        let (icons, left) = settle(x, hwnd, plan, now, &Waits::repair());
        later |= left;
        let old = store_icons(x, hwnd, icons, false);
        drop(lock);
        if old != icons && registry::same_attach(hwnd, entry.generation) {
            registry::emit(Event::Reattached {
                hwnd,
                cause: Cause::ShellRestarted,
            });
        }
    }
    later
}

/// It sends no request that waits.
pub(crate) fn refit(x: &Xc) {
    let lock = lock();
    let monitors = monitors::read(x);
    let mut events = Vec::new();
    for (hwnd, entry) in registry::entries() {
        if !entry.state.attached {
            continue;
        }
        let keep = entry
            .original
            .as_ref()
            .map(|o| o.rect)
            .unwrap_or(entry.state.rect);
        // A monitor that went away keeps the window where it is.
        let rect =
            geometry::target(&entry.state.placement, &monitors, keep).unwrap_or(entry.state.rect);
        if let Some(event) = place(x, hwnd, hwnd as Window, rect, &monitors) {
            events.push((hwnd, entry.generation, event));
        }
    }
    drop(lock);
    for (hwnd, generation, event) in events {
        // Only while it still says what the window is: the sink may have
        // changed a window since (an earlier event), or a host call; a
        // host call that changed something else leaves it true.
        let Event::Geometry {
            rect,
            scale,
            ref monitor,
            ..
        } = event
        else {
            continue;
        };
        let current = registry::get(hwnd).is_some_and(|e| {
            e.state.attached
                && e.generation == generation
                && e.state.rect == rect
                && e.state.scale == scale
                && e.state.monitor == *monitor
        });
        if current {
            registry::emit(event);
        }
    }
}

/// The removal and a host `detach` clear `attached` each under the registry
/// lock ([`registry::take_attached`]), so `Detached` goes out once, from
/// whichever came first; the attach lock is not needed for that, so a
/// destroyed window is reported without waiting for a host call.
pub(crate) fn gone(hwnd: isize) {
    if let Some(event) = forget(hwnd) {
        registry::emit(event);
    }
}

fn forget(hwnd: isize) -> Option<Event> {
    registry::remove(hwnd)
        .filter(|e| e.state.attached)
        .map(|_| Event::Detached { hwnd })
}

/// The library started on a new connection (after a panic), and selections
/// belong to the connection that made them. A window destroyed while no
/// library thread ran is forgotten instead (its `DestroyNotify` went unseen);
/// returns the `Detached` events of those that were attached, for the caller to
/// send with no lock held.
pub(crate) fn watch_managed(x: &Xc) -> Vec<Event> {
    let mut events = Vec::new();
    for w in registry::ids() {
        match exists(x, w) {
            Err(Error::InvalidWindow) => events.extend(forget(w as isize)),
            // Kept on any other error: the connection, not the window.
            _ => select(x, w, true),
        }
    }
    // Windows restored late: the library thread looks at each at once. Their pending
    // maps carry the old connection's sequence numbers, which no event on
    // this one matches, and their `MapNotify` may have gone unseen.
    registry::forget_settling_maps();
    for w in registry::settling_ids() {
        match exists(x, w) {
            Err(Error::InvalidWindow) => drop(registry::take_settling(w as isize)),
            _ => select(x, w, true),
        }
    }
    events
}
