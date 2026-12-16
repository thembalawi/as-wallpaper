//! Window facts come from cheap reads that never send a message to another
//! process: `InternalGetWindowText` instead of `GetWindowText`, DWM attributes,
//! styles.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;

use windows::core::BOOL;
use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, RECT};
use windows::Win32::Graphics::Dwm::{
    DwmGetWindowAttribute, DWMWA_CLOAKED, DWMWA_EXTENDED_FRAME_BOUNDS,
};
use windows::Win32::Graphics::Gdi::{
    EnumDisplayMonitors, GetMonitorInfoW, MonitorFromWindow, HDC, HMONITOR, MONITORINFO,
    MONITORINFOEXW, MONITOR_DEFAULTTONEAREST,
};
use windows::Win32::System::Power::{GetSystemPowerStatus, SYSTEM_POWER_STATUS};
use windows::Win32::UI::HiDpi::{
    SetThreadDpiAwarenessContext, DPI_AWARENESS_CONTEXT, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
};
use windows::Win32::UI::Shell::{
    SHQueryUserNotificationState, QUERY_USER_NOTIFICATION_STATE, QUNS_BUSY, QUNS_PRESENTATION_MODE,
    QUNS_RUNNING_D3D_FULL_SCREEN,
};
use windows::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GetClassNameW, GetForegroundWindow, GetLayeredWindowAttributes, GetSystemMetrics,
    GetWindowLongPtrW, GetWindowRect, GetWindowThreadProcessId, InternalGetWindowText, IsIconic,
    IsWindowVisible, IsZoomed, GWL_EXSTYLE, LAYERED_WINDOW_ATTRIBUTES_FLAGS, LWA_ALPHA,
    LWA_COLORKEY, SM_REMOTESESSION, WINDOW_EX_STYLE, WS_EX_APPWINDOW, WS_EX_LAYERED,
    WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TRANSPARENT,
};

use super::registry;
use crate::visibility::{self, Fullscreen, MonitorArea, SessionFacts, WindowFacts};
use crate::{Event, MonitorVisibility, Rect};

/// Window classes of the desktop shell. They never hide the wallpaper.
/// Source: Lively `WindowClassExclusions.cs`, plus Windows 11's tray overflow.
const SHELL_CLASSES: &[&str] = &[
    "WorkerW",
    "Progman",
    "Windows.UI.Core.CoreWindow",
    "MultitaskingViewFrame",
    "XamlExplorerHostIslandWindow",
    "WindowsDashboard",
    "Shell_TrayWnd",
    "Shell_SecondaryTrayWnd",
    "NotifyIconOverflowWindow",
    "TopLevelWindowForOverflowXamlIsland",
    "RainmeterMeterWindow",
    "_cls_desk_",
];

static LOCKED: AtomicBool = AtomicBool::new(false);
static DISPLAY_ON: AtomicBool = AtomicBool::new(true);
static REMOTE: AtomicBool = AtomicBool::new(false);
static LAST: Mutex<Vec<MonitorVisibility>> = Mutex::new(Vec::new());

pub(crate) struct DpiScope(DPI_AWARENESS_CONTEXT);

impl DpiScope {
    pub(crate) fn physical() -> Self {
        Self(unsafe { SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) })
    }
}

impl Drop for DpiScope {
    fn drop(&mut self) {
        if !self.0.is_invalid() {
            unsafe { SetThreadDpiAwarenessContext(self.0) };
        }
    }
}

pub(crate) fn tick() {
    let next = compute();
    let changed = {
        let mut last = LAST.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        let changed = visibility::changes(&last, &next);
        *last = next;
        changed
    };
    if changed.is_empty() {
        return;
    }
    for entry in changed {
        registry::emit(Event::Visibility(entry));
    }
}

/// Last computed visibility. Before the first tick it is computed on the
/// calling thread (read-only calls, no waiting on the library thread).
pub(crate) fn current() -> Vec<MonitorVisibility> {
    let last = LAST
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .clone();
    if last.is_empty() {
        compute()
    } else {
        last
    }
}

fn set_flag(flag: &AtomicBool, value: bool) {
    if flag.swap(value, Ordering::SeqCst) != value {
        tick();
    }
}

pub(crate) fn set_locked(locked: bool) {
    set_flag(&LOCKED, locked);
}

