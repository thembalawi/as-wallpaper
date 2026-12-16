//! Input and visibility through the public API, against the live desktop.
//!
//! When the API reports `Error::Unsupported`, the tests skip with a message
//! instead of failing. Lower-level checks of the scan and of the hooks on a
//! pumping thread live next to the code in `src/sys/scan.rs` and
//! `src/sys/hooks.rs`, because they need crate-private functions.
#![cfg(windows)]

use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use as_wallpaper::{
    AttachOptions, Error, Event, InputEvent, InputOptions, MouseButton, Placement, Reasons,
};

type Events = Arc<Mutex<Vec<Event>>>;

fn events() -> Option<Events> {
    static EVENTS: OnceLock<Option<Events>> = OnceLock::new();
    EVENTS
        .get_or_init(|| {
            let events: Events = Arc::default();
            let sink = events.clone();
            match as_wallpaper::init(move |event: Event| sink.lock().unwrap().push(event)) {
                Ok(()) => Some(events),
                Err(Error::Unsupported(why)) => {
                    eprintln!("skipped: {why}");
                    None
                }
                Err(error) => panic!("init failed: {error}"),
            }
        })
        .clone()
}

const HIDING: Reasons = Reasons(
    Reasons::FULLSCREEN.0 | Reasons::COVERED.0 | Reasons::LOCKED.0 | Reasons::DISPLAY_OFF.0,
);

#[test]
fn visibility_reports_one_sane_entry_per_monitor() {
    if events().is_none() {
        return;
    }
    let monitors = as_wallpaper::monitors().expect("monitors");
    assert!(!monitors.is_empty());

    let deadline = Instant::now() + Duration::from_secs(3);
    let entries = loop {
        let entries = as_wallpaper::visibility();
        if entries.len() == monitors.len() || Instant::now() > deadline {
            break entries;
        }
        std::thread::sleep(Duration::from_millis(100));
    };

    assert_eq!(entries.len(), monitors.len(), "one entry per monitor");
    for entry in &entries {
        assert!(
            monitors
                .iter()
                .any(|monitor| monitor.device == entry.monitor),
            "unknown monitor {}",
            entry.monitor
        );
        assert_eq!(entry.visible, entry.reasons.0 & HIDING.0 == 0, "{entry:?}");
        assert!(entry.hwnds.iter().all(|hwnd| *hwnd != 0));
        assert_eq!(
            entry.reasons.0 & !Reasons::ALL.iter().fold(0, |all, (flag, _)| all | flag.0),
            0,
            "unknown flag"
        );
    }
}

mod window {
    use windows::core::w;
    use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
    use windows::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, PeekMessageW,
        RegisterClassExW, TranslateMessage, MSG, PM_REMOVE, WINDOW_EX_STYLE, WNDCLASSEXW, WS_POPUP,
        WS_VISIBLE,
    };

    unsafe extern "system" fn procedure(
        window: HWND,
        message: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        unsafe { DefWindowProcW(window, message, wparam, lparam) }
    }

    pub fn create(x: i32, y: i32, width: i32, height: i32) -> isize {
        unsafe {
            let instance = GetModuleHandleW(None).unwrap();
            let class = WNDCLASSEXW {
                cbSize: size_of::<WNDCLASSEXW>() as u32,
                lpfnWndProc: Some(procedure),
                hInstance: instance.into(),
                lpszClassName: w!("AsWallpaperInputTest"),
                ..Default::default()
            };
            RegisterClassExW(&class);
            let window = CreateWindowExW(
                WINDOW_EX_STYLE(0),
                w!("AsWallpaperInputTest"),
                w!("as-wallpaper input test"),
                WS_POPUP | WS_VISIBLE,
                x,
                y,
                width,
                height,
                None,
                None,
                Some(instance.into()),
                None,
            )
            .unwrap();
            window.0 as isize
        }
    }

    pub fn destroy(window: isize) {
        let _ = unsafe { DestroyWindow(HWND(window as *mut _)) };
    }

    pub fn pump(ms: u64) {
        let deadline = std::time::Instant::now() + std::time::Duration::from_millis(ms);
        let mut message = MSG::default();
        while std::time::Instant::now() < deadline {
            unsafe {
                while PeekMessageW(&mut message, None, 0, 0, PM_REMOVE).as_bool() {
                    let _ = TranslateMessage(&message);
                    DispatchMessageW(&message);
                }
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
    }
}

/// Moves the cursor and clicks: run only when asked
/// (`cargo test --test input -- --ignored`). Needs the desktop uncovered at
/// the bottom right of the primary monitor's work area. The cursor is put back.
#[test]
#[ignore = "moves the cursor and clicks the desktop"]
fn a_click_on_an_attached_window_is_delivered_once_in_client_coordinates() {
    use windows::Win32::Foundation::POINT;
    use windows::Win32::UI::Input::KeyboardAndMouse::{
        SendInput, INPUT, INPUT_0, INPUT_MOUSE, MOUSEEVENTF_LEFTDOWN, MOUSEEVENTF_LEFTUP,
        MOUSEINPUT,
    };
    use windows::Win32::UI::WindowsAndMessaging::{GetCursorPos, SetCursorPos};

    let Some(events) = events() else {
        return;
    };
    let primary = as_wallpaper::monitors()
        .unwrap()
        .into_iter()
        .find(|monitor| monitor.primary)
        .unwrap();
    let (width, height) = (240, 160);
    let x = primary.work_area.right() - width - 40;
    let y = primary.work_area.bottom() - height - 40;

    let hwnd = std::thread::spawn(move || {
        let hwnd = window::create(x, y, width, height);
        window::pump(100);
        as_wallpaper::attach(
            hwnd,
            AttachOptions {
                placement: Placement::Keep,
                input: InputOptions {
                    mouse: true,
                    keyboard: false,
                },
            },
        )
        .expect("attach");
        window::pump(300);

        let mut saved = POINT::default();
        unsafe { GetCursorPos(&mut saved).unwrap() };
        unsafe { SetCursorPos(x + 30, y + 20).unwrap() };
        window::pump(100);
        let button = |flags| INPUT {
            r#type: INPUT_MOUSE,
            Anonymous: INPUT_0 {
                mi: MOUSEINPUT {
                    dwFlags: flags,
                    ..Default::default()
                },
            },
        };
        unsafe {
            SendInput(
                &[button(MOUSEEVENTF_LEFTDOWN), button(MOUSEEVENTF_LEFTUP)],
                size_of::<INPUT>() as i32,
            )
        };
        window::pump(300);
        unsafe { SetCursorPos(saved.x, saved.y).unwrap() };
        window::pump(100);

        as_wallpaper::detach(hwnd).expect("detach");
        window::destroy(hwnd);
        hwnd
    })
    .join()
    .unwrap();

    let received: Vec<InputEvent> = events
        .lock()
        .unwrap()
        .iter()
        .filter_map(|event| match event {
            Event::Input {
                hwnd: target,
                event,
            } if *target == hwnd => Some(event.clone()),
            _ => None,
        })
        .collect();
    let downs: Vec<_> = received
        .iter()
        .filter(|event| matches!(event, InputEvent::MouseDown { .. }))
        .collect();
    assert_eq!(downs.len(), 1, "{received:?}");
    assert!(
        matches!(
            downs[0],
            InputEvent::MouseDown {
                x: 30,
                y: 20,
                button: MouseButton::Left,
                click_count: 1,
                ..
            }
        ),
        "{received:?}"
    );
    assert!(
        received
            .iter()
            .any(|event| matches!(event, InputEvent::MouseUp { x: 30, y: 20, .. })),
        "{received:?}"
    );
}
