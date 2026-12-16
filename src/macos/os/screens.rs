//! The displays, read on the main thread (`NSScreen` is main-thread only) and
//! cached for every other thread. The cache is refreshed at setup, on
//! `NSApplicationDidChangeScreenParametersNotification` (debounced), on wake
//! and by every main-thread reconcile.
//!
//! What the code relies on:
//! - `NSScreen.screens[0]` is the primary display, whose bottom-left corner is
//!   the Cocoa origin, so its height flips Cocoa to Quartz coordinates.
//! - `deviceDescription["NSScreenNumber"]` is the `CGDirectDisplayID`, and
//!   ColorSync's `CGDisplayCreateUUIDFromDisplayID` gives a UUID that stays
//!   the same across sleep, reconnects and docks (Übersicht #522 and #547
//!   report that display IDs do not).
//! - `screensHaveSeparateSpaces` reflects "Displays have separate Spaces".

use std::sync::RwLock;

use objc2::MainThreadMarker;
use objc2_app_kit::NSScreen;
use objc2_foundation::{NSNumber, NSString};

use super::ffi;
use crate::macos::coords::{flip, RectF, Screen};

#[derive(Debug, Clone, PartialEq, Default)]
pub(crate) struct Displays {
    pub screens: Vec<Screen>,
    pub primary_height: f64,
    pub separate_spaces: bool,
}

static CACHE: RwLock<Option<Displays>> = RwLock::new(None);

pub(crate) fn cached() -> Option<Displays> {
    CACHE.read().unwrap_or_else(|e| e.into_inner()).clone()
}

pub(crate) fn primary_height() -> f64 {
    CACHE
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .as_ref()
        .map(|d| d.primary_height)
        .unwrap_or(0.0)
}

fn rect(value: objc2_foundation::NSRect) -> RectF {
    RectF::new(
        value.origin.x,
        value.origin.y,
        value.size.width,
        value.size.height,
    )
}

fn display_id(screen: &NSScreen) -> Option<u32> {
    let key = NSString::from_str("NSScreenNumber");
    let value = screen.deviceDescription().objectForKey(&key)?;
    let number = value.downcast::<NSNumber>().ok()?;
    Some(number.unsignedIntValue())
}

/// The display UUID, or a name built from the display ID when ColorSync has
/// none for it.
fn device(display: u32) -> String {
    ffi::display_uuid(display).unwrap_or_else(|| format!("display-{display}"))
}

pub(crate) fn refresh(mtm: MainThreadMarker) -> Displays {
    let screens = NSScreen::screens(mtm);
    let primary_height = screens
        .iter()
        .next()
        .map(|screen| screen.frame().size.height)
        .unwrap_or(0.0);
    let list = screens
        .iter()
        .enumerate()
        .map(|(index, screen)| {
            let name = match display_id(&screen) {
                Some(id) => device(id),
                None => format!("screen-{index}"),
            };
            Screen {
                device: name,
                primary: index == 0,
                frame: flip(rect(screen.frame()), primary_height),
                visible: flip(rect(screen.visibleFrame()), primary_height),
                scale: screen.backingScaleFactor(),
            }
        })
        .collect();
    let displays = Displays {
        screens: list,
        primary_height,
        separate_spaces: NSScreen::screensHaveSeparateSpaces(mtm),
    };
    *CACHE.write().unwrap_or_else(|e| e.into_inner()) = Some(displays.clone());
    displays
}
