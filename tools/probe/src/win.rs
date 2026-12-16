//! Desktop probe: inspects the Windows desktop layer and tests raised-desktop
//! attach with a plain window, for manual checks. Not published; it shows
//! windows on the screen, so run it only by hand:
//!
//!   cargo run -p probe -- <command>
//!
//!   probe tree                 print build, desktop mode and the window tree
//!   probe plain [classic]      attach a small magenta window, verify, force a
//!                              WorkerW rebuild, verify again, detach
//!   probe attach <hwnd>        attach another process's window (raised path)
//!   probe detach <hwnd>        undo `attach`

use std::time::{Duration, Instant};

use windows::core::{w, BOOL, PCWSTR};
use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    BeginPaint, BitBlt, ClientToScreen, CreateCompatibleBitmap, CreateCompatibleDC, CreateDCW,
    CreateSolidBrush, DeleteDC, DeleteObject, EndPaint, EnumDisplayMonitors, FillRect,
    GetMonitorInfoW, GetPixel, RedrawWindow, SelectObject, CAPTUREBLT, HBRUSH, HDC, HMONITOR,
    MONITORINFO, PAINTSTRUCT, RDW_ALLCHILDREN, RDW_ERASE, RDW_INVALIDATE, RDW_UPDATENOW, SRCCOPY,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Registry::{RegGetValueW, HKEY_LOCAL_MACHINE, RRF_RT_REG_SZ};
use windows::Win32::UI::HiDpi::{
    SetProcessDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
};
use windows::Win32::UI::WindowsAndMessaging::*;

const MAGENTA: u32 = 0x00FF00FF; // COLORREF is 0x00BBGGRR

fn class_name(hwnd: HWND) -> String {
    let mut buf = [0u16; 256];
    let n = unsafe { GetClassNameW(hwnd, &mut buf) };
    String::from_utf16_lossy(&buf[..n as usize])
}

fn style(hwnd: HWND) -> u32 {
    unsafe { GetWindowLongPtrW(hwnd, GWL_STYLE) as u32 }
}

fn ex_style(hwnd: HWND) -> u32 {
    unsafe { GetWindowLongPtrW(hwnd, GWL_EXSTYLE) as u32 }
}

fn rect(hwnd: HWND) -> RECT {
    let mut r = RECT::default();
    let _ = unsafe { GetWindowRect(hwnd, &mut r) };
    r
}

fn get(hwnd: HWND, cmd: GET_WINDOW_CMD) -> HWND {
    unsafe { GetWindow(hwnd, cmd) }.unwrap_or_default()
}

fn children(parent: HWND) -> Vec<HWND> {
    let mut out = Vec::new();
    let mut child = get(parent, GW_CHILD);
    while !child.is_invalid() {
        out.push(child);
        child = get(child, GW_HWNDNEXT);
    }
    out
}

fn describe(hwnd: HWND) -> String {
    let r = rect(hwnd);
    format!(
        "{:#x} {:<24} style={:#010x} ex={:#010x} visible={} rect=({},{})-({},{})",
        hwnd.0 as usize,
        class_name(hwnd),
        style(hwnd),
        ex_style(hwnd),
        unsafe { IsWindowVisible(hwnd) }.as_bool(),
        r.left,
        r.top,
        r.right,
        r.bottom
    )
}

fn build() -> String {
    let mut buf = [0u16; 64];
    let mut size = (buf.len() * 2) as u32;
    let status = unsafe {
        RegGetValueW(
            HKEY_LOCAL_MACHINE,
            w!("SOFTWARE\\Microsoft\\Windows NT\\CurrentVersion"),
            w!("CurrentBuild"),
            RRF_RT_REG_SZ,
            None,
            Some(buf.as_mut_ptr().cast()),
            Some(&mut size),
        )
    };
    if status.is_err() {
        return "unknown".into();
    }
    String::from_utf16_lossy(&buf[..(size as usize / 2).saturating_sub(1)])
}

fn progman() -> HWND {
    unsafe { FindWindowW(w!("Progman"), PCWSTR::null()) }.unwrap_or_default()
}

