//! Low-level mouse and keyboard hooks on the library thread.
//!
//! `WH_MOUSE_LL` is installed while any attached window has mouse or keyboard
//! input (a click is what engages the keyboard); `WH_KEYBOARD_LL` only while a
//! window is engaged. Hook procedures copy the event into a thread-local
//! queue, post one wake message and return through `CallNextHookEx`: they
//! never swallow input and never do routing work, because Windows silently
//! removes a low-level hook that is slow to return. [`drain`] runs on the
//! wake. Low-level hooks are called only while the installing thread pumps
//! messages, and the hooks, the queue and the router are per-thread state, so
//! every function here runs on the library thread.

use std::cell::{Cell, RefCell};

use windows::Win32::Foundation::{HINSTANCE, HWND, LPARAM, LRESULT, POINT, WPARAM};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, GetDoubleClickTime, GetKeyState, GetKeyboardLayout, ToUnicodeEx, VIRTUAL_KEY,
    VK_CAPITAL, VK_CONTROL, VK_LCONTROL, VK_LMENU, VK_LSHIFT, VK_LWIN, VK_MENU, VK_RCONTROL,
    VK_RMENU, VK_RSHIFT, VK_RWIN, VK_SHIFT,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CallNextHookEx, CreateWindowExW, DefWindowProcW, DestroyWindow, GetAncestor, GetCursorPos,
    GetForegroundWindow, GetMessageTime, GetSystemMetrics, GetWindowThreadProcessId, KillTimer,
    PostMessageW, RegisterClassExW, SetTimer, SetWindowsHookExW, UnhookWindowsHookEx,
    WindowFromPoint, GA_PARENT, GA_ROOT, HC_ACTION, HHOOK, HWND_MESSAGE, KBDLLHOOKSTRUCT,
    LLKHF_EXTENDED, MSLLHOOKSTRUCT, SM_CXDOUBLECLK, SM_CYDOUBLECLK, SM_SWAPBUTTON,
    USER_TIMER_MINIMUM, WH_KEYBOARD_LL, WH_MOUSE_LL, WINDOW_EX_STYLE, WINDOW_STYLE, WM_APP,
    WM_KEYDOWN, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MBUTTONDOWN, WM_MBUTTONUP, WM_MOUSEHWHEEL,
    WM_MOUSEMOVE, WM_MOUSEWHEEL, WM_RBUTTONDOWN, WM_RBUTTONUP, WM_SYSKEYDOWN, WM_TIMER,
    WM_XBUTTONDOWN, WM_XBUTTONUP, WNDCLASSEXW,
};

use super::scan::{class_name, DpiScope};
use super::{registry, win};
use crate::input::{
    self, ClickSettings, Foreground, KeyObservation, ModifierKey, MouseAction, MouseObservation,
    RawButton, Router, Target, Under,
};
use crate::{Event, Modifiers, Point};

const WM_WAKE: u32 = WM_APP + 0x2A;
const FLUSH_TIMER: usize = 1;
const WATCHDOG_TIMER: usize = 2;
const WATCHDOG_MS: u32 = 1000;
/// Events kept while the library thread is busy. When full, the oldest mouse
/// move makes room for a new event; a button, wheel or key event is dropped
/// only when the queue holds no move (a lost button-up would leave a click
/// captured).
const QUEUE_LIMIT: usize = 4096;
/// `ToUnicodeEx` flag: do not change the keyboard state (Windows 10 1607+),
/// so dead keys typed for the user's app are not consumed.
const TO_UNICODE_KEEP_STATE: u32 = 0x4;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Raw {
    Mouse {
        point: Point,
        time: u32,
        action: MouseAction,
        modifiers: Modifiers,
    },
    Key {
        vk: u32,
        scan: u32,
        extended: bool,
        down: bool,
        time: u32,
        modifiers: Modifiers,
    },
}

struct Hooks {
    window: isize,
    mouse: Option<isize>,
    keyboard: Option<isize>,
    router: Router,
    flush_armed: bool,
    seen: u32,
    watched: Point,
}

