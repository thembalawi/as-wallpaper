//! `NSWindow` work: resolving the host's handle, attach, detach, levels and
//! the reconcile that checks attached windows and repairs only what failed.
//! Main thread only: every function takes a `MainThreadMarker`.
//!
//! What the code relies on:
//! - `kCGDesktopWindowLevel` with `canJoinAllSpaces | stationary |
//!   ignoresCycle` keeps a window below Finder's icons, above the Dock's
//!   per-Space wallpaper windows (macOS 26, phonto #37), on every Space and
//!   through Mission Control and Show Desktop, on macOS 14 to 27.
//! - A borderless style mask (0) lets the frame cover the whole display,
//!   menu bar area included, where a resizable style is clamped below the
//!   menu bar (wallrus).
//! - Electron's native handle is the window's content view and Tauri's is
//!   the `NSWindow`; both windows are in `NSApp.windows`, hidden or not,
//!   until they close.
//! - `NSWindowWillCloseNotification` reaches the observer before the window
//!   is freed, so a closed window is forgotten before its pointer dangles.
//!   A handle that is neither listed in `NSApp.windows` nor the content view
//!   of a listed window is dereferenced for its class check: a dangling
//!   pointer there is undefined behaviour, as with any raw handle.
//! - Restoring the style mask before the frame gives back the window's own
//!   frame; tao and Electron accept the restored values.
//! - Hosts that rewrite level or behavior later (tao's always-on-top and
//!   all-workspaces setters, Electron's `addChildWindow`) are caught by the
//!   periodic check within two seconds. A repair the host undoes every time
//!   is reported three times, then repeated silently and shown in the
//!   desktop dump.
//! - `windowNumber` is a valid window-server number only once the window
//!   has been ordered in: attach reads it after `orderFrontRegardless`.
//! - Removing the will-close observer from inside its own block (the
//!   window is forgotten as it closes) is safe with `NSNotificationCenter`.
//! - On the native keyboard path (no Finder desktop) a borderless window
//!   becomes key only if the host's `NSWindow` subclass returns true from
//!   `canBecomeKeyWindow` (tao's and Electron's do, by their sources); a
//!   plain borderless `NSWindow` cannot become key, so it gets no keys.
//! - After Finder restarts, its transparent background window at the
//!   desktop level may be ordered in front of an attached window at the
//!   same level; being transparent it should not hide the wallpaper, and
//!   nothing here reorders for it.
//! - A window in full screen is refused (as a minimised one is), and the
//!   full-screen style bit is never written back on detach: only AppKit's
//!   full-screen transition may set or clear it.

use std::cell::RefCell;
use std::collections::HashMap;
use std::ptr::NonNull;

use block2::RcBlock;
use objc2::rc::Retained;
use objc2::runtime::{AnyObject, ProtocolObject};
use objc2::{MainThreadMarker, Message};
use objc2_app_kit::{
    NSApplication, NSView, NSWindow, NSWindowCollectionBehavior, NSWindowStyleMask,
    NSWindowWillCloseNotification,
};
use objc2_foundation::{
    NSNotification, NSNotificationCenter, NSObjectProtocol, NSPoint, NSRect, NSSize,
};

use super::registry::{self, Entry};
use super::{input, queue, scan, screens};
use crate::macos::coords::{self, flip, RectF};
use crate::macos::plan::{self, Look};
use crate::{AttachOptions, Attached, Cause, DesktopMode, Error, Event, Level, Placement, Result};

thread_local! {
    static CLOSE: RefCell<HashMap<isize, Retained<ProtocolObject<dyn NSObjectProtocol>>>> =
        RefCell::new(HashMap::new());
}

fn rect(value: NSRect) -> RectF {
    RectF::new(
        value.origin.x,
        value.origin.y,
        value.size.width,
        value.size.height,
    )
}

fn ns_rect(value: RectF) -> NSRect {
    NSRect::new(
        NSPoint::new(value.x, value.y),
        NSSize::new(value.width, value.height),
    )
}

fn pointer<T: ?Sized>(object: &T) -> isize {
    object as *const T as *const () as isize
}

