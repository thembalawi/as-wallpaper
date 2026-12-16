//! The window list and per-monitor visibility, on the library queue.
//!
//! Every second the library queue reads the on-screen window list
//! (`CGWindowListCopyWindowInfo`), turns it into facts with Phosphene's
//! rules (`../windows.rs`), decides with `crate::visibility` and emits
//! `Event::Visibility` for monitors whose state changed. The same list says
//! whether Finder draws the desktop; a change while a window is attached is
//! sent to the main thread as a reconcile. Every second tick also asks the
//! main thread to check the attached windows (the reconcile model: check,
//! repair only what failed). Space changes and app activation scan at once.
//!
//! Session facts: LOCKED from the `com.apple.screenIsLocked` and
//! `com.apple.screenIsUnlocked` distributed notifications (first value from
//! `CGSessionCopyCurrentDictionary`), DISPLAY_OFF from the workspace's
//! screens-did-sleep and screens-did-wake notifications, ON_BATTERY from
//! IOKit's power sources (every fifth tick), BATTERY_SAVER from Low Power
//! Mode; REMOTE_SESSION is never set.
//!
//! What the code relies on:
//! - The layer, bounds, process id, process name and alpha of other apps'
//!   windows need no Screen Recording permission (Apple documents only the
//!   window name as protected).
//! - Finder's desktop icon window is listed at `kCGDesktopIconWindowLevel`
//!   with the process name "Finder" exactly when Finder draws the desktop.
//! - `CGSessionCopyCurrentDictionary` carries `CGSSessionScreenIsLocked`
//!   while the screen is locked (an undocumented key).
//! - `NSRunningApplication` answers from any thread.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicU8, Ordering};
use std::sync::Mutex;
use std::time::Duration;

use objc2::rc::{autoreleasepool, Retained};
use objc2::runtime::AnyObject;
use objc2::{msg_send, ClassType};
use objc2_app_kit::{NSApplicationActivationPolicy, NSRunningApplication};
use objc2_core_foundation::{CFArray, CFRetained, CFString};
use objc2_core_graphics::{
    kCGWindowAlpha, kCGWindowBounds, kCGWindowLayer, kCGWindowNumber, kCGWindowOwnerName,
    kCGWindowOwnerPID, CGSessionCopyCurrentDictionary, CGWindowListCopyWindowInfo,
    CGWindowListOption,
};
use objc2_foundation::{NSArray, NSDictionary, NSNumber, NSProcessInfo, NSString};

use super::{ffi, queue, registry, screens};
use crate::macos::coords::RectF;
use crate::macos::plan;
use crate::macos::windows::{self, ListedWindow};
use crate::visibility::{self, SessionFacts};
use crate::{Cause, Event, Icons, MonitorVisibility};

const TICK: Duration = Duration::from_secs(1);

static STARTED: AtomicBool = AtomicBool::new(false);
static TICKS: AtomicU64 = AtomicU64::new(0);
static LOCKED: AtomicBool = AtomicBool::new(false);
static DISPLAY_ON: AtomicBool = AtomicBool::new(true);
static BATTERY: AtomicBool = AtomicBool::new(false);
static ICONS: AtomicU8 = AtomicU8::new(plan::ICONS_UNKNOWN);
static LAST: Mutex<Vec<MonitorVisibility>> = Mutex::new(Vec::new());

fn key(name: &CFString) -> &NSString {
    // SAFETY: CFString and NSString are toll-free bridged.
    unsafe { &*(name as *const CFString).cast::<NSString>() }
}

fn number(dict: &NSDictionary, name: &NSString) -> Option<Retained<NSNumber>> {
    let key: &AnyObject = name.as_ref();
    dict.objectForKey(key)?.downcast::<NSNumber>().ok()
}

fn bounds(dict: &NSDictionary) -> Option<RectF> {
    // SAFETY: an extern static of CoreGraphics, valid for the process.
    let key: &AnyObject = key(unsafe { kCGWindowBounds }).as_ref();
    let value = dict.objectForKey(key)?.downcast::<NSDictionary>().ok()?;
    let field = |name: &str| number(&value, &NSString::from_str(name)).map(|n| n.doubleValue());
    Some(RectF::new(
        field("X")?,
        field("Y")?,
        field("Width")?,
        field("Height")?,
    ))
}