thread_local! {
    static STATE: RefCell<Option<Hooks>> = const { RefCell::new(None) };
    static QUEUE: RefCell<Vec<Raw>> = const { RefCell::new(Vec::new()) };
    /// The sink window, readable by hook procedures without borrowing STATE.
    static WINDOW: Cell<isize> = const { Cell::new(0) };
    static WAKE_POSTED: Cell<bool> = const { Cell::new(false) };
    static DRAINING: Cell<bool> = const { Cell::new(false) };
    /// Caps Lock as seen through the keyboard hook. The library thread never
    /// reads keyboard messages, so its own `GetKeyState` goes stale: start
    /// from it, then follow every Caps Lock press the hook observes.
    static CAPS: Cell<Option<bool>> = const { Cell::new(None) };
    static CAPS_HELD: Cell<bool> = const { Cell::new(false) };
}

fn enqueue(queue: &mut Vec<Raw>, raw: Raw, limit: usize) -> bool {
    if queue.len() < limit {
        queue.push(raw);
        return true;
    }
    let is_move = |r: &Raw| {
        matches!(
            r,
            Raw::Mouse {
                action: MouseAction::Move,
                ..
            }
        )
    };
    if is_move(&raw) {
        return false;
    }
    match queue.iter().position(is_move) {
        Some(index) => {
            queue.remove(index);
            queue.push(raw);
            true
        }
        None => false,
    }
}

fn caps_lock(vk: u32, down: bool) -> bool {
    let mut caps = CAPS
        .with(Cell::get)
        .unwrap_or_else(|| unsafe { GetKeyState(VK_CAPITAL.0 as i32) & 1 != 0 });
    if vk == VK_CAPITAL.0 as u32 {
        let held = CAPS_HELD.with(|h| h.replace(down));
        if down && !held {
            caps = !caps;
        }
    }
    CAPS.with(|c| c.set(Some(caps)));
    caps
}

fn hwnd(value: isize) -> HWND {
    HWND(value as *mut core::ffi::c_void)
}

fn mouse_action(message: u32, mouse_data: u32) -> Option<MouseAction> {
    let high = (mouse_data >> 16) as u16;
    let x_button = || match high {
        1 => Some(RawButton::X1),
        2 => Some(RawButton::X2),
        _ => None,
    };
    Some(match message {
        WM_MOUSEMOVE => MouseAction::Move,
        WM_LBUTTONDOWN => MouseAction::Down(RawButton::Left),
        WM_LBUTTONUP => MouseAction::Up(RawButton::Left),
        WM_RBUTTONDOWN => MouseAction::Down(RawButton::Right),
        WM_RBUTTONUP => MouseAction::Up(RawButton::Right),
        WM_MBUTTONDOWN => MouseAction::Down(RawButton::Middle),
        WM_MBUTTONUP => MouseAction::Up(RawButton::Middle),
        WM_XBUTTONDOWN => MouseAction::Down(x_button()?),
        WM_XBUTTONUP => MouseAction::Up(x_button()?),
        WM_MOUSEWHEEL => MouseAction::Wheel(high as i16 as i32),
        WM_MOUSEHWHEEL => MouseAction::HorizontalWheel(high as i16 as i32),
        _ => return None,
    })
}

fn modifier_key(vk: u32) -> Option<ModifierKey> {
    let vk = VIRTUAL_KEY(vk as u16);
    if [VK_SHIFT, VK_LSHIFT, VK_RSHIFT].contains(&vk) {
        Some(ModifierKey::Shift)
    } else if [VK_CONTROL, VK_LCONTROL, VK_RCONTROL].contains(&vk) {
        Some(ModifierKey::Control)
    } else if [VK_MENU, VK_LMENU, VK_RMENU].contains(&vk) {
        Some(ModifierKey::Alt)
    } else if [VK_LWIN, VK_RWIN].contains(&vk) {
        Some(ModifierKey::Meta)
    } else {
        None
    }
}

