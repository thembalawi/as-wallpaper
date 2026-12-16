//! Mirrored input: global `NSEvent` monitors on the main thread, the pure
//! [`Router`] on the library queue. Used only while Finder draws the desktop
//! (`Icons::Above`): the wallpaper ignores the mouse so Finder keeps its
//! icons, and the core sends what falls on the wallpaper as
//! `Event::Input`. Without Finder's desktop the window takes input natively
//! and nothing is observed here.
//!
//! - The mouse monitor runs while a mirrored window has mouse or keyboard
//!   input (a click engages the keyboard). It observes and never consumes,
//!   so it needs no permission (WallpaperMachine,
//!   `WebWallpaperMouseForwarder.swift`).
//! - The key monitor runs only while a window is engaged and the process
//!   already has the Accessibility permission; the module never prompts.
//! - The monitor block copies plain fields out of the event and posts them
//!   to the library queue, which finds what is under the cursor (the event's
//!   own window field, a cached layer lookup, a hit test only for a press or
//!   a scroll without the field), decides the wallpaper in points
//!   ([`coords::route`]: displays of different scales make the router's
//!   physical rects overlap), feeds the router and emits the result. A
//!   drag is scaled by the display of the window that holds the capture.
//!   Coalesced moves are flushed by a timer on the library queue.
//! - Foreground for keyboard engagement: the frontmost application, kept
//!   from `NSWorkspaceDidActivateApplicationNotification`; the desktop is in
//!   front while Finder is.
//!
//! What the code relies on:
//! - Global monitors deliver other applications' mouse events without any
//!   permission, and key events only with Accessibility; both arrive on the
//!   main thread.
//! - `kCGMouseEventWindowUnderMousePointer` is set on moves, presses and
//!   scrolls aimed at the desktop, and names a window below layer 0 there.
//! - `CGEventGetLocation` is in Quartz points (top-left origin), the units
//!   of `NSScreen` frames after a flip.
//! - `+[NSWindow windowNumberAtPoint:belowWindowWithWindowNumber:]` returns
//!   other applications' windows too (Finder's desktop windows included),
//!   not only this process's, and skips windows with `ignoresMouseEvents`
//!   set, so a mirrored wallpaper never answers its own hit test.
//! - `characters`, `isARepeat`, `keyCode`, the scrolling deltas and
//!   `buttonNumber` are read only from the event types that define them, so
//!   no Objective-C exception is raised (objc2 is built without exception
//!   catching).
//! - `modifierFlags` of a `flagsChanged` event carries the device-dependent
//!   side bits (`NX_DEVICELSHIFTKEYMASK` and the others) that tell a left
//!   modifier from a right one.
//! - A double click is two presses within a square 4 points wide around the
//!   first; macOS has no double-click distance setting to read.
//! - With Finder in front, keys go to the desktop; a Finder browser window
//!   in front also counts as the desktop, so keys typed there while a
//!   wallpaper is engaged are mirrored to it as well.

use std::cell::RefCell;
use std::collections::HashMap;
use std::ptr::NonNull;
use std::sync::atomic::{AtomicBool, AtomicI32, Ordering};
use std::sync::Mutex;
use std::time::Duration;

use block2::RcBlock;
use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2::MainThreadMarker;
use objc2_app_kit::{NSEvent, NSEventMask, NSWindow, NSWorkspace};
use objc2_core_graphics::{CGEvent, CGEventField};

use super::{ffi, queue, registry, scan, screens};
use crate::input::{
    ClickSettings, Foreground, KeyObservation, MouseAction, MouseObservation, Router, Target,
};
use crate::macos::coords::{self, Mirrored};
use crate::macos::events::{self, Held, Kind};
use crate::macos::wheel::Wheel;
use crate::macos::{keycode, plan, windows};
use crate::Event;

/// Window layers looked up by number, kept per session: window numbers are
/// unique for a login session and the desktop's windows live long.
const LAYER_CACHE: usize = 256;

thread_local! {
    static MONITORS: RefCell<Monitors> = const { RefCell::new(Monitors { mouse: None, keys: None }) };
}