pub(crate) fn set_display_on(on: bool) {
    set_flag(&DISPLAY_ON, on);
}

pub(crate) fn set_remote(remote: bool) {
    set_flag(&REMOTE, remote);
}

/// Nothing is attached: drop the last result, so [`current`] computes a
/// fresh one on demand instead of returning a stale state.
pub(crate) fn forget() {
    LAST.lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .clear();
}

pub(crate) fn reset() {
    LOCKED.store(false, Ordering::SeqCst);
    DISPLAY_ON.store(true, Ordering::SeqCst);
    REMOTE.store(false, Ordering::SeqCst);
    LAST.lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .clear();
}

fn compute() -> Vec<MonitorVisibility> {
    let _dpi = DpiScope::physical();
    let monitors = monitors();
    let areas: Vec<MonitorArea> = monitors
        .iter()
        .map(|monitor| monitor.area.clone())
        .collect();
    let windows = windows(&monitors);
    let session = session(&monitors);
    let reasons = visibility::decide(&areas, &windows, &session, registry::host_pid());
    let attached: Vec<(isize, Rect)> = registry::targets()
        .into_iter()
        .map(|(hwnd, rect, _, _)| (hwnd, rect))
        .collect();
    visibility::build(&areas, &reasons, &attached)
}

struct ScannedMonitor {
    handle: isize,
    area: MonitorArea,
}

fn rect(value: RECT) -> Rect {
    Rect::new(
        value.left,
        value.top,
        value.right - value.left,
        value.bottom - value.top,
    )
}

fn monitors() -> Vec<ScannedMonitor> {
    unsafe extern "system" fn collect(
        monitor: HMONITOR,
        _: HDC,
        _: *mut RECT,
        data: LPARAM,
    ) -> BOOL {
        let list = unsafe { &mut *(data.0 as *mut Vec<ScannedMonitor>) };
        let mut info = MONITORINFOEXW::default();
        info.monitorInfo.cbSize = size_of::<MONITORINFOEXW>() as u32;
        if unsafe {
            GetMonitorInfoW(
                monitor,
                &mut info as *mut MONITORINFOEXW as *mut MONITORINFO,
            )
        }
        .as_bool()
        {
            let length = info
                .szDevice
                .iter()
                .position(|&c| c == 0)
                .unwrap_or(info.szDevice.len());
            list.push(ScannedMonitor {
                handle: monitor.0 as isize,
                area: MonitorArea {
                    device: String::from_utf16_lossy(&info.szDevice[..length]),
                    rect: rect(info.monitorInfo.rcMonitor),
                    work_area: rect(info.monitorInfo.rcWork),
                },
            });
        }
        BOOL(1)
    }

    let mut list: Vec<ScannedMonitor> = Vec::new();
    unsafe {
        let _ = EnumDisplayMonitors(
            None,
            None,
            Some(collect),
            LPARAM(&mut list as *mut Vec<ScannedMonitor> as isize),
        );
    }
    list
}

fn monitor_index(monitors: &[ScannedMonitor], hwnd: HWND) -> Option<usize> {
    let handle = unsafe { MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST) }.0 as isize;
    monitors.iter().position(|monitor| monitor.handle == handle)
}

pub(crate) fn class_name(hwnd: HWND) -> String {
    let mut buffer = [0u16; 256];
    let length = unsafe { GetClassNameW(hwnd, &mut buffer) }.max(0) as usize;
    String::from_utf16_lossy(&buffer[..length])
}

fn is_shell_class(class: &str) -> bool {
    SHELL_CLASSES
        .iter()
        .any(|shell| shell.eq_ignore_ascii_case(class))
}

/// See-through: click-through, or layered without a known opaque alpha.
/// Layered windows painted with `UpdateLayeredWindow` (per-pixel alpha) have
/// no readable attributes and count as transparent, as Lively treats every
/// layered window.
fn is_transparent(hwnd: HWND, ex_style: WINDOW_EX_STYLE) -> bool {
    if ex_style.contains(WS_EX_TRANSPARENT) {
        return true;
    }
    if !ex_style.contains(WS_EX_LAYERED) {
        return false;
    }
    let mut key = COLORREF(0);
    let mut alpha = 0u8;
    let mut flags = LAYERED_WINDOW_ATTRIBUTES_FLAGS(0);
    let read = unsafe {
        GetLayeredWindowAttributes(hwnd, Some(&mut key), Some(&mut alpha), Some(&mut flags))
    };
    match read {
        Ok(()) => flags.contains(LWA_COLORKEY) || (flags.contains(LWA_ALPHA) && alpha < 255),
        Err(_) => true,
    }
}