/// Scan code with the extended-key prefix, as `MapVirtualKey(MAPVK_VK_TO_VSC_EX)`
/// reports it: `0xE01C` is the numpad Enter, `0x1C` the main Enter.
fn scan_code(scan: u32, extended: bool) -> u32 {
    (scan & 0xFF) | if extended { 0xE000 } else { 0 }
}

fn held(vk: VIRTUAL_KEY) -> bool {
    unsafe { GetAsyncKeyState(vk.0 as i32) < 0 }
}

/// Inside a low-level hook it is the state before the event being hooked.
fn modifiers_now() -> Modifiers {
    Modifiers {
        shift: held(VK_SHIFT),
        control: held(VK_CONTROL),
        alt: held(VK_MENU),
        meta: held(VK_LWIN) || held(VK_RWIN),
    }
}

fn push(raw: Raw) {
    let queued = QUEUE
        .try_with(|queue| match queue.try_borrow_mut() {
            Ok(mut queue) => enqueue(&mut queue, raw, QUEUE_LIMIT),
            Err(_) => false,
        })
        .unwrap_or(false);
    if !queued {
        return;
    }
    let _ = WAKE_POSTED.try_with(|posted| {
        if posted.replace(true) {
            return;
        }
        let window = WINDOW.try_with(Cell::get).unwrap_or(0);
        if window == 0
            || unsafe { PostMessageW(Some(hwnd(window)), WM_WAKE, WPARAM(0), LPARAM(0)) }.is_err()
        {
            posted.set(false);
        }
    });
}

unsafe extern "system" fn mouse_proc(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if code == HC_ACTION as i32 && lparam.0 != 0 {
        let info = unsafe { &*(lparam.0 as *const MSLLHOOKSTRUCT) };
        if let Some(action) = mouse_action(wparam.0 as u32, info.mouseData) {
            push(Raw::Mouse {
                point: Point {
                    x: info.pt.x,
                    y: info.pt.y,
                },
                time: info.time,
                action,
                modifiers: modifiers_now(),
            });
        }
    }
    unsafe { CallNextHookEx(None, code, wparam, lparam) }
}

unsafe extern "system" fn keyboard_proc(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if code == HC_ACTION as i32 && lparam.0 != 0 {
        let info = unsafe { &*(lparam.0 as *const KBDLLHOOKSTRUCT) };
        let message = wparam.0 as u32;
        push(Raw::Key {
            vk: info.vkCode,
            scan: info.scanCode,
            extended: info.flags.contains(LLKHF_EXTENDED),
            down: message == WM_KEYDOWN || message == WM_SYSKEYDOWN,
            time: info.time,
            modifiers: modifiers_now(),
        });
    }
    unsafe { CallNextHookEx(None, code, wparam, lparam) }
}

unsafe extern "system" fn sink_proc(
    window: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match message {
        WM_WAKE => {
            // A panicking event sink must not unwind into the message pump.
            let _ = std::panic::catch_unwind(drain);
            LRESULT(0)
        }
        WM_TIMER if wparam.0 == FLUSH_TIMER => {
            let now = unsafe { GetMessageTime() } as u32;
            let _ = std::panic::catch_unwind(|| flush(now));
            LRESULT(0)
        }
        WM_TIMER if wparam.0 == WATCHDOG_TIMER => {
            watchdog();
            LRESULT(0)
        }
        _ => unsafe { DefWindowProcW(window, message, wparam, lparam) },
    }
}

fn module() -> Option<HINSTANCE> {
    let module = win::module();
    (!module.is_invalid()).then_some(module)
}