struct Monitors {
    mouse: Option<Retained<AnyObject>>,
    keys: Option<Retained<AnyObject>>,
}

static WANT_KEYS: AtomicBool = AtomicBool::new(false);
static FRONT_PID: AtomicI32 = AtomicI32::new(0);
static FRONT_DESKTOP: AtomicBool = AtomicBool::new(false);

#[derive(Debug, Clone)]
struct Raw {
    kind: Kind,
    x: f64,
    y: f64,
    field: i64,
    hit: Option<i64>,
    flags: u64,
    delta_x: f64,
    delta_y: f64,
    precise: bool,
    keycode: u16,
    text: Option<String>,
    time: u32,
    click_ms: u32,
}

struct State {
    router: Router,
    held: Held,
    wheel: Wheel,
    layers: HashMap<i64, i64>,
    flush_armed: bool,
    engaged: bool,
}

static STATE: Mutex<Option<State>> = Mutex::new(None);

pub(crate) fn note_front() {
    let app = NSWorkspace::sharedWorkspace().frontmostApplication();
    let pid = app.as_deref().map(scan::pid_of).unwrap_or(0);
    let finder = app
        .and_then(|a| a.bundleIdentifier())
        .is_some_and(|id| id.to_string() == "com.apple.finder");
    FRONT_PID.store(pid, Ordering::Release);
    FRONT_DESKTOP.store(finder, Ordering::Release);
}

fn foreground() -> Foreground {
    Foreground {
        window: FRONT_PID.load(Ordering::Acquire) as isize,
        desktop: FRONT_DESKTOP.load(Ordering::Acquire),
    }
}

fn targets() -> Vec<registry::Attached> {
    registry::attached()
        .into_iter()
        .filter(|w| plan::mirrored(w.icons) && (w.input.mouse || w.input.keyboard))
        .collect()
}

fn router_targets(windows: &[registry::Attached]) -> Vec<Target> {
    windows
        .iter()
        .map(|w| Target {
            hwnd: w.hwnd,
            rect: w.rect,
            input: w.input,
        })
        .collect()
}

pub(crate) fn refresh(_mtm: MainThreadMarker) {
    let targets = targets();
    let want_mouse = !targets.is_empty();
    let want_keys = WANT_KEYS.load(Ordering::Acquire)
        && targets.iter().any(|t| t.input.keyboard)
        && ffi::accessibility_trusted();
    MONITORS.with(|monitors| {
        let mut monitors = monitors.borrow_mut();
        set_monitor(&mut monitors.mouse, want_mouse, mouse_mask());
        set_monitor(&mut monitors.keys, want_keys, key_mask());
    });
    queue::on_owner(sync);
}

fn mouse_mask() -> NSEventMask {
    NSEventMask::MouseMoved
        | NSEventMask::LeftMouseDown
        | NSEventMask::LeftMouseUp
        | NSEventMask::LeftMouseDragged
        | NSEventMask::RightMouseDown
        | NSEventMask::RightMouseUp
        | NSEventMask::RightMouseDragged
        | NSEventMask::OtherMouseDown
        | NSEventMask::OtherMouseUp
        | NSEventMask::OtherMouseDragged
        | NSEventMask::ScrollWheel
}

fn key_mask() -> NSEventMask {
    NSEventMask::KeyDown | NSEventMask::KeyUp | NSEventMask::FlagsChanged
}

fn set_monitor(slot: &mut Option<Retained<AnyObject>>, want: bool, mask: NSEventMask) {
    match (slot.is_some(), want) {
        (false, true) => {
            let block = RcBlock::new(|event: NonNull<NSEvent>| {
                queue::guarded(|| {
                    if let Some(mtm) = MainThreadMarker::new() {
                        // SAFETY: AppKit passes a live event for the call.
                        observe(unsafe { event.as_ref() }, mtm);
                    }
                });
            });
            *slot = NSEvent::addGlobalMonitorForEventsMatchingMask_handler(mask, &block);
        }
        (true, false) => {
            if let Some(monitor) = slot.take() {
                // SAFETY: the object came from `addGlobalMonitorForEvents...`.
                unsafe { NSEvent::removeMonitor(&monitor) };
            }
        }
        _ => {}
    }
}