fn is_raised(progman: HWND) -> bool {
    ex_style(progman) & WS_EX_NOREDIRECTIONBITMAP.0 != 0
}

fn find_child(parent: HWND, class: PCWSTR) -> HWND {
    unsafe { FindWindowExW(Some(parent), None, class, PCWSTR::null()) }.unwrap_or_default()
}

unsafe extern "system" fn collect_top_level(hwnd: HWND, out: LPARAM) -> BOOL {
    let out = &mut *(out.0 as *mut Vec<HWND>);
    let class = class_name(hwnd);
    if class == "WorkerW" || class == "Progman" {
        out.push(hwnd);
    }
    BOOL(1)
}

fn tree() {
    let progman = progman();
    println!("build: {}", build());
    println!("progman: {}", describe(progman));
    println!(
        "raised (WS_EX_NOREDIRECTIONBITMAP on Progman): {}",
        is_raised(progman)
    );
    println!("progman children (top of z-order first):");
    for child in children(progman) {
        println!("  {}", describe(child));
        for grandchild in children(child) {
            println!("    {}", describe(grandchild));
        }
    }
    let mut top = Vec::new();
    unsafe {
        let _ = EnumWindows(Some(collect_top_level), LPARAM(&mut top as *mut _ as isize));
    }
    println!("top-level Progman/WorkerW windows:");
    for hwnd in top {
        let defview = !find_child(hwnd, w!("SHELLDLL_DefView")).is_invalid();
        println!("  {} holds_defview={}", describe(hwnd), defview);
    }
}