fn create_window() -> Option<isize> {
    let instance = module()?;
    let name = win::class_name_for("AsWallpaperInputSink");
    let class_name = windows::core::PCWSTR(name.as_ptr());
    let class = WNDCLASSEXW {
        cbSize: size_of::<WNDCLASSEXW>() as u32,
        lpfnWndProc: Some(sink_proc),
        hInstance: instance,
        lpszClassName: class_name,
        ..Default::default()
    };
    // Fails harmlessly when the class already exists.
    unsafe { RegisterClassExW(&class) };
    let window = unsafe {
        CreateWindowExW(
            WINDOW_EX_STYLE(0),
            class_name,
            windows::core::PCWSTR::null(),
            WINDOW_STYLE(0),
            0,
            0,
            0,
            0,
            Some(HWND_MESSAGE),
            None,
            Some(instance),
            None,
        )
    }
    .ok()?;
    Some(window.0 as isize)
}

fn install(kind: windows::Win32::UI::WindowsAndMessaging::WINDOWS_HOOK_ID) -> Option<isize> {
    let procedure = if kind == WH_MOUSE_LL {
        mouse_proc
    } else {
        keyboard_proc
    };
    unsafe { SetWindowsHookExW(kind, Some(procedure), module(), 0) }
        .ok()
        .map(|hook| hook.0 as isize)
}

fn uninstall(hook: &mut Option<isize>) {
    if let Some(handle) = hook.take() {
        let _ = unsafe { UnhookWindowsHookEx(HHOOK(handle as *mut core::ffi::c_void)) };
    }
}

fn targets_now() -> Vec<Target> {
    registry::targets()
        .into_iter()
        .map(|(hwnd, rect, _, input)| Target { hwnd, rect, input })
        .collect()
}

fn send(events: input::Output) {
    if events.is_empty() {
        return;
    }
    for (hwnd, event) in events {
        registry::emit(Event::Input { hwnd, event });
    }
}

pub(crate) fn refresh() {
    let events = apply(targets_now());
    send(events);
}

fn apply(targets: Vec<Target>) -> input::Output {
    if !input::wants_mouse(&targets) {
        let events = STATE.with(|state| {
            let mut state = state.borrow_mut();
            let events = state
                .as_mut()
                .map(|hooks| hooks.router.set_targets(targets))
                .unwrap_or_default();
            teardown(&mut state);
            events
        });
        return events;
    }

    STATE.with(|state| {
        let mut state = state.borrow_mut();
        if state.is_none() {
            let Some(window) = create_window() else {
                return Vec::new();
            };
            WINDOW.with(|cell| cell.set(window));
            unsafe { SetTimer(Some(hwnd(window)), WATCHDOG_TIMER, WATCHDOG_MS, None) };
            *state = Some(Hooks {
                window,
                mouse: None,
                keyboard: None,
                router: Router::new(),
                flush_armed: false,
                seen: 0,
                watched: cursor(),
            });
        }
        let Some(hooks) = state.as_mut() else {
            return Vec::new();
        };
        if hooks.mouse.is_none() {
            hooks.mouse = install(WH_MOUSE_LL);
        }
        let events = hooks.router.set_targets(targets);
        sync_keyboard(hooks);
        events
    })
}

fn teardown(state: &mut Option<Hooks>) {
    if let Some(mut hooks) = state.take() {
        uninstall(&mut hooks.mouse);
        uninstall(&mut hooks.keyboard);
        unsafe {
            let _ = KillTimer(Some(hwnd(hooks.window)), FLUSH_TIMER);
            let _ = KillTimer(Some(hwnd(hooks.window)), WATCHDOG_TIMER);
            let _ = DestroyWindow(hwnd(hooks.window));
        }
    }
    WINDOW.with(|cell| cell.set(0));
    WAKE_POSTED.with(|posted| posted.set(false));
    QUEUE.with(|queue| queue.borrow_mut().clear());
}

pub(crate) fn shutdown() {
    STATE.with(|state| teardown(&mut state.borrow_mut()));
}

fn sync_keyboard(hooks: &mut Hooks) {
    match (hooks.router.engaged().is_some(), hooks.keyboard.is_some()) {
        (true, false) => {
            // Caps Lock may have changed while the hook was off: read it now,
            // before any key event of this engagement.
            let caps = unsafe { GetKeyState(VK_CAPITAL.0 as i32) } & 1 != 0;
            CAPS.with(|c| c.set(Some(caps)));
            CAPS_HELD.with(|h| h.set(false));
            hooks.keyboard = install(WH_KEYBOARD_LL);
        }
        (false, true) => uninstall(&mut hooks.keyboard),
        _ => {}
    }
}