fn observe(event: &NSEvent, mtm: MainThreadMarker) {
    use events::types::*;
    let event_type = event.r#type().0 as u64;
    let button = if matches!(event_type, OTHER_MOUSE_DOWN | OTHER_MOUSE_UP) {
        event.buttonNumber() as i64
    } else {
        0
    };
    let Some(kind) = events::kind(event_type, button) else {
        return;
    };
    let cg = event.CGEvent();
    let (x, y) = match &cg {
        Some(cg) => {
            let point = CGEvent::location(Some(cg));
            (point.x, point.y)
        }
        None => {
            let point = NSEvent::mouseLocation();
            (point.x, screens::primary_height() - point.y)
        }
    };
    let is_mouse = kind.mouse_action().is_some() || kind == Kind::Scroll;
    let field = match (&cg, is_mouse) {
        (Some(cg), true) => {
            CGEvent::integer_value_field(Some(cg), CGEventField::MouseEventWindowUnderMousePointer)
        }
        _ => 0,
    };
    let hit = (field <= 0 && kind.needs_hit_test()).then(|| {
        NSWindow::windowNumberAtPoint_belowWindowWithWindowNumber(NSEvent::mouseLocation(), 0, mtm)
            as i64
    });
    let (delta_x, delta_y, precise) = if kind == Kind::Scroll {
        (
            event.scrollingDeltaX(),
            event.scrollingDeltaY(),
            event.hasPreciseScrollingDeltas(),
        )
    } else {
        (0.0, 0.0, false)
    };
    let keycode = if matches!(kind, Kind::KeyDown | Kind::KeyUp | Kind::Flags) {
        event.keyCode()
    } else {
        0
    };
    // A held key repeats as more key-downs; the router marks them repeats.
    let text = if kind == Kind::KeyDown {
        event.characters().map(|s| s.to_string())
    } else {
        None
    };
    let raw = Raw {
        kind,
        x,
        y,
        field,
        hit,
        flags: event.modifierFlags().0 as u64,
        delta_x,
        delta_y,
        precise,
        keycode,
        text,
        time: queue::now_ms(),
        click_ms: events::millis(NSEvent::doubleClickInterval()),
    };
    queue::on_owner(move || process(raw));
}

fn with_state<R>(f: impl FnOnce(&mut State) -> R) -> R {
    let mut guard = STATE.lock().unwrap_or_else(|e| e.into_inner());
    let state = guard.get_or_insert_with(|| State {
        router: Router::new(),
        held: Held::default(),
        wheel: Wheel::default(),
        layers: HashMap::new(),
        flush_armed: false,
        engaged: false,
    });
    f(state)
}

fn layer(state: &mut State, number: i64) -> Option<i64> {
    if let Some(layer) = state.layers.get(&number) {
        return Some(*layer);
    }
    let layer = scan::layer_of(number)?;
    if state.layers.len() >= LAYER_CACHE {
        state.layers.clear();
    }
    state.layers.insert(number, layer);
    Some(layer)
}

