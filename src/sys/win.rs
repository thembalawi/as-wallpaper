use std::sync::OnceLock;

use windows::core::{w, BOOL, HSTRING, PCWSTR};
use windows::Win32::Foundation::{HINSTANCE, HMODULE, HWND, LPARAM, POINT, RECT};
use windows::Win32::Graphics::Gdi::{
    ClientToScreen, EnumDisplayMonitors, GetMonitorInfoW, HDC, HMONITOR, MONITORINFO,
    MONITORINFOEXW,
};
use windows::Win32::System::LibraryLoader::{
    GetModuleHandleExW, GetModuleHandleW, GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS,
    GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT,
};
use windows::Win32::System::Registry::{RegGetValueW, HKEY_LOCAL_MACHINE, RRF_RT_REG_SZ};
use windows::Win32::System::Threading::GetCurrentThreadId;
use windows::Win32::UI::HiDpi::{
    GetDpiForMonitor, SetThreadDpiAwarenessContext, DPI_AWARENESS_CONTEXT,
    DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, MDT_EFFECTIVE_DPI,
};
use windows::Win32::UI::WindowsAndMessaging::{
    FindWindowExW, FindWindowW, GetAncestor, GetClassNameW, GetClientRect, GetDesktopWindow,
    GetSystemMetrics, GetWindow, GetWindowLongPtrW, GetWindowPlacement, GetWindowRect,
    GetWindowThreadProcessId, IsIconic, IsWindow, IsWindowVisible, RegisterWindowMessageW,
    SetWindowLongPtrW, GA_PARENT, GWL_EXSTYLE, GWL_STYLE, GW_CHILD, GW_HWNDNEXT, GW_OWNER,
    SM_REMOTESESSION, WINDOWPLACEMENT,
};

use crate::{geometry, Error, Monitor, Point, Rect};

pub(crate) fn hwnd(raw: isize) -> HWND {
    HWND(raw as *mut core::ffi::c_void)
}

pub(crate) fn raw(hwnd: HWND) -> isize {
    hwnd.0 as isize
}

pub(crate) fn os(call: &'static str, error: windows::core::Error) -> Error {
    Error::Os {
        call,
        code: error.code().0,
    }
}

pub(crate) fn last_os(call: &'static str) -> Error {
    os(call, windows::core::Error::from_thread())
}

pub(crate) fn is_window(window: isize) -> bool {
    window != 0 && unsafe { IsWindow(Some(hwnd(window))) }.as_bool()
}

pub(crate) fn visible(window: isize) -> bool {
    unsafe { IsWindowVisible(hwnd(window)) }.as_bool()
}

pub(crate) fn class_name(window: isize) -> String {
    let mut buf = [0u16; 256];
    let n = unsafe { GetClassNameW(hwnd(window), &mut buf) };
    String::from_utf16_lossy(&buf[..n.max(0) as usize])
}

pub(crate) fn style(window: isize) -> u32 {
    unsafe { GetWindowLongPtrW(hwnd(window), GWL_STYLE) as u32 }
}

pub(crate) fn ex_style(window: isize) -> u32 {
    unsafe { GetWindowLongPtrW(hwnd(window), GWL_EXSTYLE) as u32 }
}

pub(crate) fn set_style(window: isize, value: u32) {
    unsafe { SetWindowLongPtrW(hwnd(window), GWL_STYLE, value as i32 as isize) };
}

pub(crate) fn set_ex_style(window: isize, value: u32) {
    unsafe { SetWindowLongPtrW(hwnd(window), GWL_EXSTYLE, value as i32 as isize) };
}

pub(crate) fn rect_from(r: RECT) -> Rect {
    Rect::new(r.left, r.top, r.right - r.left, r.bottom - r.top)
}

pub(crate) fn window_rect(window: isize) -> Rect {
    let mut r = RECT::default();
    let _ = unsafe { GetWindowRect(hwnd(window), &mut r) };
    rect_from(r)
}