fn arm_flush(hooks: &mut Hooks, now: u32) {
    let due = hooks.router.next_flush(now);
    match due {
        Some(ms) => {
            unsafe {
                SetTimer(
                    Some(hwnd(hooks.window)),
                    FLUSH_TIMER,
                    ms.max(USER_TIMER_MINIMUM),
                    None,
                )
            };
            hooks.flush_armed = true;
        }
        None if hooks.flush_armed => {
            let _ = unsafe { KillTimer(Some(hwnd(hooks.window)), FLUSH_TIMER) };
            hooks.flush_armed = false;
        }
        None => {}
    }
}

fn flush(now: u32) {
    let events = STATE.with(|state| {
        let mut state = state.borrow_mut();
        let Some(hooks) = state.as_mut() else {
            return Vec::new();
        };
        let events = hooks.router.flush(now);
        arm_flush(hooks, now);
        events
    });
    send(events);
}

fn cursor() -> Point {
    let mut point = POINT::default();
    let _ = unsafe { GetCursorPos(&mut point) };
    Point {
        x: point.x,
        y: point.y,
    }
}

/// Windows silently removes a low-level hook whose thread stopped pumping for
/// longer than `LowLevelHooksTimeout`. If the cursor moved but no mouse event
/// arrived since the last check, reinstall the hooks.
fn watchdog() {
    let _dpi = DpiScope::physical();
    let point = cursor();
    STATE.with(|state| {
        let mut state = state.borrow_mut();
        let Some(hooks) = state.as_mut() else {
            return;
        };
        if hooks.seen == 0 && point != hooks.watched {
            uninstall(&mut hooks.mouse);
            hooks.mouse = install(WH_MOUSE_LL);
            if hooks.keyboard.is_some() {
                uninstall(&mut hooks.keyboard);
                hooks.keyboard = install(WH_KEYBOARD_LL);
            }
        }
        hooks.seen = 0;
        hooks.watched = point;
    });
}

struct Environment {
    settings: ClickSettings,
    foreground: Foreground,
    foreground_thread: u32,
}

fn is_desktop_class(window: HWND) -> bool {
    matches!(class_name(window).as_str(), "Progman" | "WorkerW")
}

fn root(window: HWND) -> HWND {
    let root = unsafe { GetAncestor(window, GA_ROOT) };
    if root.is_invalid() {
        window
    } else {
        root
    }
}

fn environment() -> Environment {
    unsafe {
        let settings = ClickSettings {
            time_ms: GetDoubleClickTime(),
            width: GetSystemMetrics(SM_CXDOUBLECLK),
            height: GetSystemMetrics(SM_CYDOUBLECLK),
            swapped: GetSystemMetrics(SM_SWAPBUTTON) != 0,
        };
        let window = GetForegroundWindow();
        if window.is_invalid() {
            return Environment {
                settings,
                foreground: Foreground::default(),
                foreground_thread: 0,
            };
        }
        let root = root(window);
        Environment {
            settings,
            foreground: Foreground {
                window: root.0 as isize,
                desktop: is_desktop_class(root),
            },
            foreground_thread: GetWindowThreadProcessId(window, None),
        }
    }
}

fn under(point: Point, targets: &[Target]) -> Under {
    let hit = unsafe {
        WindowFromPoint(POINT {
            x: point.x,
            y: point.y,
        })
    };
    if hit.is_invalid() {
        return Under::Other;
    }
    let mut current = hit;
    for _ in 0..32 {
        if let Some(target) = targets
            .iter()
            .find(|target| target.hwnd == current.0 as isize)
        {
            return Under::Target(target.hwnd);
        }
        let parent = unsafe { GetAncestor(current, GA_PARENT) };
        if parent.is_invalid() || parent == current {
            break;
        }
        current = parent;
    }
    if is_desktop_class(root(hit)) {
        Under::Desktop
    } else {
        Under::Other
    }
}