fn entry(dict: &NSDictionary) -> Option<ListedWindow> {
    // SAFETY: extern statics of CoreGraphics, valid for the process.
    let (number_key, layer_key, pid_key, alpha_key, owner_key) = unsafe {
        (
            key(kCGWindowNumber),
            key(kCGWindowLayer),
            key(kCGWindowOwnerPID),
            key(kCGWindowAlpha),
            key(kCGWindowOwnerName),
        )
    };
    let owner_key: &AnyObject = owner_key.as_ref();
    let owner = dict
        .objectForKey(owner_key)
        .and_then(|value| value.downcast::<NSString>().ok())
        .map(|name| name.to_string())
        .unwrap_or_default();
    Some(ListedWindow {
        number: number(dict, number_key)?.integerValue() as i64,
        layer: number(dict, layer_key)?.integerValue() as i64,
        bounds: bounds(dict)?,
        pid: number(dict, pid_key).map(|n| n.intValue()).unwrap_or(0),
        alpha: number(dict, alpha_key)
            .map(|n| n.doubleValue())
            .unwrap_or(1.0),
        owner,
    })
}

fn parse(list: Option<CFRetained<CFArray>>) -> Vec<ListedWindow> {
    let Some(list) = list else {
        return Vec::new();
    };
    // SAFETY: CFArray and NSArray are toll-free bridged; the array lives
    // until `list` drops at the end of this function.
    let array: &NSArray = unsafe { &*CFRetained::as_ptr(&list).as_ptr().cast::<NSArray>() };
    array
        .iter()
        .filter_map(|item| {
            let dict = item.downcast::<NSDictionary>().ok()?;
            entry(&dict)
        })
        .collect()
}

/// The on-screen windows, front to back, desktop elements included. Any
/// thread: the dictionary lookups run in their own autorelease pool.
pub(crate) fn list() -> Vec<ListedWindow> {
    autoreleasepool(|_| {
        parse(CGWindowListCopyWindowInfo(
            CGWindowListOption::OptionOnScreenOnly,
            0,
        ))
    })
}

pub(crate) fn layer_of(number: i64) -> Option<i64> {
    let id = u32::try_from(number).ok()?;
    autoreleasepool(|_| {
        parse(CGWindowListCopyWindowInfo(
            CGWindowListOption::OptionIncludingWindow,
            id,
        ))
        .first()
        .map(|window| window.layer)
    })
}

fn store_icons(icons: Icons) -> Icons {
    let previous = ICONS.swap(plan::icons_code(icons), Ordering::AcqRel);
    plan::icons_from_code(previous).unwrap_or(icons)
}

/// Where the icons are now, read from the window list. Read-only: only
/// [`scan`] stores the value (and the tick forgets it while nothing is
/// attached), so a change is noticed there, and the attached windows
/// reconciled, whoever asked first.
pub(crate) fn icons_now() -> Icons {
    plan::icons(windows::finder_desktop(&list()))
}

pub(crate) fn icons() -> Icons {
    plan::icons_from_code(ICONS.load(Ordering::Acquire)).unwrap_or_else(icons_now)
}

pub(crate) fn set_locked(locked: bool) {
    LOCKED.store(locked, Ordering::Release);
    nudge();
}

pub(crate) fn set_display_on(on: bool) {
    DISPLAY_ON.store(on, Ordering::Release);
    nudge();
}

fn session_locked() -> bool {
    let Some(dict) = CGSessionCopyCurrentDictionary() else {
        return false;
    };
    // SAFETY: CFDictionary and NSDictionary are toll-free bridged; the
    // dictionary lives until `dict` drops.
    let ns: &NSDictionary = unsafe { &*CFRetained::as_ptr(&dict).as_ptr().cast::<NSDictionary>() };
    number(ns, &NSString::from_str("CGSSessionScreenIsLocked"))
        .map(|n| n.boolValue())
        .unwrap_or(false)
}

pub(crate) fn current() -> Vec<MonitorVisibility> {
    LAST.lock().unwrap_or_else(|e| e.into_inner()).clone()
}

