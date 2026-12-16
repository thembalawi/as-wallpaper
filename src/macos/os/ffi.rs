//! System functions reached through small `extern` blocks that link the
//! system frameworks: two no crate of the objc2 family wraps, and ColorSync's
//! display UUID, whose `objc2-color-sync` wrapper panics on the NULL it returns
//! for a display it does not know (a panic is no error path: hosts may build
//! with `panic = "abort"`).
//!
//! What the code relies on:
//! - `AXIsProcessTrusted` (HIServices, through the ApplicationServices
//!   umbrella) returns the Accessibility permission without prompting.
//! - `IOPSGetProvidingPowerSourceType` returns the string `"Battery Power"`
//!   (`kIOPMBatteryPowerKey`) while the Mac runs on its battery, and its
//!   result is owned by the snapshot (the Get rule).
//! - `CGDisplayCreateUUIDFromDisplayID` returns a UUID the caller owns (the
//!   Create rule) or NULL, never another failure.

use std::ffi::c_void;
use std::ptr::NonNull;

use objc2_core_foundation::{CFRetained, CFString, CFType, CFUUID};

#[link(name = "ColorSync", kind = "framework")]
extern "C" {
    /// `CFUUIDRef CGDisplayCreateUUIDFromDisplayID(uint32_t)`: the Create
    /// rule; NULL for a display ColorSync has no UUID for.
    fn CGDisplayCreateUUIDFromDisplayID(display: u32) -> Option<NonNull<CFUUID>>;
}

pub(crate) fn display_uuid(display: u32) -> Option<String> {
    // SAFETY: takes any display ID; returns an owned CFUUIDRef or NULL.
    let raw = unsafe { CGDisplayCreateUUIDFromDisplayID(display) }?;
    // SAFETY: the Create rule: this takes ownership and releases on drop.
    let uuid = unsafe { CFRetained::from_raw(raw) };
    CFUUID::new_string(None, Some(&uuid)).map(|text| text.to_string())
}

#[link(name = "ApplicationServices", kind = "framework")]
extern "C" {
    fn AXIsProcessTrusted() -> u8;
}

#[link(name = "IOKit", kind = "framework")]
extern "C" {
    /// `CFTypeRef IOPSCopyPowerSourcesInfo(void)`: the Create rule.
    fn IOPSCopyPowerSourcesInfo() -> *mut c_void;
    /// `CFStringRef IOPSGetProvidingPowerSourceType(CFTypeRef)`: the Get rule.
    fn IOPSGetProvidingPowerSourceType(snapshot: *mut c_void) -> *const c_void;
}

/// `kIOPMBatteryPowerKey`.
const BATTERY_POWER: &str = "Battery Power";

pub(crate) fn accessibility_trusted() -> bool {
    // SAFETY: takes no argument and only reads the permission.
    unsafe { AXIsProcessTrusted() != 0 }
}

pub(crate) fn on_battery() -> bool {
    // SAFETY: returns an owned CFTypeRef or null.
    let raw = unsafe { IOPSCopyPowerSourcesInfo() };
    let Some(snapshot) = NonNull::new(raw.cast::<CFType>()) else {
        return false;
    };
    // SAFETY: the snapshot follows the Create rule: this takes its ownership
    // and releases it on drop.
    let snapshot = unsafe { CFRetained::from_raw(snapshot) };
    // SAFETY: the snapshot is a live power-sources blob for this call.
    let kind =
        unsafe { IOPSGetProvidingPowerSourceType(CFRetained::as_ptr(&snapshot).as_ptr().cast()) };
    if kind.is_null() {
        return false;
    }
    // SAFETY: a non-null CFStringRef owned by the snapshot, which outlives
    // this borrow.
    let kind = unsafe { &*kind.cast::<CFString>() };
    kind.to_string() == BATTERY_POWER
}
