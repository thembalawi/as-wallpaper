//! A plain Win32 window attached to the primary monitor, printing every
//! event, for manual testing: `cargo run --example raw -- [seconds]` (default
//! 30). It paints with GDI, which a raised desktop (Windows 11 24H2 and later)
//! does not show: use it to watch events, the tree dump and recovery. A host
//! that should be seen renders with the GPU (a browser engine, Direct3D).

#[cfg(windows)]
fn main() {
    app::main();
}

#[cfg(not(windows))]
fn main() {
    eprintln!("this example creates a Win32 window; it has nothing to show on this system");
}

#[cfg(windows)]
mod app {
    use std::sync::mpsc;
    use std::time::{Duration, Instant};

    use as_wallpaper::{AttachOptions, Event, InputOptions, MonitorSelector, Placement};
    use windows::core::w;
    use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, WPARAM};
    use windows::Win32::Graphics::Gdi::{
        BeginPaint, CreateSolidBrush, DeleteObject, EndPaint, FillRect, PAINTSTRUCT,
    };
    use windows::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows::Win32::UI::HiDpi::{
        SetProcessDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
    };
    use windows::Win32::UI::WindowsAndMessaging::*;

    unsafe extern "system" fn wndproc(
        hwnd: HWND,
        msg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        if msg == WM_PAINT {
            let mut ps = PAINTSTRUCT::default();
            let dc = BeginPaint(hwnd, &mut ps);
            let brush = CreateSolidBrush(COLORREF(0x0040_2010));
            FillRect(dc, &ps.rcPaint, brush);
            let _ = DeleteObject(brush.into());
            let _ = EndPaint(hwnd, &ps);
            return LRESULT(0);
        }
        DefWindowProcW(hwnd, msg, wparam, lparam)
    }

    fn create_window() -> isize {
        unsafe {
            let instance = GetModuleHandleW(None).expect("module handle");
            let class = w!("as_wallpaper_raw_example");
            let wc = WNDCLASSW {
                lpfnWndProc: Some(wndproc),
                hInstance: instance.into(),
                lpszClassName: class,
                ..Default::default()
            };
            RegisterClassW(&wc);
            let hwnd = CreateWindowExW(
                WINDOW_EX_STYLE(0),
                class,
                w!("as-wallpaper raw example"),
                WS_POPUP,
                0,
                0,
                640,
                360,
                None,
                None,
                Some(instance.into()),
                None,
            )
            .expect("window");
            let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
            hwnd.0 as isize
        }
    }

    pub fn main() {
        let seconds: u64 = std::env::args()
            .nth(1)
            .and_then(|s| s.parse().ok())
            .unwrap_or(30);
        unsafe {
            let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        }
        let (events, received) = mpsc::channel();
        as_wallpaper::init(move |event: Event| {
            let _ = events.send(event);
        })
        .expect("init");
        println!("{:?}", as_wallpaper::capabilities());
        for monitor in as_wallpaper::monitors().unwrap_or_default() {
            println!("{monitor:?}");
        }

        let hwnd = create_window();
        let options = AttachOptions {
            placement: Placement::Monitor(MonitorSelector::Primary),
            input: InputOptions {
                mouse: true,
                keyboard: true,
            },
        };
        match as_wallpaper::attach(hwnd, options) {
            Ok(info) => println!("attached {hwnd:#x}: {info:?}"),
            Err(error) => {
                eprintln!("attach failed: {error}\n{}", as_wallpaper::dump_desktop());
                return;
            }
        }
        println!("{}", as_wallpaper::dump_desktop());

        let end = Instant::now() + Duration::from_secs(seconds);
        let mut msg = MSG::default();
        let mut lost = false;
        while Instant::now() < end && !lost {
            unsafe {
                while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                    let _ = TranslateMessage(&msg);
                    DispatchMessageW(&msg);
                }
            }
            while let Ok(event) = received.try_recv() {
                lost |= matches!(event, Event::Lost { hwnd: h, .. } if h == hwnd);
                println!("{event:?}");
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        if lost {
            println!("the window was destroyed; a real host recreates it and attaches again");
            return;
        }
        match as_wallpaper::detach(hwnd) {
            Ok(()) => println!("detached"),
            Err(error) => eprintln!("detach failed: {error}"),
        }
        while let Ok(event) = received.try_recv() {
            println!("{event:?}");
        }
    }
}