pub(crate) fn start() {
    if STARTED.swap(true, Ordering::AcqRel) {
        return;
    }
    LOCKED.store(session_locked(), Ordering::Release);
    BATTERY.store(ffi::on_battery(), Ordering::Release);
    queue::on_owner(tick);
}

/// One tick on the library queue, in its own autorelease pool: a dispatch
/// worker thread drains its pool only when it goes idle.
fn tick() {
    autoreleasepool(|_| tick_once());
    queue::on_owner_after(TICK, tick);
}

fn tick_once() {
    let count = TICKS.fetch_add(1, Ordering::AcqRel);
    if count.is_multiple_of(5) {
        BATTERY.store(ffi::on_battery(), Ordering::Release);
    }
    if registry::any_attached() {
        scan();
        if !count.is_multiple_of(2) {
            queue::on_main(|mtm| super::window::reconcile_all(Cause::Verification, mtm));
        }
    } else {
        // No scan runs while nothing is attached, so the stored icons would
        // go stale: forget them, and [`icons`] reads live until the first
        // scan after the next attach.
        ICONS.store(plan::ICONS_UNKNOWN, Ordering::Release);
        let mut last = LAST.lock().unwrap_or_else(|e| e.into_inner());
        last.clear();
    }
}

pub(crate) fn nudge() {
    queue::on_owner(|| {
        if registry::any_attached() {
            scan();
        }
    });
}

/// `-[NSRunningApplication processIdentifier]`. Sent directly: the
/// binding needs objc2-app-kit's `libc` feature, which adds a crate.
pub(crate) fn pid_of(app: &NSRunningApplication) -> i32 {
    // SAFETY: the selector exists on every NSRunningApplication and returns
    // `pid_t`, an `i32` on Apple platforms.
    unsafe { msg_send![app, processIdentifier] }
}

fn app_of(pid: i32) -> Option<Retained<NSRunningApplication>> {
    // SAFETY: the class method takes `pid_t` and returns an autoreleased
    // application or nil.
    unsafe {
        msg_send![
            NSRunningApplication::class(),
            runningApplicationWithProcessIdentifier: pid
        ]
    }
}

fn regular(pid: i32, cache: &mut HashMap<i32, bool>) -> bool {
    *cache.entry(pid).or_insert_with(|| {
        app_of(pid).is_some_and(|app| {
            app.activationPolicy() == NSApplicationActivationPolicy::Regular && !app.isHidden()
        })
    })
}

/// One scan: icons, then visibility. Runs on the library queue, in its own
/// autorelease pool (the running-application lookups are autoreleased).
fn scan() {
    autoreleasepool(|_| scan_once());
}

fn scan_once() {
    let windows = list();

    let icons = plan::icons(windows::finder_desktop(&windows));
    if store_icons(icons) != icons {
        queue::on_main(|mtm| super::window::reconcile_all(Cause::Verification, mtm));
    }

    let Some(displays) = screens::cached() else {
        return;
    };
    let mut cache = HashMap::new();
    let host = std::process::id();
    let facts = windows::scan(&windows, &displays.screens, host, |pid| {
        regular(pid, &mut cache)
    });
    let session = SessionFacts {
        fullscreen: facts.fullscreen,
        foreground_monitor: facts.foreground_monitor,
        locked: LOCKED.load(Ordering::Acquire),
        display_on: DISPLAY_ON.load(Ordering::Acquire),
        on_battery: BATTERY.load(Ordering::Acquire),
        battery_saver: NSProcessInfo::processInfo().isLowPowerModeEnabled(),
        remote: false,
    };
    let areas = windows::areas(&displays.screens);
    let reasons = visibility::decide(&areas, &facts.facts, &session, host);
    let attached: Vec<_> = registry::attached()
        .iter()
        .map(|window| (window.hwnd, window.frame.rounded()))
        .collect();
    let next = visibility::build(&areas, &reasons, &attached);
    let changes = {
        let mut last = LAST.lock().unwrap_or_else(|e| e.into_inner());
        let changes = visibility::changes(&last, &next);
        *last = next;
        changes
    };
    for entry in changes {
        registry::send(Event::Visibility(entry));
    }
}
