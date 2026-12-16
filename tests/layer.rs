//! Run serially: `cargo test -- --test-threads=1`.
//!
//! GDI windows do not render on a raised desktop, so rendering is not asserted
//! here; these tests check the window tree, styles and rects.

#![cfg(windows)]

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Mutex, Once};
use std::time::{Duration, Instant};

use as_wallpaper::{
    AttachOptions, DesktopMode, Error, Event, InputOptions, Level, MonitorSelector, Placement, Rect,
};
use windows::core::w;
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::ClientToScreen;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::HiDpi::{
    SetProcessDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
};
use windows::Win32::UI::WindowsAndMessaging::*;

static EVENTS: Mutex<Vec<Event>> = Mutex::new(Vec::new());

fn setup() {
    static ONCE: Once = Once::new();
    ONCE.call_once(|| {
        unsafe {
            let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        }
        as_wallpaper::init(|event: Event| EVENTS.lock().unwrap().push(event)).unwrap();
    });
}

fn desktop() -> Option<DesktopMode> {
    setup();
    let mode = as_wallpaper::capabilities().mode;
    if mode.is_none() {
        eprintln!("skipped: no desktop layer (explorer is not running)");
    }
    mode
}

fn event_hwnd(event: &Event) -> Option<isize> {
    match event {
        Event::Attached { hwnd, .. }
        | Event::AttachFailed { hwnd, .. }
        | Event::Reattached { hwnd, .. }
        | Event::Detached { hwnd }
        | Event::Lost { hwnd, .. }
        | Event::Geometry { hwnd, .. }
        | Event::Input { hwnd, .. } => Some(*hwnd),
        _ => None,
    }
}

fn h(raw: isize) -> HWND {
    HWND(raw as *mut core::ffi::c_void)
}