fn process(raw: Raw) {
    let windows = targets();
    let screens = screens::cached().map(|d| d.screens).unwrap_or_default();
    let output = with_state(|state| {
        let mut out = set_targets(state, &windows);
        let foreground = foreground();
        let modifiers = keycode::modifiers(raw.flags);
        match raw.kind {
            Kind::Flags => {
                if let Some((vk, scan)) = keycode::windows_key(raw.keycode) {
                    for down in keycode::flag_transitions(raw.keycode, raw.flags) {
                        out.extend(state.router.key(KeyObservation {
                            vk,
                            scan,
                            down,
                            time: raw.time,
                            text: None,
                            modifier: keycode::modifier_key(raw.keycode),
                            modifiers,
                            foreground,
                        }));
                    }
                }
            }
            Kind::KeyDown | Kind::KeyUp => {
                if let Some((vk, scan)) = keycode::windows_key(raw.keycode) {
                    out.extend(state.router.key(KeyObservation {
                        vk,
                        scan,
                        down: raw.kind == Kind::KeyDown,
                        time: raw.time,
                        text: raw.text.clone(),
                        modifier: None,
                        modifiers,
                        foreground,
                    }));
                }
            }
            Kind::Move | Kind::Drag | Kind::Down(_) | Kind::Up(_) | Kind::Scroll => {
                let ours: Vec<(i64, isize)> = windows.iter().map(|w| (w.number, w.hwnd)).collect();
                let under = windows::under(raw.kind, raw.field, raw.hit, &ours, |number| {
                    layer(state, number)
                });
                if let Some(under) = under {
                    let mirrored: Vec<Mirrored> = windows
                        .iter()
                        .map(|w| Mirrored {
                            hwnd: w.hwnd,
                            frame: w.frame,
                            rect: w.rect,
                            scale: f64::from(w.scale),
                        })
                        .collect();
                    // The window is chosen in points, never by the router's
                    // physical rects (they differ in scale per display).
                    let routed =
                        coords::route(under, raw.x, raw.y, state.held.hwnd(), &mirrored, &screens);
                    let slop = (4.0 * routed.scale).round() as i32;
                    let settings = ClickSettings {
                        time_ms: raw.click_ms,
                        width: slop,
                        height: slop,
                        swapped: false,
                    };
                    let mut actions = Vec::new();
                    match raw.kind.mouse_action() {
                        Some(action) => actions.push(action),
                        None => {
                            let (x, y) = state.wheel.feed(raw.delta_x, raw.delta_y, raw.precise);
                            if y != 0 {
                                actions.push(MouseAction::Wheel(y));
                            }
                            if x != 0 {
                                actions.push(MouseAction::HorizontalWheel(x));
                            }
                        }
                    }
                    for action in actions {
                        let events = state.router.mouse(&MouseObservation {
                            point: routed.point,
                            time: raw.time,
                            action,
                            under: routed.under,
                            foreground,
                            modifiers,
                            settings,
                        });
                        state.held.note(&events);
                        out.extend(events);
                    }
                }
            }
        }
        arm_flush(state, raw.time);
        note_engaged(state);
        out
    });
    send(output);
}

fn set_targets(state: &mut State, windows: &[registry::Attached]) -> crate::input::Output {
    let out = state.router.set_targets(router_targets(windows));
    state
        .held
        .keep(|hwnd| windows.iter().any(|w| w.hwnd == hwnd && w.input.mouse));
    out
}

fn send(output: crate::input::Output) {
    for (hwnd, event) in output {
        registry::send(Event::Input { hwnd, event });
    }
}

fn sync() {
    let windows = targets();
    let output = with_state(|state| {
        let out = set_targets(state, &windows);
        if windows.is_empty() {
            state.wheel.reset();
            state.layers.clear();
        }
        note_engaged(state);
        out
    });
    send(output);
}

fn note_engaged(state: &mut State) {
    let engaged = state.router.engaged().is_some();
    if engaged != state.engaged {
        state.engaged = engaged;
        WANT_KEYS.store(engaged, Ordering::Release);
        queue::on_main(refresh_keys);
    }
}

fn refresh_keys(_mtm: MainThreadMarker) {
    let want = WANT_KEYS.load(Ordering::Acquire)
        && targets().iter().any(|t| t.input.keyboard)
        && ffi::accessibility_trusted();
    MONITORS.with(|monitors| set_monitor(&mut monitors.borrow_mut().keys, want, key_mask()));
}

fn arm_flush(state: &mut State, now: u32) {
    if state.flush_armed {
        return;
    }
    if let Some(due) = state.router.next_flush(now) {
        state.flush_armed = true;
        queue::on_owner_after(Duration::from_millis(u64::from(due.max(1))), flush);
    }
}

fn flush() {
    let output = with_state(|state| {
        state.flush_armed = false;
        let now = queue::now_ms();
        let out = state.router.flush(now);
        arm_flush(state, now);
        out
    });
    send(output);
}