pub(crate) fn client_rect(window: isize) -> Rect {
    let mut r = RECT::default();
    let _ = unsafe { GetClientRect(hwnd(window), &mut r) };
    let origin = client_origin(window);
    Rect::new(origin.x, origin.y, r.right - r.left, r.bottom - r.top)
}

pub(crate) fn client_origin(window: isize) -> Point {
    let mut p = POINT::default();
    let _ = unsafe { ClientToScreen(hwnd(window), &mut p) };
    Point { x: p.x, y: p.y }
}

/// `GetParent` is not used because it returns the owning window of an owned popup.
pub(crate) fn parent(window: isize) -> isize {
    let parent = raw(unsafe { GetAncestor(hwnd(window), GA_PARENT) });
    let desktop = raw(unsafe { GetDesktopWindow() });
    if parent == desktop {
        0
    } else {
        parent
    }
}

/// Top of the z-order first.
pub(crate) fn children(parent: isize) -> Vec<isize> {
    let mut out = Vec::new();
    let mut child = unsafe { GetWindow(hwnd(parent), GW_CHILD) }
        .map(raw)
        .unwrap_or(0);
    while child != 0 && out.len() < 4096 {
        out.push(child);
        child = unsafe { GetWindow(hwnd(child), GW_HWNDNEXT) }
            .map(raw)
            .unwrap_or(0);
    }
    out
}

pub(crate) fn find_child(parent: isize, class: PCWSTR) -> isize {
    unsafe { FindWindowExW(Some(hwnd(parent)), None, class, PCWSTR::null()) }
        .map(raw)
        .unwrap_or(0)
}

pub(crate) fn find_window(class: PCWSTR) -> isize {
    unsafe { FindWindowW(class, PCWSTR::null()) }
        .map(raw)
        .unwrap_or(0)
}

/// (thread id, process id) of the window's creator.
pub(crate) fn thread_of(window: isize) -> (u32, u32) {
    let mut pid = 0u32;
    let thread = unsafe { GetWindowThreadProcessId(hwnd(window), Some(&mut pid)) };
    (thread, pid)
}

pub(crate) fn current_thread() -> u32 {
    unsafe { GetCurrentThreadId() }
}

pub(crate) fn remote_session() -> bool {
    unsafe { GetSystemMetrics(SM_REMOTESESSION) != 0 }
}

/// Process id of the explorer that owns Progman (the desktop), or 0.
pub(crate) fn desktop_pid() -> u32 {
    let progman = find_window(w!("Progman"));
    if progman == 0 {
        0
    } else {
        thread_of(progman).1
    }
}

/// Process id of explorer's taskbar, or 0 while explorer is not running.
pub(crate) fn shell_pid() -> u32 {
    let tray = find_window(w!("Shell_TrayWnd"));
    if tray == 0 {
        0
    } else {
        thread_of(tray).1
    }
}

pub(crate) fn reconcile_message() -> u32 {
    static MESSAGE: OnceLock<u32> = OnceLock::new();
    *MESSAGE.get_or_init(|| unsafe { RegisterWindowMessageW(w!("AsWallpaperReconcile")) })
}

/// The module that holds this code: the host executable, or the DLL or addon
/// that links this crate. Window classes registered under it stay apart from
/// those of another copy of the crate in the same process.
pub(crate) fn module() -> HINSTANCE {
    static MODULE: OnceLock<isize> = OnceLock::new();
    let module = *MODULE.get_or_init(|| {
        let mut handle = HMODULE::default();
        let address = module as fn() -> HINSTANCE as usize as *const u16;
        let found = unsafe {
            GetModuleHandleExW(
                GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS
                    | GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT,
                PCWSTR(address),
                &mut handle,
            )
        };
        if found.is_ok() {
            handle.0 as isize
        } else {
            // Cannot fail for code in a loaded image; the executable is the
            // safe fallback.
            unsafe { GetModuleHandleW(PCWSTR::null()) }
                .map(|m| m.0 as isize)
                .unwrap_or(0)
        }
    });
    HINSTANCE(module as *mut core::ffi::c_void)
}