fn pump_for(duration: Duration) {
    let end = Instant::now() + duration;
    let mut msg = MSG::default();
    while Instant::now() < end {
        unsafe {
            while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn find_raised_workerw(progman: HWND) -> HWND {
    for attempt in 0..8 {
        let workerw = find_child(progman, w!("WorkerW"));
        if !workerw.is_invalid() {
            println!(
                "  workerw found after {attempt} posts: {:#x}",
                workerw.0 as usize
            );
            return workerw;
        }
        unsafe {
            let _ = PostMessageW(Some(progman), 0x052C, WPARAM(0xD), LPARAM(1));
        }
        pump_for(Duration::from_millis(250));
    }
    HWND::default()
}

fn attach_raised(hwnd: HWND, screen: RECT) -> bool {
    let layered = std::env::var("PROBE_NO_LAYERED").is_err();
    let progman = progman();
    let workerw = find_raised_workerw(progman);
    let defview = find_child(progman, w!("SHELLDLL_DefView"));
    println!(
        "  defview={:#x} workerw={:#x}",
        defview.0 as usize, workerw.0 as usize
    );
    unsafe {
        let new_style = (style(hwnd) | WS_CHILD.0) & !(WS_POPUP.0 | WS_CAPTION.0 | WS_THICKFRAME.0);
        SetWindowLongPtrW(hwnd, GWL_STYLE, new_style as isize);
        let new_ex = (ex_style(hwnd) | WS_EX_TOOLWINDOW.0 | WS_EX_NOACTIVATE.0)
            & !(WS_EX_APPWINDOW.0 | WS_EX_WINDOWEDGE.0);
        let already_layered = ex_style(hwnd) & WS_EX_LAYERED.0 != 0;
        let ex = if layered {
            new_ex | WS_EX_LAYERED.0
        } else {
            new_ex
        };
        SetWindowLongPtrW(hwnd, GWL_EXSTYLE, ex as isize);
        if !layered {
            println!("  not layered (PROBE_NO_LAYERED)");
        } else if !already_layered {
            match SetLayeredWindowAttributes(hwnd, COLORREF(0), 255, LWA_ALPHA) {
                Ok(()) => println!("  SetLayeredWindowAttributes: ok"),
                Err(e) => println!("  SetLayeredWindowAttributes: FAILED {e}"),
            }
        } else {
            println!("  already layered: left as is");
        }
        let into_workerw = std::env::var("PROBE_PARENT").as_deref() == Ok("workerw");
        let parent = if into_workerw { workerw } else { progman };
        println!(
            "  parent: {}",
            if into_workerw { "WorkerW" } else { "Progman" }
        );
        if let Err(e) = SetParent(hwnd, Some(parent)) {
            println!("  SetParent FAILED {e}");
            return false;
        }
        let mut origin = POINT::default();
        let _ = ClientToScreen(parent, &mut origin);
        let x = screen.left - origin.x;
        let y = screen.top - origin.y;
        if let Err(e) = SetWindowPos(
            hwnd,
            if into_workerw { None } else { Some(defview) },
            x,
            y,
            screen.right - screen.left,
            screen.bottom - screen.top,
            SWP_NOACTIVATE | SWP_SHOWWINDOW,
        ) {
            println!("  SetWindowPos FAILED {e}");
        }
        ensure_workerw_bottom(progman);
    }
    true
}

fn ensure_workerw_bottom(progman: HWND) {
    let kids = children(progman);
    if let Some(last) = kids.last() {
        if class_name(*last) != "WorkerW" {
            let workerw = find_child(progman, w!("WorkerW"));
            if !workerw.is_invalid() {
                println!("  moving WorkerW to the bottom");
                unsafe {
                    let _ = SetWindowPos(
                        workerw,
                        Some(HWND_BOTTOM),
                        0,
                        0,
                        0,
                        0,
                        SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
                    );
                }
            }
        }
    }
}

fn pixel(x: i32, y: i32) -> u32 {
    // CAPTUREBLT includes layered windows, which a plain GetPixel on the
    // screen DC leaves out.
    unsafe {
        let screen = CreateDCW(w!("DISPLAY"), PCWSTR::null(), PCWSTR::null(), None);
        let memory = CreateCompatibleDC(Some(screen));
        let bitmap = CreateCompatibleBitmap(screen, 1, 1);
        let old = SelectObject(memory, bitmap.into());
        let _ = BitBlt(memory, 0, 0, 1, 1, Some(screen), x, y, SRCCOPY | CAPTUREBLT);
        let color = GetPixel(memory, 0, 0);
        SelectObject(memory, old);
        let _ = DeleteObject(bitmap.into());
        let _ = DeleteDC(memory);
        let _ = DeleteDC(screen);
        color.0
    }
}

/// Reads screen pixels through DXGI Desktop Duplication, which sees the
/// composed output, including the raised desktop layer that GDI reads miss.
fn screen_pixels(points: &[(i32, i32)]) -> Option<Vec<u32>> {
    use windows::core::Interface;
    use windows::Win32::Foundation::HMODULE;
    use windows::Win32::Graphics::Direct3D::D3D_DRIVER_TYPE_UNKNOWN;
    use windows::Win32::Graphics::Direct3D11::*;
    use windows::Win32::Graphics::Dxgi::*;
    let (px, py) = points[0];
    unsafe {
        let factory: IDXGIFactory1 = CreateDXGIFactory1().ok()?;
        let mut adapter_index = 0;
        while let Ok(adapter) = factory.EnumAdapters1(adapter_index) {
            adapter_index += 1;
            let mut output_index = 0;
            while let Ok(output) = adapter.EnumOutputs(output_index) {
                output_index += 1;
                let desc = output.GetDesc().ok()?;
                let r = desc.DesktopCoordinates;
                if px < r.left || px >= r.right || py < r.top || py >= r.bottom {
                    continue;
                }
                let mut device = None;
                let mut context = None;
                D3D11CreateDevice(
                    &adapter,
                    D3D_DRIVER_TYPE_UNKNOWN,
                    HMODULE::default(),
                    D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                    None,
                    D3D11_SDK_VERSION,
                    Some(&mut device),
                    None,
                    Some(&mut context),
                )
                .ok()?;
                let device = device?;
                let context = context?;
                let output1: IDXGIOutput1 = output.cast().ok()?;
                let duplication = output1.DuplicateOutput(&device).ok()?;
                let mut info = DXGI_OUTDUPL_FRAME_INFO::default();
                let mut resource = None;
                let mut got = false;
                for _ in 0..20 {
                    if duplication
                        .AcquireNextFrame(250, &mut info, &mut resource)
                        .is_ok()
                    {
                        if info.LastPresentTime != 0 && resource.is_some() {
                            got = true;
                            break;
                        }
                        let _ = duplication.ReleaseFrame();
                    }
                }
                if !got {
                    return None;
                }
                let texture: ID3D11Texture2D = resource?.cast().ok()?;
                let mut tdesc = D3D11_TEXTURE2D_DESC::default();
                texture.GetDesc(&mut tdesc);
                tdesc.Usage = D3D11_USAGE_STAGING;
                tdesc.BindFlags = 0;
                tdesc.CPUAccessFlags = D3D11_CPU_ACCESS_READ.0 as u32;
                tdesc.MiscFlags = 0;
                let mut staging = None;
                device
                    .CreateTexture2D(&tdesc, None, Some(&mut staging))
                    .ok()?;
                let staging = staging?;
                context.CopyResource(&staging, &texture);
                let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
                context
                    .Map(&staging, 0, D3D11_MAP_READ, 0, Some(&mut mapped))
                    .ok()?;
                let base = mapped.pData as *const u8;
                let out = points
                    .iter()
                    .map(|&(x, y)| {
                        let p = base.add(
                            (y - r.top) as usize * mapped.RowPitch as usize
                                + (x - r.left) as usize * 4,
                        );
                        let (b, g, red) = (*p as u32, *p.add(1) as u32, *p.add(2) as u32);
                        (b << 16) | (g << 8) | red
                    })
                    .collect();
                context.Unmap(&staging, 0);
                let _ = duplication.ReleaseFrame();
                return Some(out);
            }
        }
        None
    }
}

fn verify(label: &str, hwnd: HWND, screen: RECT) -> bool {
    let progman = progman();
    let alive = unsafe { IsWindow(Some(hwnd)) }.as_bool();
    let parent = unsafe { GetParent(hwnd) }.unwrap_or_default();
    let above = get(hwnd, GW_HWNDPREV);
    let order: Vec<String> = children(progman).iter().map(|h| class_name(*h)).collect();
    let mut points = Vec::new();
    for i in 0..5 {
        for j in 0..5 {
            points.push((screen.left + 20 + i * 40, screen.top + 20 + j * 40));
        }
    }
    let total = points.len();
    let magenta = match screen_pixels(&points) {
        Some(colors) => colors.iter().filter(|c| **c == MAGENTA).count(),
        None => {
            println!("  desktop duplication unavailable");
            0
        }
    };
    let cx = (screen.left + screen.right) / 2;
    let cy = (screen.top + screen.bottom) / 2;
    let px = if magenta * 2 > total {
        MAGENTA
    } else {
        pixel(cx, cy)
    };
    println!("  magenta samples: {magenta}/{total}");
    println!(
        "  window: {} paints={}",
        describe(hwnd),
        PAINTS.load(std::sync::atomic::Ordering::SeqCst)
    );
    let ok = alive
        && parent == progman
        && class_name(above) == "SHELLDLL_DefView"
        && order.last().map(String::as_str) == Some("WorkerW")
        && px == MAGENTA;
    println!(
        "[{label}] alive={alive} parent_is_progman={} above={} progman_children={order:?} pixel({cx},{cy})={px:#08x} magenta={} => {}",
        parent == progman,
        class_name(above),
        px == MAGENTA,
        if ok { "PASS" } else { "FAIL" }
    );
    ok
}

unsafe extern "system" fn plain_wndproc(hwnd: HWND, msg: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    if msg == WM_PAINT {
        let mut ps = PAINTSTRUCT::default();
        let dc = BeginPaint(hwnd, &mut ps);
        let brush = CreateSolidBrush(COLORREF(MAGENTA));
        FillRect(dc, &ps.rcPaint, brush);
        let _ = DeleteObject(brush.into());
        let _ = EndPaint(hwnd, &ps);
        PAINTS.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        return LRESULT(0);
    }
    DefWindowProcW(hwnd, msg, w, l)
}

static PAINTS: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);

fn create_plain(screen: RECT) -> HWND {
    unsafe {
        let instance = GetModuleHandleW(None).unwrap();
        let class = WNDCLASSW {
            lpfnWndProc: Some(plain_wndproc),
            hInstance: instance.into(),
            lpszClassName: w!("as_wallpaper_probe"),
            hbrBackground: HBRUSH(CreateSolidBrush(COLORREF(MAGENTA)).0),
            ..Default::default()
        };
        RegisterClassW(&class);
        CreateWindowExW(
            WINDOW_EX_STYLE(0),
            w!("as_wallpaper_probe"),
            w!("as-wallpaper probe"),
            if std::env::var("PROBE_HIDDEN").is_ok() {
                WS_POPUP
            } else {
                WS_POPUP | WS_VISIBLE
            },
            screen.left,
            screen.top,
            screen.right - screen.left,
            screen.bottom - screen.top,
            None,
            None,
            Some(instance.into()),
            None,
        )
        .unwrap()
    }
}

fn desktop_visible_at(x: i32, y: i32) -> bool {
    let hit = unsafe { WindowFromPoint(POINT { x, y }) };
    let root = unsafe { GetAncestor(hit, GA_ROOT) };
    matches!(class_name(root).as_str(), "Progman" | "WorkerW")
}

unsafe extern "system" fn collect_monitor(
    monitor: HMONITOR,
    _: HDC,
    _: *mut RECT,
    out: LPARAM,
) -> BOOL {
    let out = &mut *(out.0 as *mut Vec<RECT>);
    let mut info = MONITORINFO {
        cbSize: std::mem::size_of::<MONITORINFO>() as u32,
        ..Default::default()
    };
    if GetMonitorInfoW(monitor, &mut info).as_bool() {
        out.push(info.rcWork);
    }
    BOOL(1)
}

fn work_areas() -> Vec<RECT> {
    let mut out = Vec::new();
    unsafe {
        let _ = EnumDisplayMonitors(
            None,
            None,
            Some(collect_monitor),
            LPARAM(&mut out as *mut _ as isize),
        );
    }
    out
}

fn find_square() -> Option<RECT> {
    let size = 200;
    for area in work_areas() {
        let mut y = area.bottom - 20 - size;
        while y >= area.top + 20 {
            let mut x = area.right - 20 - size;
            while x >= area.left + 20 {
                let points = [
                    (0, 0),
                    (size - 1, 0),
                    (0, size - 1),
                    (size - 1, size - 1),
                    (size / 2, size / 2),
                ];
                if points
                    .iter()
                    .all(|(dx, dy)| desktop_visible_at(x + dx, y + dy))
                {
                    return Some(RECT {
                        left: x,
                        top: y,
                        right: x + size,
                        bottom: y + size,
                    });
                }
                x -= 50;
            }
            y -= 50;
        }
    }
    None
}

fn test_rect() -> Option<RECT> {
    for area in work_areas() {
        println!(
            "monitor work area: ({},{})-({},{})",
            area.left, area.top, area.right, area.bottom
        );
    }
    let deadline = Instant::now() + Duration::from_secs(120);
    loop {
        if let Some(square) = find_square() {
            return Some(square);
        }
        if Instant::now() > deadline {
            return None;
        }
        std::thread::sleep(Duration::from_secs(2));
    }
}

fn detach(hwnd: HWND) {
    unsafe {
        let _ = SetParent(hwnd, None);
        let defview = find_child(progman(), w!("SHELLDLL_DefView"));
        let _ = RedrawWindow(
            Some(defview),
            None,
            None,
            RDW_INVALIDATE | RDW_ERASE | RDW_ALLCHILDREN,
        );
    }
}

fn plain() {
    let Some(screen) = test_rect() else {
        println!("RESULT: SKIPPED no uncovered desktop area on any monitor");
        return;
    };
    println!(
        "test square: ({},{})-({},{})",
        screen.left, screen.top, screen.right, screen.bottom
    );
    println!("raised: {}", is_raised(progman()));
    let hidden_first = std::env::var("PROBE_HIDDEN").is_ok();
    let hwnd = create_plain(screen);
    if hidden_first {
        unsafe {
            let _ = ShowWindow(hwnd, SW_HIDE);
        }
    }
    pump_for(Duration::from_millis(300));
    println!(
        "before attach (normal window): pixel={:#08x}",
        pixel(
            (screen.left + screen.right) / 2,
            (screen.top + screen.bottom) / 2
        )
    );
    if !hidden_first {
        unsafe {
            SetWindowLongPtrW(
                hwnd,
                GWL_EXSTYLE,
                (ex_style(hwnd) | WS_EX_LAYERED.0) as isize,
            );
            let _ = SetLayeredWindowAttributes(hwnd, COLORREF(0), 255, LWA_ALPHA);
            let _ = RedrawWindow(Some(hwnd), None, None, RDW_INVALIDATE | RDW_ERASE);
        }
        pump_for(Duration::from_millis(400));
    }
    println!(
        "layered top-level (not attached): pixel={:#08x}",
        pixel(
            (screen.left + screen.right) / 2,
            (screen.top + screen.bottom) / 2
        )
    );
    println!(
        "duplication read of the same spot: {:08x?}",
        screen_pixels(&[
            (
                (screen.left + screen.right) / 2,
                (screen.top + screen.bottom) / 2
            ),
            (screen.left - 100, screen.top - 300)
        ])
    );
    println!("attach:");
    attach_raised(hwnd, screen);
    unsafe {
        let _ = RedrawWindow(
            Some(hwnd),
            None,
            None,
            RDW_INVALIDATE | RDW_ERASE | RDW_UPDATENOW,
        );
    }
    pump_for(Duration::from_millis(1500));
    let first = verify("after attach", hwnd, screen);
    if std::env::var("PROBE_SERIES").is_ok() {
        let center = (
            (screen.left + screen.right) / 2,
            (screen.top + screen.bottom) / 2,
        );
        let start = Instant::now();
        for wait in [500u64, 500, 1000, 2000, 4000, 4000] {
            pump_for(Duration::from_millis(wait));
            println!(
                "  t={:>5}ms center={:08x?}",
                start.elapsed().as_millis(),
                screen_pixels(&[center])
            );
        }
        detach(hwnd);
        unsafe {
            let _ = DestroyWindow(hwnd);
        }
        println!("RESULT: series");
        return;
    }
    if let Ok(hold) = std::env::var("PROBE_HOLD") {
        pump_for(Duration::from_secs(hold.parse().unwrap()));
        detach(hwnd);
        unsafe {
            let _ = DestroyWindow(hwnd);
        }
        println!("RESULT: held");
        return;
    }

    let old_workerw = find_child(progman(), w!("WorkerW"));
    println!("forcing a desktop rebuild (post 0x052C while WorkerW exists):");
    unsafe {
        let _ = PostMessageW(Some(progman()), 0x052C, WPARAM(0xD), LPARAM(1));
    }
    pump_for(Duration::from_millis(2500));
    let new_workerw = find_child(progman(), w!("WorkerW"));
    println!(
        "  old workerw {:#x} alive={} new workerw {:#x}",
        old_workerw.0 as usize,
        unsafe { IsWindow(Some(old_workerw)) }.as_bool(),
        new_workerw.0 as usize
    );
    ensure_workerw_bottom(progman());
    pump_for(Duration::from_millis(500));
    let second = verify("after rebuild", hwnd, screen);

    detach(hwnd);
    unsafe {
        let _ = DestroyWindow(hwnd);
    }
    pump_for(Duration::from_millis(300));
    let after = screen_pixels(&[(
        (screen.left + screen.right) / 2,
        (screen.top + screen.bottom) / 2,
    )]);
    println!("after detach+destroy: pixel={:08x?}", after);
    println!("RESULT: attach={} survives_rebuild={}", first, second);
}

fn parse_hwnd(text: &str) -> HWND {
    let value = if let Some(hex) = text.strip_prefix("0x") {
        isize::from_str_radix(hex, 16).unwrap()
    } else {
        text.parse().unwrap()
    };
    HWND(value as *mut core::ffi::c_void)
}

pub fn main() {
    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    }
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.first().map(String::as_str) {
        Some("tree") | None => tree(),
        Some("plain") => plain(),
        Some("attach") => {
            let hwnd = parse_hwnd(&args[1]);
            let r = rect(hwnd);
            attach_raised(hwnd, r);
            pump_for(Duration::from_millis(500));
            println!("{}", describe(hwnd));
        }
        Some("at") => {
            let x: i32 = args[1].parse().unwrap();
            let y: i32 = args[2].parse().unwrap();
            let pt = POINT { x, y };
            let hit = unsafe { WindowFromPoint(pt) };
            println!(
                "WindowFromPoint: {} root={}",
                describe(hit),
                describe(unsafe { GetAncestor(hit, GA_ROOT) })
            );
            println!("visible top-level windows containing the point, top of z-order first:");
            let mut h = unsafe { GetTopWindow(None) }.unwrap_or_default();
            while !h.is_invalid() {
                let r = rect(h);
                if unsafe { IsWindowVisible(h) }.as_bool()
                    && x >= r.left
                    && x < r.right
                    && y >= r.top
                    && y < r.bottom
                {
                    let mut title = [0u16; 128];
                    let n = unsafe { GetWindowTextW(h, &mut title) };
                    let mut pid = 0u32;
                    unsafe { GetWindowThreadProcessId(h, Some(&mut pid)) };
                    let mut cloaked = 0u32;
                    let _ = unsafe {
                        windows::Win32::Graphics::Dwm::DwmGetWindowAttribute(
                            h,
                            windows::Win32::Graphics::Dwm::DWMWA_CLOAKED,
                            &mut cloaked as *mut _ as *mut _,
                            4,
                        )
                    };
                    println!(
                        "  {} pid={} cloaked={} title={:?}",
                        describe(h),
                        pid,
                        cloaked,
                        String::from_utf16_lossy(&title[..n as usize])
                    );
                }
                h = get(h, GW_HWNDNEXT);
            }
        }
        Some("attach-measure") => {
            let hwnd = parse_hwnd(&args[1]);
            let r = rect(hwnd);
            let center = ((r.left + r.right) / 2, (r.top + r.bottom) / 2);
            println!("target: {}", describe(hwnd));
            println!("before attach center={:08x?}", screen_pixels(&[center]));
            attach_raised(hwnd, r);
            let start = Instant::now();
            for wait in [300u64, 700, 1000, 2000, 3000] {
                pump_for(Duration::from_millis(wait));
                println!(
                    "  t={:>5}ms center={:08x?}",
                    start.elapsed().as_millis(),
                    screen_pixels(&[center])
                );
            }
            if std::env::var("PROBE_REBUILD").is_ok() {
                let before_workerw = find_child(progman(), w!("WorkerW"));
                let mut path = [0u16; 520];
                unsafe {
                    let _ = SystemParametersInfoW(
                        SPI_GETDESKWALLPAPER,
                        path.len() as u32,
                        Some(path.as_mut_ptr().cast()),
                        SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
                    );
                    println!("re-applying the current wallpaper (same image) to make explorer rebuild WorkerW");
                    let _ = SystemParametersInfoW(
                        SPI_SETDESKWALLPAPER,
                        0,
                        Some(path.as_mut_ptr().cast()),
                        SPIF_SENDCHANGE,
                    );
                }
                let start = Instant::now();
                for wait in [300u64, 700, 1000, 2000] {
                    pump_for(Duration::from_millis(wait));
                    let parent = unsafe { GetParent(hwnd) }.unwrap_or_default();
                    println!(
                        "  rebuild t={:>5}ms alive={} parent={} center={:08x?}",
                        start.elapsed().as_millis(),
                        unsafe { IsWindow(Some(hwnd)) }.as_bool(),
                        class_name(parent),
                        screen_pixels(&[center])
                    );
                }
                let after_workerw = find_child(progman(), w!("WorkerW"));
                println!(
                    "  workerw before={:#x} after={:#x} old_alive={}",
                    before_workerw.0 as usize,
                    after_workerw.0 as usize,
                    unsafe { IsWindow(Some(before_workerw)) }.as_bool()
                );
            }
            println!("after: {}", describe(hwnd));
            let progman = progman();
            println!(
                "progman children: {:?}",
                children(progman)
                    .iter()
                    .map(|h| class_name(*h))
                    .collect::<Vec<_>>()
            );
        }
        Some("detach") => detach(parse_hwnd(&args[1])),
        Some(other) => eprintln!("unknown command {other}"),
    }
}