/// The `NSWindow` behind a host handle, and whether it is listed in
/// `NSApp.windows`. The handle is compared with every listed window and its
/// content view first, without touching the pointer; only an unlisted
/// handle is dereferenced, for its class check.
pub(crate) fn resolve(hwnd: isize, mtm: MainThreadMarker) -> Result<(Retained<NSWindow>, bool)> {
    if hwnd == 0 || hwnd % std::mem::align_of::<usize>() as isize != 0 {
        return Err(Error::InvalidWindow);
    }
    let app = NSApplication::sharedApplication(mtm);
    for window in app.windows().iter() {
        if pointer(&*window) == hwnd {
            return Ok((window, true));
        }
        if window
            .contentView()
            .is_some_and(|view| pointer(&*view) == hwnd)
        {
            return Ok((window, true));
        }
    }
    // SAFETY: the host promises a live NSWindow or NSView; the class check
    // below rejects any other live object.
    let object = unsafe { &*(hwnd as *const AnyObject) };
    if let Some(window) = object.downcast_ref::<NSWindow>() {
        return Ok((window.retain(), false));
    }
    if let Some(view) = object.downcast_ref::<NSView>() {
        return view
            .window()
            .map(|window| {
                let listed = app
                    .windows()
                    .iter()
                    .any(|w| pointer(&*w) == pointer(&*window));
                (window, listed)
            })
            .ok_or(Error::InvalidWindow);
    }
    Err(Error::InvalidWindow)
}

fn live(entry: &Entry, mtm: MainThreadMarker) -> Option<Retained<NSWindow>> {
    if entry.listed {
        let app = NSApplication::sharedApplication(mtm);
        return app
            .windows()
            .iter()
            .find(|window| pointer(&**window) == entry.window);
    }
    // SAFETY: an unlisted window is forgotten when it closes (the
    // will-close observer), so the pointer is live while its entry exists.
    unsafe { Retained::retain(entry.window as *mut NSWindow) }
}

fn read_look(window: &NSWindow) -> Look {
    Look {
        level: window.level() as i64,
        behavior: window.collectionBehavior().0 as u64,
        ignores_mouse: window.ignoresMouseEvents(),
        style: window.styleMask().0 as u64,
        shadow: window.hasShadow(),
        frame: rect(window.frame()),
    }
}

/// Sets the properties `repairs` names (all of them for `None`). The style
/// goes first: changing it moves the frame.
fn apply_look(window: &NSWindow, look: &Look, repairs: Option<&plan::Repairs>) {
    let all = plan::Repairs {
        level: true,
        behavior: true,
        mouse: true,
        style: true,
        shadow: true,
        frame: true,
    };
    let repairs = repairs.copied().unwrap_or(all);
    if repairs.style {
        window.setStyleMask(NSWindowStyleMask(look.style as usize));
    }
    if repairs.frame || repairs.style {
        window.setFrame_display(ns_rect(look.frame), true);
    }
    if repairs.level {
        window.setLevel(look.level as isize);
    }
    if repairs.behavior {
        window.setCollectionBehavior(NSWindowCollectionBehavior(look.behavior as usize));
    }
    if repairs.mouse {
        window.setIgnoresMouseEvents(look.ignores_mouse);
    }
    if repairs.shadow {
        window.setHasShadow(look.shadow);
    }
}

fn watch_close(hwnd: isize, window: &NSWindow) {
    let block = RcBlock::new(move |_: NonNull<NSNotification>| {
        queue::guarded(|| closed(hwnd));
    });
    let center = NSNotificationCenter::defaultCenter();
    let object: &AnyObject = window.as_ref();
    // SAFETY: the name is AppKit's constant; the block ignores the
    // notification and runs on the posting thread, the main thread.
    let token = unsafe {
        center.addObserverForName_object_queue_usingBlock(
            Some(NSWindowWillCloseNotification),
            Some(object),
            None,
            &block,
        )
    };
    CLOSE.with(|close| {
        if let Some(old) = close.borrow_mut().insert(hwnd, token) {
            remove_observer(&old);
        }
    });
}

fn remove_observer(token: &ProtocolObject<dyn NSObjectProtocol>) {
    let object: &AnyObject = token.as_ref();
    // SAFETY: the token came from `addObserverForName:...` on this center.
    unsafe { NSNotificationCenter::defaultCenter().removeObserver(object) };
}

fn unwatch(hwnd: isize) {
    if let Some(token) = CLOSE.with(|close| close.borrow_mut().remove(&hwnd)) {
        remove_observer(&token);
    }
}

fn closed(hwnd: isize) {
    if let Some(mtm) = MainThreadMarker::new() {
        gone(hwnd, mtm);
    }
}

fn gone(hwnd: isize, mtm: MainThreadMarker) {
    unwatch(hwnd);
    if let Some(entry) = registry::remove(hwnd) {
        if entry.state.attached {
            input::refresh(mtm);
            registry::emit(Event::Detached { hwnd });
        }
    }
}

fn info(entry: &Entry) -> Attached {
    Attached {
        mode: DesktopMode::DesktopLevel,
        rect: entry.state.rect,
        scale: entry.state.scale,
        monitor: entry.state.monitor.clone(),
        pending: false,
        icons: entry.state.icons,
    }
}

