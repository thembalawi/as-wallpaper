//! System notifications the module listens to, registered once on the main
//! thread and delivered there (the main operation queue):
//!
//! - display parameters changed: refresh the displays and reconcile with
//!   `DisplayChanged`, debounced by 300 ms (a reconfiguration sends a burst);
//! - wake: reconcile with `Resumed` after a second, once displays settle;
//! - screens did sleep or wake: the DISPLAY_OFF reason;
//! - active Space changed: reconcile with `Verification` and scan;
//! - an application was activated: the frontmost application for keyboard
//!   engagement, and a scan;
//! - screen locked or unlocked (distributed): the LOCKED reason, and a
//!   reconcile with `Unlocked`.
//!
//! What the code relies on:
//! - `com.apple.screenIsLocked` and `com.apple.screenIsUnlocked` are posted on
//!   the distributed center on every lock and unlock (undocumented, used by
//!   Plash and others).
//! - Observers on the main operation queue run on the main thread, also for
//!   distributed notifications.
//! - Space-change ordering: a reconcile right on the notification sees the new
//!   Space's state (three projects hit ordering bugs here; the periodic check
//!   repairs what this one misses).

use std::cell::RefCell;
use std::ptr::NonNull;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use block2::RcBlock;
use objc2::rc::Retained;
use objc2::runtime::ProtocolObject;
use objc2::MainThreadMarker;
use objc2_app_kit::{
    NSApplicationDidChangeScreenParametersNotification, NSWorkspace,
    NSWorkspaceActiveSpaceDidChangeNotification, NSWorkspaceDidActivateApplicationNotification,
    NSWorkspaceDidWakeNotification, NSWorkspaceScreensDidSleepNotification,
    NSWorkspaceScreensDidWakeNotification,
};
use objc2_foundation::{
    NSDistributedNotificationCenter, NSNotification, NSNotificationCenter, NSNotificationName,
    NSObjectProtocol, NSOperationQueue, NSString,
};

use super::{input, queue, scan, screens, window};
use crate::Cause;

const DEBOUNCE: Duration = Duration::from_millis(300);
const WAKE_SETTLE: Duration = Duration::from_secs(1);

thread_local! {
    static TOKENS: RefCell<Vec<Retained<ProtocolObject<dyn NSObjectProtocol>>>> =
        const { RefCell::new(Vec::new()) };
}

static SCREEN_CHANGES: AtomicU64 = AtomicU64::new(0);

fn observe(
    center: &NSNotificationCenter,
    name: &NSNotificationName,
    handler: impl Fn(MainThreadMarker) + 'static,
) {
    let block = RcBlock::new(move |_: NonNull<NSNotification>| {
        queue::guarded(|| {
            if let Some(mtm) = MainThreadMarker::new() {
                handler(mtm);
            }
        });
    });
    let main = NSOperationQueue::mainQueue();
    // SAFETY: the block takes the notification and only reads state.
    let token = unsafe {
        center.addObserverForName_object_queue_usingBlock(Some(name), None, Some(&main), &block)
    };
    TOKENS.with(|tokens| tokens.borrow_mut().push(token));
}

fn screens_changed(_mtm: MainThreadMarker) {
    let change = SCREEN_CHANGES.fetch_add(1, Ordering::AcqRel) + 1;
    queue::on_main_after(DEBOUNCE, move |mtm| {
        if SCREEN_CHANGES.load(Ordering::Acquire) == change {
            screens::refresh(mtm);
            window::reconcile_all(Cause::DisplayChanged, mtm);
            scan::nudge();
        }
    });
}

fn woke(_mtm: MainThreadMarker) {
    queue::on_main_after(WAKE_SETTLE, |mtm| {
        screens::refresh(mtm);
        window::reconcile_all(Cause::Resumed, mtm);
        scan::nudge();
    });
}

fn space_changed(mtm: MainThreadMarker) {
    window::reconcile_all(Cause::Verification, mtm);
    scan::nudge();
}

fn activated(_mtm: MainThreadMarker) {
    input::note_front();
    scan::nudge();
}

pub(crate) fn install(_mtm: MainThreadMarker) {
    let default = NSNotificationCenter::defaultCenter();
    let workspace = NSWorkspace::sharedWorkspace().notificationCenter();
    // SAFETY: AppKit's notification name constants, valid for the process.
    unsafe {
        observe(
            &default,
            NSApplicationDidChangeScreenParametersNotification,
            screens_changed,
        );
        observe(&workspace, NSWorkspaceDidWakeNotification, woke);
        observe(&workspace, NSWorkspaceScreensDidSleepNotification, |_| {
            scan::set_display_on(false)
        });
        observe(&workspace, NSWorkspaceScreensDidWakeNotification, |_| {
            scan::set_display_on(true)
        });
        observe(
            &workspace,
            NSWorkspaceActiveSpaceDidChangeNotification,
            space_changed,
        );
        observe(
            &workspace,
            NSWorkspaceDidActivateApplicationNotification,
            activated,
        );
    }
    let distributed = NSDistributedNotificationCenter::defaultCenter();
    observe(
        &distributed,
        &NSString::from_str("com.apple.screenIsLocked"),
        |_| scan::set_locked(true),
    );
    observe(
        &distributed,
        &NSString::from_str("com.apple.screenIsUnlocked"),
        |mtm| {
            scan::set_locked(false);
            window::reconcile_all(Cause::Unlocked, mtm);
        },
    );
}