fn pump(ms: u64) {
    let end = Instant::now() + Duration::from_millis(ms);
    let mut msg = MSG::default();
    loop {
        unsafe {
            while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
        if Instant::now() >= end {
            break;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn wait_for(hwnd: isize, ms: u64, matches: impl Fn(&Event) -> bool) -> Option<Event> {
    let end = Instant::now() + Duration::from_millis(ms);
    loop {
        if let Some(found) = EVENTS
            .lock()
            .unwrap()
            .iter()
            .find(|e| event_hwnd(e) == Some(hwnd) && matches(e))
            .cloned()
        {
            return Some(found);
        }
        if Instant::now() >= end {
            return None;
        }
        pump(10);
    }
}

unsafe extern "system" fn test_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    DefWindowProcW(hwnd, msg, wparam, lparam)
}

struct TestWindow(isize);

impl TestWindow {
    fn new(rect: Rect, ex_style: WINDOW_EX_STYLE) -> TestWindow {
        static CLASS: Once = Once::new();
        let class = w!("as_wallpaper_layer_test");
        unsafe {
            let instance = GetModuleHandleW(None).unwrap();
            CLASS.call_once(|| {
                let wc = WNDCLASSW {
                    lpfnWndProc: Some(test_proc),
                    hInstance: instance.into(),
                    lpszClassName: class,
                    ..Default::default()
                };
                RegisterClassW(&wc);
            });
            let hwnd = CreateWindowExW(
                ex_style,
                class,
                w!("as-wallpaper test"),
                WS_OVERLAPPEDWINDOW,
                rect.x,
                rect.y,
                rect.width,
                rect.height,
                None,
                None,
                Some(instance.into()),
                None,
            )
            .unwrap();
            let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
            let raw = hwnd.0 as isize;
            EVENTS
                .lock()
                .unwrap()
                .retain(|e| event_hwnd(e) != Some(raw));
            pump(50);
            TestWindow(raw)
        }
    }
}

impl Drop for TestWindow {
    fn drop(&mut self) {
        unsafe {
            if IsWindow(Some(h(self.0))).as_bool() {
                let _ = DestroyWindow(h(self.0));
            }
        }
        pump(50);
    }
}

fn style(hwnd: isize) -> u32 {
    unsafe { GetWindowLongPtrW(h(hwnd), GWL_STYLE) as u32 }
}

fn ex_style(hwnd: isize) -> u32 {
    unsafe { GetWindowLongPtrW(h(hwnd), GWL_EXSTYLE) as u32 }
}

fn window_rect(hwnd: isize) -> Rect {
    let mut r = RECT::default();
    unsafe { GetWindowRect(h(hwnd), &mut r).unwrap() };
    Rect::new(r.left, r.top, r.right - r.left, r.bottom - r.top)
}

fn client_rect(hwnd: isize) -> Rect {
    let mut r = RECT::default();
    let mut origin = POINT::default();
    unsafe {
        GetClientRect(h(hwnd), &mut r).unwrap();
        let _ = ClientToScreen(h(hwnd), &mut origin);
    }
    Rect::new(origin.x, origin.y, r.right, r.bottom)
}

fn parent(hwnd: isize) -> isize {
    unsafe {
        let parent = GetAncestor(h(hwnd), GA_PARENT);
        if parent == GetDesktopWindow() {
            0
        } else {
            parent.0 as isize
        }
    }
}

fn class(hwnd: isize) -> String {
    let mut buf = [0u16; 128];
    let n = unsafe { GetClassNameW(h(hwnd), &mut buf) };
    String::from_utf16_lossy(&buf[..n as usize])
}

fn children(parent: isize) -> Vec<isize> {
    let mut out = Vec::new();
    let mut child = unsafe { GetWindow(h(parent), GW_CHILD) }
        .map(|c| c.0 as isize)
        .unwrap_or(0);
    while child != 0 {
        out.push(child);
        child = unsafe { GetWindow(h(child), GW_HWNDNEXT) }
            .map(|c| c.0 as isize)
            .unwrap_or(0);
    }
    out
}

fn spots() -> (Rect, Rect) {
    let monitors = as_wallpaper::monitors().unwrap();
    let primary = monitors
        .iter()
        .find(|m| m.primary)
        .expect("a primary monitor");
    let wa = primary.work_area;
    (
        Rect::new(wa.right() - 300, wa.bottom() - 220, 260, 180),
        Rect::new(wa.right() - 260, wa.bottom() - 170, 220, 130),
    )
}

fn attach_ok(hwnd: isize, placement: Placement) -> as_wallpaper::Attached {
    let info = as_wallpaper::attach(
        hwnd,
        AttachOptions {
            placement,
            input: InputOptions::default(),
        },
    )
    .unwrap();
    if info.pending {
        let attached = wait_for(hwnd, 3000, |e| matches!(e, Event::Attached { .. }));
        assert!(
            attached.is_some(),
            "pending attach did not complete:\n{}",
            as_wallpaper::dump_desktop()
        );
    }
    info
}

fn assert_attached(hwnd: isize, mode: DesktopMode, client: Rect) {
    let p = parent(hwnd);
    match mode {
        DesktopMode::Raised => {
            assert_eq!(class(p), "Progman", "raised: a child of Progman");
            let kids = children(p);
            let at = |c: &str| kids.iter().position(|k| class(*k) == c);
            let ours = kids
                .iter()
                .position(|k| *k == hwnd)
                .expect("among Progman's children");
            let defview = at("SHELLDLL_DefView").expect("DefView");
            assert!(
                defview < ours,
                "below DefView: {:?}",
                kids.iter().map(|k| class(*k)).collect::<Vec<_>>()
            );
            if let Some(workerw) = at("WorkerW") {
                assert!(ours < workerw, "above the WorkerW");
                assert_eq!(
                    kids.last(),
                    Some(&kids[workerw]),
                    "WorkerW stays the last child"
                );
            }
            assert_ne!(
                ex_style(hwnd) & WS_EX_LAYERED.0,
                0,
                "raised children are layered"
            );
        }
        DesktopMode::Classic => assert_eq!(class(p), "WorkerW", "classic: a child of the WorkerW"),
        other => panic!("unknown desktop mode {other:?}"),
    }
    let s = style(hwnd);
    assert_ne!(s & WS_CHILD.0, 0, "WS_CHILD");
    assert_eq!(
        s & (WS_POPUP.0 | WS_CAPTION.0 | WS_THICKFRAME.0),
        0,
        "no popup, caption or frame"
    );
    let ex = ex_style(hwnd);
    assert_eq!(
        ex & (WS_EX_TOOLWINDOW.0 | WS_EX_NOACTIVATE.0),
        WS_EX_TOOLWINDOW.0 | WS_EX_NOACTIVATE.0
    );
    assert_eq!(ex & (WS_EX_APPWINDOW.0 | WS_EX_WINDOWEDGE.0), 0);
    assert_eq!(
        client_rect(hwnd),
        client,
        "client area covers the placement"
    );
    let state = as_wallpaper::state(hwnd).expect("registry state");
    assert!(state.attached && !state.pending);
    assert_eq!(state.rect, client);
}

#[test]
fn attach_survives_style_rewrites_and_detach_restores_exactly() {
    let Some(mode) = desktop() else { return };
    let (start, target) = spots();
    let window = TestWindow::new(start, WS_EX_APPWINDOW);
    let hwnd = window.0;
    let (orig_style, orig_ex, orig_rect) = (style(hwnd), ex_style(hwnd), window_rect(hwnd));
    assert_eq!(parent(hwnd), 0);

    let info = attach_ok(hwnd, Placement::Rect(target));
    assert_eq!(info.mode, mode);
    assert_attached(hwnd, mode, target);
    assert!(wait_for(hwnd, 1000, |e| matches!(e, Event::Attached { .. })).is_some());

    // What frameworks do on hide, show and always-on-top: rewrite the whole
    // style without WS_CHILD, then reposition topmost.
    unsafe {
        SetWindowLongPtrW(
            h(hwnd),
            GWL_STYLE,
            (WS_OVERLAPPEDWINDOW.0 | WS_VISIBLE.0) as isize,
        );
        SetWindowLongPtrW(
            h(hwnd),
            GWL_EXSTYLE,
            (WS_EX_APPWINDOW.0 | WS_EX_WINDOWEDGE.0) as isize,
        );
        let _ = ShowWindow(h(hwnd), SW_HIDE);
        let _ = ShowWindow(h(hwnd), SW_SHOWNA);
        SetWindowPos(
            h(hwnd),
            Some(HWND_TOPMOST),
            0,
            0,
            0,
            0,
            SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
        )
        .unwrap();
        SetWindowPos(
            h(hwnd),
            Some(HWND_TOP),
            0,
            0,
            0,
            0,
            SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
        )
        .unwrap();
    }
    pump(100);
    assert_attached(hwnd, mode, target);

    as_wallpaper::detach(hwnd).unwrap();
    assert_eq!(parent(hwnd), 0, "top-level again");
    assert_eq!(style(hwnd), orig_style, "style restored");
    assert_eq!(ex_style(hwnd), orig_ex, "extended style restored");
    assert_eq!(window_rect(hwnd), orig_rect, "rect restored");
    assert_eq!(as_wallpaper::state(hwnd), None);
    assert!(wait_for(hwnd, 1000, |e| matches!(e, Event::Detached { .. })).is_some());
    assert_eq!(as_wallpaper::detach(hwnd), Err(Error::NotAttached));
}

#[test]
fn client_edge_insets_are_compensated() {
    let Some(mode) = desktop() else { return };
    let (start, target) = spots();
    // WS_EX_CLIENTEDGE keeps a border after the frame is removed.
    let window = TestWindow::new(start, WS_EX_CLIENTEDGE);
    let hwnd = window.0;
    attach_ok(hwnd, Placement::Rect(target));
    assert_attached(hwnd, mode, target);
    assert_ne!(
        window_rect(hwnd),
        client_rect(hwnd),
        "the border is still there"
    );
    as_wallpaper::detach(hwnd).unwrap();
}

#[test]
fn keep_placement_keeps_the_client_area() {
    let Some(mode) = desktop() else { return };
    let (start, _) = spots();
    let window = TestWindow::new(start, WINDOW_EX_STYLE(0));
    let hwnd = window.0;
    let before = client_rect(hwnd);
    let info = attach_ok(hwnd, Placement::Keep);
    assert_eq!(info.rect, before);
    assert_attached(hwnd, mode, before);
    as_wallpaper::detach(hwnd).unwrap();
}

#[test]
fn placement_and_input_change_from_another_thread() {
    let Some(mode) = desktop() else { return };
    let (start, target) = spots();
    let window = TestWindow::new(start, WINDOW_EX_STYLE(0));
    let hwnd = window.0;
    attach_ok(hwnd, Placement::Rect(start));
    assert_attached(hwnd, mode, start);

    let moved = std::thread::spawn(move || {
        let placed = as_wallpaper::set_placement(hwnd, Placement::Rect(target));
        let input = as_wallpaper::set_input(
            hwnd,
            InputOptions {
                mouse: true,
                keyboard: false,
            },
        );
        let bad = as_wallpaper::set_placement(hwnd, Placement::Monitor(MonitorSelector::Index(99)));
        (placed, input, bad)
    })
    .join()
    .unwrap();
    assert_eq!(moved, (Ok(()), Ok(()), Err(Error::MonitorNotFound)));
    let geometry = wait_for(
        hwnd,
        2000,
        |e| matches!(e, Event::Geometry { rect, .. } if *rect == target),
    );
    assert!(
        geometry.is_some(),
        "Geometry event after the posted placement"
    );
    assert_attached(hwnd, mode, target);
    assert!(as_wallpaper::state(hwnd).unwrap().input.mouse);

    let info = as_wallpaper::attach(
        hwnd,
        AttachOptions {
            placement: Placement::Rect(start),
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(info.rect, start);
    assert_attached(hwnd, mode, start);
    assert!(!as_wallpaper::state(hwnd).unwrap().input.mouse);
    as_wallpaper::detach(hwnd).unwrap();
}

#[test]
fn window_thread_calls_from_another_thread_are_refused() {
    setup();
    let (start, _) = spots();
    let window = TestWindow::new(start, WINDOW_EX_STYLE(0));
    let hwnd = window.0;
    let results = std::thread::spawn(move || {
        (
            as_wallpaper::attach(hwnd, AttachOptions::default()).err(),
            as_wallpaper::detach(hwnd).err(),
            as_wallpaper::set_level(hwnd, Level::Pinned).err(),
        )
    })
    .join()
    .unwrap();
    assert_eq!(
        results,
        (
            Some(Error::WrongThread),
            Some(Error::WrongThread),
            Some(Error::WrongThread)
        )
    );
    assert_eq!(as_wallpaper::state(hwnd), None);
}

#[test]
fn errors_for_bad_handles_and_unattached_windows() {
    setup();
    assert_eq!(
        as_wallpaper::attach(0, AttachOptions::default()).err(),
        Some(Error::InvalidWindow)
    );
    let (start, _) = spots();
    let window = TestWindow::new(start, WINDOW_EX_STYLE(0));
    let hwnd = window.0;
    assert_eq!(as_wallpaper::detach(hwnd), Err(Error::NotAttached));
    assert_eq!(
        as_wallpaper::set_placement(hwnd, Placement::Span),
        Err(Error::NotAttached)
    );
    assert_eq!(
        as_wallpaper::set_input(hwnd, InputOptions::default()),
        Err(Error::NotAttached)
    );
    assert_eq!(
        as_wallpaper::set_placement(0x7fff_0000, Placement::Span),
        Err(Error::InvalidWindow)
    );
    let missing = Placement::Monitor(MonitorSelector::Device("no such display".into()));
    let result = as_wallpaper::attach(
        hwnd,
        AttachOptions {
            placement: missing,
            ..Default::default()
        },
    );
    assert_eq!(result.err(), Some(Error::MonitorNotFound));
    assert_eq!(
        as_wallpaper::state(hwnd),
        None,
        "a refused attach leaves nothing behind"
    );
}

#[test]
fn pinned_level_stays_topmost_and_ignores_show_desktop_moves() {
    setup();
    let (start, _) = spots();
    let window = TestWindow::new(start, WINDOW_EX_STYLE(0));
    let hwnd = window.0;
    assert_eq!(
        as_wallpaper::set_level(hwnd, Level::Desktop)
            .err()
            .map(|e| matches!(e, Error::Unsupported(_))),
        Some(true)
    );

    as_wallpaper::set_level(hwnd, Level::Pinned).unwrap();
    assert_ne!(ex_style(hwnd) & WS_EX_TOPMOST.0, 0, "topmost");
    let state = as_wallpaper::state(hwnd).unwrap();
    assert_eq!(state.level, Level::Pinned);
    assert!(!state.attached);

    let before = window_rect(hwnd);
    unsafe {
        // Show Desktop minimises by moving windows to -32000.
        let _ = SetWindowPos(
            h(hwnd),
            None,
            -32000,
            -32000,
            0,
            0,
            SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
        );
        let _ = SetWindowPos(
            h(hwnd),
            Some(HWND_NOTOPMOST),
            0,
            0,
            0,
            0,
            SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
        );
    }
    assert_eq!(window_rect(hwnd), before, "the move was blocked");
    assert_ne!(ex_style(hwnd) & WS_EX_TOPMOST.0, 0, "still topmost");

    as_wallpaper::set_level(hwnd, Level::Normal).unwrap();
    assert_eq!(ex_style(hwnd) & WS_EX_TOPMOST.0, 0, "no longer topmost");
    assert_eq!(as_wallpaper::state(hwnd), None);
}

#[test]
fn closing_an_attached_window_emits_detached_not_lost() {
    let Some(_) = desktop() else { return };
    let (start, _) = spots();
    let window = TestWindow::new(start, WINDOW_EX_STYLE(0));
    let hwnd = window.0;
    attach_ok(hwnd, Placement::Keep);
    unsafe { DestroyWindow(h(hwnd)).unwrap() };
    // The host closed it; explorer is still running, so this is no loss.
    let detached = wait_for(hwnd, 2000, |e| matches!(e, Event::Detached { .. }));
    assert!(
        detached.is_some(),
        "Detached after the host destroyed the window"
    );
    assert_eq!(as_wallpaper::state(hwnd), None);
    drop(window);
}

fn placement_of(hwnd: isize) -> WINDOWPLACEMENT {
    let mut placement = WINDOWPLACEMENT {
        length: std::mem::size_of::<WINDOWPLACEMENT>() as u32,
        ..Default::default()
    };
    unsafe { GetWindowPlacement(h(hwnd), &mut placement).unwrap() };
    placement
}

fn detach_ok(hwnd: isize) {
    as_wallpaper::detach(hwnd).unwrap();
    pump(50);
    assert_eq!(
        as_wallpaper::state(hwnd),
        None,
        "nothing left in the registry"
    );
}

fn rect_of(r: RECT) -> Rect {
    Rect::new(r.left, r.top, r.right - r.left, r.bottom - r.top)
}

#[test]
fn a_maximised_window_comes_back_maximised_without_activation() {
    let Some(_) = desktop() else { return };
    let (start, small) = spots();
    let window = TestWindow::new(start, WINDOW_EX_STYLE(0));
    let hwnd = window.0;
    unsafe {
        let _ = ShowWindow(h(hwnd), SW_MAXIMIZE);
    }
    pump(100);
    let before = placement_of(hwnd);
    let maximised = window_rect(hwnd);
    attach_ok(hwnd, Placement::Rect(small));
    assert_eq!(
        style(hwnd) & WS_MAXIMIZE.0,
        0,
        "not maximised while attached"
    );
    // A child is never the foreground window, so an activating detach would
    // change this.
    let foreground = unsafe { GetForegroundWindow() };
    assert_ne!(foreground.0 as isize, hwnd);
    detach_ok(hwnd);
    assert_eq!(
        unsafe { GetForegroundWindow() },
        foreground,
        "detach does not activate"
    );
    assert!(unsafe { IsZoomed(h(hwnd)) }.as_bool(), "maximised again");
    assert_eq!(window_rect(hwnd), maximised, "at the maximised rect");
    assert_eq!(
        placement_of(hwnd).rcNormalPosition,
        before.rcNormalPosition,
        "restore-down size kept"
    );
    // Restore down: back to the normal rect (the primary work area starts
    // at the screen origin, so workspace and screen coordinates agree).
    unsafe {
        let _ = ShowWindow(h(hwnd), SW_RESTORE);
    }
    pump(100);
    assert!(!unsafe { IsZoomed(h(hwnd)) }.as_bool());
    assert_eq!(window_rect(hwnd), rect_of(before.rcNormalPosition));
}

#[test]
fn a_hidden_maximised_window_stays_hidden_and_shows_maximised() {
    let Some(_) = desktop() else { return };
    let (start, small) = spots();
    let window = TestWindow::new(start, WINDOW_EX_STYLE(0));
    let hwnd = window.0;
    unsafe {
        let _ = ShowWindow(h(hwnd), SW_MAXIMIZE);
    }
    pump(100);
    let maximised = window_rect(hwnd);
    attach_ok(hwnd, Placement::Rect(small));
    unsafe {
        let _ = ShowWindow(h(hwnd), SW_HIDE);
    }
    pump(50);
    detach_ok(hwnd);
    assert!(
        !unsafe { IsWindowVisible(h(hwnd)) }.as_bool(),
        "still hidden"
    );
    unsafe {
        let _ = ShowWindow(h(hwnd), SW_SHOWNA);
    }
    pump(100);
    assert!(unsafe { IsZoomed(h(hwnd)) }.as_bool(), "shows maximised");
    assert_eq!(window_rect(hwnd), maximised);
}

#[test]
fn an_owned_window_gets_its_owner_back() {
    let Some(_) = desktop() else { return };
    let (start, small) = spots();
    let owner = TestWindow::new(start, WINDOW_EX_STYLE(0));
    let owned = TestWindow::new(small, WINDOW_EX_STYLE(0));
    unsafe {
        SetWindowLongPtrW(h(owned.0), GWLP_HWNDPARENT, owner.0);
    }
    attach_ok(owned.0, Placement::Keep);
    detach_ok(owned.0);
    let back = unsafe { GetWindow(h(owned.0), GW_OWNER) }.unwrap_or_default();
    assert_eq!(back.0 as isize, owner.0);
}

#[test]
fn a_minimised_window_is_refused() {
    let Some(_) = desktop() else { return };
    let (start, _) = spots();
    let window = TestWindow::new(start, WINDOW_EX_STYLE(0));
    unsafe {
        let _ = ShowWindow(h(window.0), SW_SHOWMINNOACTIVE);
    }
    pump(100);
    let result = as_wallpaper::attach(window.0, AttachOptions::default());
    assert!(
        matches!(result, Err(Error::InvalidArgument(_))),
        "{result:?}"
    );
    assert_eq!(as_wallpaper::state(window.0), None);
}

#[test]
fn a_pin_lifted_while_attached_leaves_no_topmost_after_detach() {
    let Some(_) = desktop() else { return };
    let (start, _) = spots();
    let window = TestWindow::new(start, WINDOW_EX_STYLE(0));
    let hwnd = window.0;
    as_wallpaper::set_level(hwnd, Level::Pinned).unwrap();
    assert_ne!(ex_style(hwnd) & WS_EX_TOPMOST.0, 0, "pinned is topmost");
    attach_ok(hwnd, Placement::Keep);
    as_wallpaper::set_level(hwnd, Level::Normal).unwrap();
    detach_ok(hwnd);
    assert_eq!(ex_style(hwnd) & WS_EX_TOPMOST.0, 0, "the pin left nothing");
}

#[test]
fn a_window_whose_thread_exits_is_reported_detached() {
    let Some(_) = desktop() else { return };
    let (start, _) = spots();
    let hwnd = std::thread::spawn(move || {
        let window = TestWindow::new(start, WINDOW_EX_STYLE(0));
        attach_ok(window.0, Placement::Keep);
        let hwnd = window.0;
        // The thread ends without destroying its window: Windows does.
        std::mem::forget(window);
        hwnd
    })
    .join()
    .unwrap();
    let detached = wait_for(hwnd, 3000, |e| matches!(e, Event::Detached { .. }));
    assert!(
        detached.is_some(),
        "Detached after the window thread exited"
    );
    assert_eq!(as_wallpaper::state(hwnd), None);
}

#[test]
fn init_again_replaces_the_sink() {
    let Some(_) = desktop() else { return };
    static SECOND: AtomicUsize = AtomicUsize::new(0);
    as_wallpaper::init(|event: Event| {
        SECOND.fetch_add(1, Ordering::SeqCst);
        EVENTS.lock().unwrap().push(event);
    })
    .unwrap();
    let (start, _) = spots();
    let window = TestWindow::new(start, WINDOW_EX_STYLE(0));
    attach_ok(window.0, Placement::Keep);
    as_wallpaper::detach(window.0).unwrap();
    assert!(
        SECOND.load(Ordering::SeqCst) >= 2,
        "Attached and Detached reached the new sink"
    );
}

#[test]
fn monitors_capabilities_and_dump() {
    setup();
    let monitors = as_wallpaper::monitors().unwrap();
    assert!(!monitors.is_empty());
    assert_eq!(monitors.iter().filter(|m| m.primary).count(), 1);
    assert!(monitors[0].primary, "primary first");
    assert!(monitors
        .iter()
        .all(|m| m.scale >= 1.0 && m.rect.width > 0 && !m.device.is_empty()));

    let caps = as_wallpaper::capabilities();
    assert!(caps.build >= 10240, "build {}", caps.build);
    assert_eq!(caps.supported, caps.mode.is_some());

    let dump = as_wallpaper::dump_desktop();
    assert!(
        dump.contains("build:") && dump.contains("mode:") && dump.contains("monitors:"),
        "{dump}"
    );
    if caps.mode.is_some() {
        assert!(dump.contains("progman tree"), "{dump}");
    }
    let _ = as_wallpaper::visibility();
}

#[test]
fn repaint_and_icon_state_read() {
    let Some(mode) = desktop() else { return };
    // Classic repaint re-applies the wallpaper, which a test must not do.
    if mode == DesktopMode::Raised {
        as_wallpaper::repaint_desktop().unwrap();
    }
    as_wallpaper::desktop_icons_visible().unwrap();
}

/// Toggles the desktop icons and back. Run only on request:
/// `cargo test --test layer -- --ignored --test-threads=1`.
#[test]
#[ignore = "toggles the desktop icons"]
fn icons_toggle_and_restore() {
    let Some(_) = desktop() else { return };
    let wait_until = |want: bool| {
        let end = Instant::now() + Duration::from_secs(3);
        while as_wallpaper::desktop_icons_visible().unwrap() != want && Instant::now() < end {
            pump(50);
        }
        as_wallpaper::desktop_icons_visible().unwrap() == want
    };
    let original = as_wallpaper::desktop_icons_visible().unwrap();
    as_wallpaper::set_desktop_icons_visible(!original).unwrap();
    let toggled = wait_until(!original);
    as_wallpaper::set_desktop_icons_visible(original).unwrap();
    let restored = wait_until(original);
    assert!(toggled && restored);
}