pub(crate) fn attach(
    hwnd: isize,
    options: AttachOptions,
    mtm: MainThreadMarker,
) -> Result<Attached> {
    let displays = screens::refresh(mtm);
    if let Some(entry) = registry::get(hwnd).filter(|e| e.state.attached) {
        coords::target(
            &options.placement,
            &displays.screens,
            entry.keep,
            displays.separate_spaces,
        )?;
        registry::update(hwnd, |e| {
            e.state.placement = options.placement;
            e.state.input = options.input;
        });
        reconcile_one(hwnd, None, &displays, mtm);
        input::refresh(mtm);
        let entry = registry::get(hwnd).ok_or(Error::NotAttached)?;
        return Ok(info(&entry));
    }

    let (window, listed) = resolve(hwnd, mtm)?;
    if window.isMiniaturized() {
        return Err(Error::InvalidArgument(
            "the window is minimised: restore it before attaching",
        ));
    }
    if plan::full_screen(window.styleMask().0 as u64) {
        return Err(Error::InvalidArgument(
            "the window is in full screen: leave full screen before attaching",
        ));
    }
    let original = read_look(&window);
    let height = displays.primary_height;
    let keep = flip(rect(window.contentRectForFrameRect(window.frame())), height);
    let target = coords::target(
        &options.placement,
        &displays.screens,
        keep,
        displays.separate_spaces,
    )?;
    let icons = scan::icons_now();
    let look = plan::attached(icons, options.input, flip(target, height));
    apply_look(&window, &look, None);
    window.orderFrontRegardless();

    let (rect, scale, monitor) = coords::placed(&displays.screens, target);
    let previous = registry::get(hwnd);
    let mut entry = Entry::new(pointer(&*window), listed, window.windowNumber() as i64);
    if let Some(previous) = &previous {
        entry.state.level = previous.state.level;
        entry.pin_original = previous.pin_original;
    }
    entry.state.attached = true;
    entry.state.placement = options.placement;
    entry.state.input = options.input;
    entry.state.rect = rect;
    entry.state.scale = scale;
    entry.state.monitor = monitor;
    entry.state.icons = icons;
    entry.original = Some(original);
    entry.keep = keep;
    entry.frame = target;
    let attached = info(&entry);
    registry::insert(hwnd, entry);
    watch_close(hwnd, &window);
    input::refresh(mtm);
    registry::emit(Event::Attached {
        hwnd,
        info: attached.clone(),
    });
    Ok(attached)
}

fn set_stance(window: &NSWindow, (level, behavior): plan::Stance) {
    window.setLevel(level as isize);
    window.setCollectionBehavior(NSWindowCollectionBehavior(behavior as usize));
}

pub(crate) fn detach(hwnd: isize, mtm: MainThreadMarker) -> Result<()> {
    let entry = registry::get(hwnd)
        .filter(|e| e.state.attached)
        .ok_or(Error::NotAttached)?;
    unwatch(hwnd);
    let window = live(&entry, mtm);
    if let (Some(window), Some(original)) = (&window, entry.original) {
        apply_look(window, &plan::restored(&original), None);
    }
    let after = plan::after_detach(
        entry.original.map(|o| (o.level, o.behavior)),
        entry.pin_original,
        entry.state.level == Level::Pinned,
    );
    if let (Some(window), Some(stance)) = (&window, after.stance) {
        set_stance(window, stance);
    }
    if let Some(before) = after.pin_original {
        if let Some(window) = &window {
            watch_close(hwnd, window);
        }
        registry::update(hwnd, |e| {
            e.state.attached = false;
            e.original = None;
            e.pin_original = Some(before);
        });
    } else {
        registry::remove(hwnd);
    }
    input::refresh(mtm);
    registry::emit(Event::Detached { hwnd });
    Ok(())
}

