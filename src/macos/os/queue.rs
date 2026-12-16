//! The two lanes the module runs on: the main queue, where every `NSWindow`,
//! `NSScreen` and event monitor call happens, and the library queue, a serial
//! background queue that scans, routes input and calls the host's sink and
//! never touches an `NSWindow`. Work is always posted asynchronously; no
//! function here waits for another lane.
//!
//! Panics: no path of this module panics by design (no `unwrap` or `expect`
//! outside tests, indexes bounded by construction, poisoned locks recovered,
//! no wrapper that panics on a NULL the system may return), and none relies on
//! a panic being caught: hosts may build with `panic = "abort"`, where a panic
//! ends the process before any catch. [`guarded`] is only a net for a bug, or
//! a panicking host sink, under `panic = "unwind"`: it keeps the unwind out of
//! libdispatch, whose trampolines in dispatch2 are `extern "C"` and would
//! abort, and out of AppKit's frames, which a block callback would unwind
//! through.

use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use dispatch2::{DispatchQueue, DispatchRetained, DispatchTime};
use objc2::MainThreadMarker;

static OWNER: OnceLock<DispatchRetained<DispatchQueue>> = OnceLock::new();
static START: OnceLock<Instant> = OnceLock::new();

fn owner() -> &'static DispatchQueue {
    OWNER.get_or_init(|| DispatchQueue::new("as-wallpaper.owner", None))
}

/// Runs `work`; under `panic = "unwind"` a panic stops here. A net only:
/// nothing depends on it (see the module docs).
pub(crate) fn guarded(work: impl FnOnce()) {
    let _ = catch_unwind(AssertUnwindSafe(work));
}

fn when(delay: Duration) -> Option<DispatchTime> {
    DispatchTime::try_from(delay).ok()
}

pub(crate) fn on_owner(work: impl FnOnce() + Send + 'static) {
    owner().exec_async(move || guarded(work));
}

pub(crate) fn on_owner_after(delay: Duration, work: impl FnOnce() + Send + 'static) {
    match when(delay) {
        Some(time) => {
            if owner().after(time, move || guarded(work)).is_err() {
                // Never returned by dispatch2 0.3; nothing to recover.
            }
        }
        None => on_owner(work),
    }
}

pub(crate) fn on_main(work: impl FnOnce(MainThreadMarker) + Send + 'static) {
    DispatchQueue::main().exec_async(move || {
        guarded(|| {
            if let Some(mtm) = MainThreadMarker::new() {
                work(mtm);
            }
        })
    });
}

pub(crate) fn on_main_after(delay: Duration, work: impl FnOnce(MainThreadMarker) + Send + 'static) {
    let Some(time) = when(delay) else {
        on_main(work);
        return;
    };
    let posted = DispatchQueue::main().after(time, move || {
        guarded(|| {
            if let Some(mtm) = MainThreadMarker::new() {
                work(mtm);
            }
        })
    });
    if posted.is_err() {
        // Never returned by dispatch2 0.3; nothing to recover.
    }
}

/// Milliseconds since the module first asked, on a wrapping 32-bit clock:
/// the clock of every input observation and router flush.
pub(crate) fn now_ms() -> u32 {
    let start = START.get_or_init(Instant::now);
    start.elapsed().as_millis() as u32
}