fn frame(hwnd: HWND) -> Rect {
    let mut bounds = RECT::default();
    let extended = unsafe {
        DwmGetWindowAttribute(
            hwnd,
            DWMWA_EXTENDED_FRAME_BOUNDS,
            &mut bounds as *mut RECT as *mut _,
            size_of::<RECT>() as u32,
        )
    };
    if extended.is_err() && unsafe { GetWindowRect(hwnd, &mut bounds) }.is_err() {
        return Rect::default();
    }
    rect(bounds)
}

fn facts(hwnd: HWND, monitors: &[ScannedMonitor]) -> WindowFacts {
    unsafe {
        if !IsWindowVisible(hwnd).as_bool() {
            return WindowFacts::default();
        }
        let mut cloaked = 0u32;
        let _ = DwmGetWindowAttribute(
            hwnd,
            DWMWA_CLOAKED,
            &mut cloaked as *mut u32 as *mut _,
            size_of::<u32>() as u32,
        );
        let ex_style = WINDOW_EX_STYLE(GetWindowLongPtrW(hwnd, GWL_EXSTYLE) as u32);
        let mut title = [0u16; 2];
        let mut pid = 0u32;
        GetWindowThreadProcessId(hwnd, Some(&mut pid));
        WindowFacts {
            rect: frame(hwnd),
            zoomed: IsZoomed(hwnd).as_bool(),
            minimized: IsIconic(hwnd).as_bool(),
            visible: true,
            cloaked: cloaked != 0,
            auxiliary: ex_style.contains(WS_EX_TOOLWINDOW)
                || (ex_style.contains(WS_EX_NOACTIVATE) && !ex_style.contains(WS_EX_APPWINDOW)),
            transparent: is_transparent(hwnd, ex_style),
            titled: InternalGetWindowText(hwnd, &mut title) > 0,
            shell: is_shell_class(&class_name(hwnd)),
            pid,
            monitor: monitor_index(monitors, hwnd),
        }
    }
}

fn windows(monitors: &[ScannedMonitor]) -> Vec<WindowFacts> {
    struct Scan<'a> {
        monitors: &'a [ScannedMonitor],
        windows: Vec<WindowFacts>,
    }

    unsafe extern "system" fn visit(hwnd: HWND, data: LPARAM) -> BOOL {
        let scan = unsafe { &mut *(data.0 as *mut Scan) };
        let facts = facts(hwnd, scan.monitors);
        if facts.visible {
            scan.windows.push(facts);
        }
        BOOL(1)
    }

    let mut scan = Scan {
        monitors,
        windows: Vec::new(),
    };
    unsafe {
        let _ = EnumWindows(Some(visit), LPARAM(&mut scan as *mut Scan as isize));
    }
    scan.windows
}

/// Maps `SHQueryUserNotificationState`: busy (a fullscreen app) and Direct3D
/// fullscreen run on the foreground monitor; presentation mode is global.
fn fullscreen(state: QUERY_USER_NOTIFICATION_STATE) -> Fullscreen {
    match state {
        QUNS_BUSY | QUNS_RUNNING_D3D_FULL_SCREEN => Fullscreen::App,
        QUNS_PRESENTATION_MODE => Fullscreen::Presentation,
        _ => Fullscreen::None,
    }
}

/// `ACLineStatus` 0 is offline (255 is unknown); `SystemStatusFlag` 1 is
/// battery saver on.
fn power(status: &SYSTEM_POWER_STATUS) -> (bool, bool) {
    (status.ACLineStatus == 0, status.SystemStatusFlag == 1)
}