pub(crate) fn set_level(hwnd: isize, level: Level, mtm: MainThreadMarker) -> Result<()> {
    match level {
        Level::Desktop => Err(Error::Unsupported("Level::Desktop is not implemented yet")),
        Level::Pinned => {
            let existing = registry::get(hwnd);
            if let Some(entry) = &existing {
                if entry.state.attached || entry.state.level == Level::Pinned {
                    registry::update(hwnd, |e| e.state.level = Level::Pinned);
                    return Ok(());
                }
            }
            let (window, listed) = resolve(hwnd, mtm)?;
            let before = (window.level() as i64, window.collectionBehavior().0 as u64);
            set_stance(&window, plan::pinned_stance(before));
            let displays = screens::refresh(mtm);
            let frame = flip(rect(window.frame()), displays.primary_height);
            let (rect, scale, monitor) = coords::placed(&displays.screens, frame);
            let mut entry = Entry::new(pointer(&*window), listed, window.windowNumber() as i64);
            entry.state.level = Level::Pinned;
            entry.state.rect = rect;
            entry.state.scale = scale;
            entry.state.monitor = monitor;
            entry.state.icons = scan::icons();
            entry.pin_original = Some(before);
            registry::insert(hwnd, entry);
            watch_close(hwnd, &window);
            Ok(())
        }
        Level::Normal => {
            let Some(entry) = registry::get(hwnd) else {
                return Ok(());
            };
            if entry.state.attached {
                registry::update(hwnd, |e| e.state.level = Level::Normal);
                return Ok(());
            }
            if let (Some(window), Some(before)) = (live(&entry, mtm), entry.pin_original) {
                set_stance(&window, before);
            }
            unwatch(hwnd);
            registry::remove(hwnd);
            Ok(())
        }
    }
}

/// Checks one attached window against what it should be, repairs what
/// failed and reports it. `displays` is the current display list. `cause`
/// is `None` when the window is brought to a placement or input the host
/// just asked for: that is not a repair, so only a change of icons sends
/// [`Event::Reattached`].
fn reconcile_one(
    hwnd: isize,
    cause: Option<Cause>,
    displays: &screens::Displays,
    mtm: MainThreadMarker,
) {
    let Some(entry) = registry::get(hwnd).filter(|e| e.state.attached) else {
        return;
    };
    let Some(window) = live(&entry, mtm) else {
        gone(hwnd, mtm);
        return;
    };
    let target = coords::target(
        &entry.state.placement,
        &displays.screens,
        entry.keep,
        displays.separate_spaces,
    )
    .unwrap_or(entry.frame);
    let icons = scan::icons();
    let expected = plan::attached(
        icons,
        entry.state.input,
        flip(target, displays.primary_height),
    );
    let repairs = plan::repairs(&read_look(&window), &expected);
    if repairs.any() {
        apply_look(&window, &expected, Some(&repairs));
        if repairs.look() {
            window.orderFrontRegardless();
        }
    }
    let (rect, scale, monitor) = coords::placed(&displays.screens, target);
    let placed_changed =
        rect != entry.state.rect || scale != entry.state.scale || monitor != entry.state.monitor;
    let icons_changed = icons != entry.state.icons;
    // Only a check counts toward a streak; bringing the window to what the
    // host just asked for is not a repair and starts over.
    let streak = match cause {
        Some(_) => plan::streak(entry.streak, &repairs),
        None => None,
    };
    registry::update(hwnd, |e| {
        e.frame = target;
        e.state.rect = rect;
        e.state.scale = scale;
        e.state.monitor = monitor.clone();
        e.state.icons = icons;
        e.streak = streak;
    });
    // The repair is still made past the streak's limit, only not reported.
    let silenced = streak.is_some_and(|s| s.silenced());
    let repairs = if cause.is_some() && !silenced {
        repairs
    } else {
        plan::Repairs::default()
    };
    let outcome = plan::outcome(&repairs, icons_changed, placed_changed);
    if outcome.reattached {
        registry::emit(Event::Reattached {
            hwnd,
            cause: cause.unwrap_or(Cause::Verification),
        });
    }
    if outcome.geometry {
        registry::emit(Event::Geometry {
            hwnd,
            rect,
            scale,
            monitor,
        });
    }
}

pub(crate) fn reconcile_all(cause: Cause, mtm: MainThreadMarker) {
    let hwnds: Vec<isize> = registry::entries()
        .into_iter()
        .filter(|(_, e)| e.state.attached)
        .map(|(hwnd, _)| hwnd)
        .collect();
    if hwnds.is_empty() {
        return;
    }
    let displays = screens::refresh(mtm);
    for hwnd in hwnds {
        reconcile_one(hwnd, Some(cause), &displays, mtm);
    }
    input::refresh(mtm);
}

pub(crate) fn apply(hwnd: isize, mtm: MainThreadMarker) {
    let displays = screens::refresh(mtm);
    reconcile_one(hwnd, None, &displays, mtm);
    input::refresh(mtm);
}

pub(crate) fn check_placement(entry: &Entry, placement: &Placement) -> Result<()> {
    let displays = screens::cached().ok_or(Error::NotInitialized)?;
    coords::target(
        placement,
        &displays.screens,
        entry.keep,
        displays.separate_spaces,
    )
    .map(|_| ())
}