/// Characters the key types with the foreground thread's layout. The modifier
/// state comes from the hook snapshot; Caps Lock from [`caps_lock`].
fn text(
    vk: u32,
    scan: u32,
    modifiers: Modifiers,
    caps: bool,
    foreground_thread: u32,
) -> Option<String> {
    let mut state = [0u8; 256];
    let mut set = |vk: VIRTUAL_KEY| state[vk.0 as usize] = 0x80;
    if modifiers.shift {
        set(VK_SHIFT);
        set(VK_LSHIFT);
    }
    if modifiers.control {
        set(VK_CONTROL);
        set(VK_LCONTROL);
    }
    if modifiers.alt {
        set(VK_MENU);
        set(VK_LMENU);
    }
    if caps {
        state[VK_CAPITAL.0 as usize] |= 1;
    }
    let mut buffer = [0u16; 8];
    let layout = unsafe { GetKeyboardLayout(foreground_thread) };
    let length = unsafe {
        ToUnicodeEx(
            vk,
            scan,
            &state,
            &mut buffer,
            TO_UNICODE_KEEP_STATE,
            Some(layout),
        )
    };
    (length > 0).then(|| String::from_utf16_lossy(&buffer[..length as usize]))
}

pub(crate) fn drain() {
    if DRAINING.with(|draining| draining.replace(true)) {
        // Re-entered from a pump inside the event sink: the outer loop picks
        // up whatever is queued.
        return;
    }
    struct Done;
    impl Drop for Done {
        fn drop(&mut self) {
            DRAINING.with(|draining| draining.set(false));
        }
    }
    let _done = Done;
    let _dpi = DpiScope::physical();

    loop {
        WAKE_POSTED.with(|posted| posted.set(false));
        let batch = QUEUE.with(|queue| std::mem::take(&mut *queue.borrow_mut()));
        if batch.is_empty() {
            break;
        }
        let targets = targets_now();
        let environment = environment();

        let events = STATE.with(|state| {
            let mut state = state.borrow_mut();
            let Some(hooks) = state.as_mut() else {
                return Vec::new();
            };
            let mut events = hooks.router.set_targets(targets.clone());
            let mut last_time = None;
            for raw in batch {
                match raw {
                    Raw::Mouse {
                        point,
                        time,
                        action,
                        modifiers,
                    } => {
                        hooks.seen += 1;
                        last_time = Some(time);
                        events.extend(hooks.router.mouse(&MouseObservation {
                            point,
                            time,
                            action,
                            under: under(point, &targets),
                            foreground: environment.foreground,
                            modifiers,
                            settings: environment.settings,
                        }));
                    }
                    Raw::Key {
                        vk,
                        scan,
                        extended,
                        down,
                        time,
                        modifiers,
                    } => {
                        let modifier = modifier_key(vk);
                        let caps = caps_lock(vk, down);
                        let typed = (down
                            && modifier.is_none()
                            && hooks.router.engaged().is_some())
                        .then(|| text(vk, scan, modifiers, caps, environment.foreground_thread))
                        .flatten();
                        events.extend(hooks.router.key(KeyObservation {
                            vk,
                            scan: scan_code(scan, extended),
                            down,
                            time,
                            text: typed,
                            modifier,
                            modifiers,
                            foreground: environment.foreground,
                        }));
                    }
                }
            }
            sync_keyboard(hooks);
            if let Some(time) = last_time {
                arm_flush(hooks, time);
            }
            events
        });
        // The router borrow is released: the sink may pump messages.
        send(events);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{InputOptions, Rect};
    use windows::Win32::UI::WindowsAndMessaging::{
        DispatchMessageW, GetMessageW, TranslateMessage, MSG,
    };

    fn mouse(action: MouseAction) -> Raw {
        Raw::Mouse {
            point: Point::default(),
            time: 0,
            action,
            modifiers: Modifiers::default(),
        }
    }

    #[test]
    fn a_full_queue_evicts_the_oldest_move_never_a_button() {
        let moving = mouse(MouseAction::Move);
        let down = mouse(MouseAction::Down(RawButton::Left));
        let up = mouse(MouseAction::Up(RawButton::Left));
        let mut queue = vec![down, moving, moving];
        assert!(enqueue(&mut queue, up, 3), "room made by dropping a move");
        assert_eq!(queue, vec![down, moving, up]);
        assert!(!enqueue(&mut queue, moving, 3), "a new move is dropped");
        let mut buttons = vec![down, down];
        assert!(!enqueue(&mut buttons, up, 2), "nothing to evict");
        assert_eq!(buttons.len(), 2);
    }

    #[test]
    fn caps_lock_toggles_once_per_press() {
        CAPS.with(|c| c.set(Some(false)));
        CAPS_HELD.with(|h| h.set(false));
        let caps = VK_CAPITAL.0 as u32;
        assert!(caps_lock(caps, true), "press turns it on");
        assert!(caps_lock(caps, true), "auto-repeat does not toggle");
        assert!(caps_lock(caps, false));
        assert!(caps_lock(0x41, true), "other keys leave it");
        assert!(!caps_lock(caps, true), "second press turns it off");
    }

    #[test]
    fn mouse_messages_translate() {
        assert_eq!(mouse_action(WM_MOUSEMOVE, 0), Some(MouseAction::Move));
        assert_eq!(
            mouse_action(WM_LBUTTONDOWN, 0),
            Some(MouseAction::Down(RawButton::Left))
        );
        assert_eq!(
            mouse_action(WM_RBUTTONUP, 0),
            Some(MouseAction::Up(RawButton::Right))
        );
        assert_eq!(
            mouse_action(WM_MBUTTONDOWN, 0),
            Some(MouseAction::Down(RawButton::Middle))
        );
        assert_eq!(
            mouse_action(WM_XBUTTONDOWN, 1 << 16),
            Some(MouseAction::Down(RawButton::X1))
        );
        assert_eq!(
            mouse_action(WM_XBUTTONUP, 2 << 16),
            Some(MouseAction::Up(RawButton::X2))
        );
        assert_eq!(mouse_action(WM_XBUTTONUP, 3 << 16), None);
        assert_eq!(
            mouse_action(WM_MOUSEWHEEL, (120u32) << 16),
            Some(MouseAction::Wheel(120))
        );
        assert_eq!(
            mouse_action(WM_MOUSEWHEEL, (-240i16 as u16 as u32) << 16),
            Some(MouseAction::Wheel(-240))
        );
        assert_eq!(
            mouse_action(WM_MOUSEHWHEEL, (30u32) << 16),
            Some(MouseAction::HorizontalWheel(30))
        );
        assert_eq!(mouse_action(WM_TIMER, 0), None);
    }

    #[test]
    fn modifier_keys_are_recognised() {
        assert_eq!(modifier_key(VK_LSHIFT.0 as u32), Some(ModifierKey::Shift));
        assert_eq!(
            modifier_key(VK_RCONTROL.0 as u32),
            Some(ModifierKey::Control)
        );
        assert_eq!(modifier_key(VK_LMENU.0 as u32), Some(ModifierKey::Alt));
        assert_eq!(modifier_key(VK_RWIN.0 as u32), Some(ModifierKey::Meta));
        assert_eq!(modifier_key(0x41), None);
    }

    #[test]
    fn extended_keys_carry_the_e0_prefix() {
        assert_eq!(scan_code(0x1C, false), 0x1C);
        assert_eq!(scan_code(0x1C, true), 0xE01C);
    }

    fn pump_for(ms: u32) {
        unsafe {
            let timer = SetTimer(None, 0, ms, None);
            let mut message = MSG::default();
            while GetMessageW(&mut message, None, 0, 0).as_bool() {
                if message.message == WM_TIMER
                    && message.hwnd.is_invalid()
                    && message.wParam.0 == timer
                {
                    break;
                }
                let _ = TranslateMessage(&message);
                DispatchMessageW(&message);
            }
            let _ = KillTimer(None, timer);
        }
    }

    /// A target far outside every monitor, so no real cursor position routes
    /// to it and nothing is ever emitted.
    fn unreachable_target(input: InputOptions) -> Target {
        Target {
            hwnd: 0x7FFF_0001,
            rect: Rect::new(-1_000_000, -1_000_000, 10, 10),
            input,
        }
    }

    fn installed() -> (bool, bool, bool) {
        STATE.with(|state| {
            let state = state.borrow();
            match state.as_ref() {
                Some(hooks) => (
                    hooks.window != 0,
                    hooks.mouse.is_some(),
                    hooks.keyboard.is_some(),
                ),
                None => (false, false, false),
            }
        })
    }

    #[test]
    fn hooks_install_and_uninstall_on_a_pumping_thread() {
        std::thread::spawn(|| {
            assert_eq!(installed(), (false, false, false));
            let events = apply(vec![unreachable_target(InputOptions {
                mouse: false,
                keyboard: false,
            })]);
            assert!(events.is_empty());
            assert_eq!(
                installed(),
                (false, false, false),
                "no input wanted: nothing installed"
            );

            let events = apply(vec![unreachable_target(InputOptions {
                mouse: true,
                keyboard: true,
            })]);
            assert!(events.is_empty());
            assert_eq!(
                installed(),
                (true, true, false),
                "mouse hook only until a click engages"
            );
            pump_for(150);

            STATE.with(|state| {
                let mut state = state.borrow_mut();
                let hooks = state.as_mut().unwrap();
                hooks.keyboard = install(WH_KEYBOARD_LL);
                assert!(hooks.keyboard.is_some());
            });
            pump_for(100);
            STATE.with(|state| {
                let mut state = state.borrow_mut();
                let hooks = state.as_mut().unwrap();
                sync_keyboard(hooks);
                assert!(
                    hooks.keyboard.is_none(),
                    "not engaged: keyboard hook removed"
                );
            });

            assert!(apply(Vec::new()).is_empty());
            assert_eq!(installed(), (false, false, false));
            assert_eq!(WINDOW.with(Cell::get), 0);

            apply(vec![unreachable_target(InputOptions {
                mouse: true,
                keyboard: false,
            })]);
            assert_eq!(installed(), (true, true, false));
            pump_for(50);
            shutdown();
            assert_eq!(installed(), (false, false, false));
        })
        .join()
        .unwrap();
    }

    #[test]
    fn a_queued_event_wakes_the_pump_and_is_drained() {
        std::thread::spawn(|| {
            apply(vec![unreachable_target(InputOptions {
                mouse: true,
                keyboard: false,
            })]);
            STATE.with(|state| state.borrow_mut().as_mut().unwrap().seen = 0);
            push(Raw::Mouse {
                point: Point {
                    x: -1_000_000,
                    y: -1_000_000,
                },
                time: 0,
                action: MouseAction::Move,
                modifiers: Modifiers::default(),
            });
            assert!(WAKE_POSTED.with(Cell::get), "the hook posted a wake");
            pump_for(50);
            assert!(QUEUE.with(|queue| queue.borrow().is_empty()), "drained");
            assert!(!WAKE_POSTED.with(Cell::get));
            // Real cursor moves during the pump may add to the count.
            assert!(STATE.with(|state| state.borrow().as_ref().unwrap().seen) >= 1);
            shutdown();
        })
        .join()
        .unwrap();
    }

    #[test]
    fn drain_without_hooks_is_a_no_op() {
        std::thread::spawn(|| {
            push(Raw::Key {
                vk: 0x41,
                scan: 0x1E,
                extended: false,
                down: true,
                time: 0,
                modifiers: Modifiers::default(),
            });
            drain();
            assert!(QUEUE.with(|queue| queue.borrow().is_empty()));
        })
        .join()
        .unwrap();
    }
}