fn session(monitors: &[ScannedMonitor]) -> SessionFacts {
    unsafe {
        let fullscreen = SHQueryUserNotificationState()
            .map(fullscreen)
            .unwrap_or_default();
        let foreground = GetForegroundWindow();
        let foreground_monitor = if foreground.is_invalid() {
            None
        } else {
            monitor_index(monitors, foreground)
        };
        let mut status = SYSTEM_POWER_STATUS::default();
        let (on_battery, battery_saver) = match GetSystemPowerStatus(&mut status) {
            Ok(()) => power(&status),
            Err(_) => (false, false),
        };
        SessionFacts {
            fullscreen,
            foreground_monitor,
            locked: LOCKED.load(Ordering::SeqCst),
            display_on: DISPLAY_ON.load(Ordering::SeqCst),
            on_battery,
            battery_saver,
            remote: REMOTE.load(Ordering::SeqCst) || GetSystemMetrics(SM_REMOTESESSION) != 0,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::UI::Shell::{QUNS_ACCEPTS_NOTIFICATIONS, QUNS_QUIET_TIME};
    use windows::Win32::UI::WindowsAndMessaging::SM_CMONITORS;

    #[test]
    fn notification_states_map_to_fullscreen() {
        assert_eq!(fullscreen(QUNS_BUSY), Fullscreen::App);
        assert_eq!(fullscreen(QUNS_RUNNING_D3D_FULL_SCREEN), Fullscreen::App);
        assert_eq!(fullscreen(QUNS_PRESENTATION_MODE), Fullscreen::Presentation);
        assert_eq!(fullscreen(QUNS_ACCEPTS_NOTIFICATIONS), Fullscreen::None);
        assert_eq!(fullscreen(QUNS_QUIET_TIME), Fullscreen::None);
    }

    #[test]
    fn power_status_maps_to_battery_flags() {
        let status = |line, flag| SYSTEM_POWER_STATUS {
            ACLineStatus: line,
            SystemStatusFlag: flag,
            ..Default::default()
        };
        assert_eq!(power(&status(0, 0)), (true, false));
        assert_eq!(power(&status(1, 1)), (false, true));
        assert_eq!(power(&status(255, 0)), (false, false));
    }

    #[test]
    fn shell_classes_match_case_insensitively() {
        assert!(is_shell_class("Progman"));
        assert!(is_shell_class("shell_traywnd"));
        assert!(!is_shell_class("Chrome_WidgetWin_1"));
    }

    #[test]
    fn live_scan_reports_one_sane_entry_per_monitor() {
        let count = unsafe { GetSystemMetrics(SM_CMONITORS) } as usize;
        let scanned = {
            let _dpi = DpiScope::physical();
            monitors()
        };
        assert_eq!(scanned.len(), count);
        for monitor in &scanned {
            assert!(
                monitor.area.device.starts_with(r"\\.\"),
                "{}",
                monitor.area.device
            );
            assert!(monitor.area.rect.width > 0 && monitor.area.rect.height > 0);
            let work = monitor.area.work_area;
            assert!(work.width > 0 && work.height > 0);
            assert!(work.x >= monitor.area.rect.x && work.right() <= monitor.area.rect.right());
        }

        let entries = compute();
        assert_eq!(entries.len(), count);
        for (entry, monitor) in entries.iter().zip(&scanned) {
            assert_eq!(entry.monitor, monitor.area.device);
            assert_eq!(entry.visible, visibility::is_visible(entry.reasons));
        }
    }

    #[test]
    fn live_window_facts_are_gathered() {
        let _dpi = DpiScope::physical();
        let monitors = monitors();
        let windows = windows(&monitors);
        // Every session has visible top-level windows (at least the taskbar).
        assert!(!windows.is_empty());
        assert!(windows.iter().all(|window| window.visible));
        assert!(
            windows.iter().any(|window| window.shell),
            "the taskbar or desktop is a shell window"
        );
        assert!(windows.iter().all(|window| window.monitor.is_some()));
    }

    #[test]
    fn flags_tick_and_reset() {
        reset();
        let before = current();
        assert!(!before.is_empty());

        set_locked(true);
        let locked = current();
        assert_eq!(locked.len(), before.len());
        assert!(locked
            .iter()
            .all(|entry| entry.reasons.contains(crate::Reasons::LOCKED) && !entry.visible));

        set_display_on(false);
        assert!(current()
            .iter()
            .all(|entry| entry.reasons.contains(crate::Reasons::DISPLAY_OFF)));

        set_remote(true);
        assert!(current()
            .iter()
            .all(|entry| entry.reasons.contains(crate::Reasons::REMOTE_SESSION)));

        reset();
        let after = current();
        assert!(after
            .iter()
            .all(|entry| !entry.reasons.contains(crate::Reasons::LOCKED)
                && !entry.reasons.contains(crate::Reasons::DISPLAY_OFF)));
    }
}