/// Unique to this crate version, e.g. `as_wallpaper_owner-1.0.0`, so two
/// versions in one process never share a class (and with it a window
/// procedure).
pub(crate) fn class_name_for(base: &str) -> HSTRING {
    HSTRING::from(format!("{base}-{}", env!("CARGO_PKG_VERSION")))
}

pub(crate) fn is_iconic(window: isize) -> bool {
    unsafe { IsIconic(hwnd(window)) }.as_bool()
}

pub(crate) fn owner_of(window: isize) -> isize {
    unsafe { GetWindow(hwnd(window), GW_OWNER) }
        .map(raw)
        .unwrap_or(0)
}

pub(crate) fn placement(window: isize) -> Option<WINDOWPLACEMENT> {
    let mut placement = WINDOWPLACEMENT {
        length: std::mem::size_of::<WINDOWPLACEMENT>() as u32,
        ..Default::default()
    };
    unsafe { GetWindowPlacement(hwnd(window), &mut placement) }
        .ok()
        .map(|_| placement)
}

/// Runs the current thread per-monitor DPI aware until dropped, so every
/// rect read or written is in physical pixels whatever the host chose.
/// Window procedures still run in their window's own awareness.
pub(crate) struct DpiScope(DPI_AWARENESS_CONTEXT);

impl DpiScope {
    pub(crate) fn new() -> Self {
        DpiScope(unsafe {
            SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2)
        })
    }
}

impl Drop for DpiScope {
    fn drop(&mut self) {
        if !self.0 .0.is_null() {
            unsafe { SetThreadDpiAwarenessContext(self.0) };
        }
    }
}

unsafe extern "system" fn collect_monitor(
    monitor: HMONITOR,
    _: HDC,
    _: *mut RECT,
    out: LPARAM,
) -> BOOL {
    let out = &mut *(out.0 as *mut Vec<Monitor>);
    let mut info = MONITORINFOEXW::default();
    info.monitorInfo.cbSize = std::mem::size_of::<MONITORINFOEXW>() as u32;
    if GetMonitorInfoW(
        monitor,
        &mut info as *mut MONITORINFOEXW as *mut MONITORINFO,
    )
    .as_bool()
    {
        let (mut dpi_x, mut dpi_y) = (96u32, 96u32);
        if GetDpiForMonitor(monitor, MDT_EFFECTIVE_DPI, &mut dpi_x, &mut dpi_y).is_err() {
            dpi_x = 96;
        }
        let len = info
            .szDevice
            .iter()
            .position(|c| *c == 0)
            .unwrap_or(info.szDevice.len());
        out.push(Monitor {
            device: String::from_utf16_lossy(&info.szDevice[..len]),
            primary: info.monitorInfo.dwFlags & 1 != 0,
            rect: rect_from(info.monitorInfo.rcMonitor),
            work_area: rect_from(info.monitorInfo.rcWork),
            scale: geometry::scale(dpi_x),
        });
    }
    BOOL(1)
}

/// Every display in physical pixels: primary first, then left to right.
pub(crate) fn monitors() -> Vec<Monitor> {
    let _dpi = DpiScope::new();
    let mut out: Vec<Monitor> = Vec::new();
    unsafe {
        let _ = EnumDisplayMonitors(
            None,
            None,
            Some(collect_monitor),
            LPARAM(&mut out as *mut Vec<Monitor> as isize),
        );
    }
    geometry::order(&mut out);
    out
}

pub(crate) fn build() -> u32 {
    let mut buf = [0u16; 64];
    let mut size = (buf.len() * 2) as u32;
    let status = unsafe {
        RegGetValueW(
            HKEY_LOCAL_MACHINE,
            w!("SOFTWARE\\Microsoft\\Windows NT\\CurrentVersion"),
            w!("CurrentBuildNumber"),
            RRF_RT_REG_SZ,
            None,
            Some(buf.as_mut_ptr().cast()),
            Some(&mut size),
        )
    };
    if status.is_err() {
        return 0;
    }
    let len = buf.iter().position(|c| *c == 0).unwrap_or(buf.len());
    String::from_utf16_lossy(&buf[..len])
        .trim()
        .parse()
        .unwrap_or(0)
}
