//! The library thread: a hidden top-level helper window and its message pump.
//! It never blocks and never sends to a host window or to explorer: it posts,
//! or uses `SWP_ASYNCWINDOWPOS`. The helper is a real hidden top-level window:
//! message-only windows never receive broadcasts.

use std::cell::RefCell;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::atomic::{AtomicBool, AtomicIsize, AtomicU8, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use windows::core::w;
use windows::Win32::Foundation::{
    GetLastError, ERROR_CLASS_ALREADY_EXISTS, HANDLE, HWND, LPARAM, LRESULT, WPARAM,
};
use windows::Win32::System::Power::{RegisterPowerSettingNotification, POWERBROADCAST_SETTING};
use windows::Win32::System::RemoteDesktop::{
    WTSRegisterSessionNotification, NOTIFY_FOR_THIS_SESSION,
};
use windows::Win32::System::SystemServices::GUID_CONSOLE_DISPLAY_STATE;
use windows::Win32::UI::Accessibility::{SetWinEventHook, UnhookWinEvent, HWINEVENTHOOK};
use windows::Win32::UI::HiDpi::{
    SetThreadDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
};
use windows::Win32::UI::WindowsAndMessaging::{
    ChangeWindowMessageFilterEx, CreateWindowExW, DefWindowProcW, DispatchMessageW, GetMessageW,
    KillTimer, PostMessageW, RegisterClassExW, RegisterWindowMessageW, SetTimer, TranslateMessage,
    DEVICE_NOTIFY_WINDOW_HANDLE, EVENT_OBJECT_DESTROY, MSG, MSGFLT_ALLOW, PBT_APMRESUMEAUTOMATIC,
    PBT_POWERSETTINGCHANGE, SPI_SETWORKAREA, WINEVENT_OUTOFCONTEXT, WM_APP, WM_DISPLAYCHANGE,
    WM_ENDSESSION, WM_POWERBROADCAST, WM_SETTINGCHANGE, WM_TIMER, WM_WTSSESSION_CHANGE,
    WNDCLASSEXW, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_POPUP, WTS_CONSOLE_CONNECT,
    WTS_REMOTE_CONNECT, WTS_SESSION_LOCK, WTS_SESSION_UNLOCK,
};

use super::{agent, desktop, dump, hooks, registry, scan, shell, win};
use crate::{Cause, DesktopMode, Error, Event, Level, Result};

pub(crate) enum Command {
    Refresh,
    Pending,
    /// A managed window was destroyed (hwnd, registry generation).
    Gone(isize, u64),
    FixLayer,
}

const WM_WAKE: u32 = WM_APP + 0x31;
const WM_WORKERW_GONE: u32 = WM_APP + 0x32;

const TIMER_TICK: usize = 1;
const TIMER_DISPLAY: usize = 2;
const TIMER_PENDING: usize = 3;
const TIMER_LAYER: usize = 4;
const TIMER_VANISH: usize = 5;

const TICK_MS: u32 = 500;
const DISPLAY_DEBOUNCE_MS: u32 = 300;
const PENDING_MS: u32 = 250;
const PENDING_TRIES: u8 = 8;
/// A window whose thread never handles the posted reconcile gives up here.
const PENDING_HARD_LIMIT: u8 = 16;
/// A verification reconcile is posted again only after this long without the
/// window thread handling the previous one.
const REPOST_AFTER: Duration = Duration::from_secs(2);
const LAYER_DELAY_MS: u32 = 150;
/// A destroyed window whose desktop parent still exists is checked again
/// this much later: explorer may be part-way through destroying it.
const VANISH_RECHECK_MS: u32 = 150;
const CRASH_LOOP: Duration = Duration::from_secs(30);

static HELPER: AtomicIsize = AtomicIsize::new(0);
static SENDER: Mutex<Option<Sender<Command>>> = Mutex::new(None);
static STARTING: Mutex<()> = Mutex::new(());
static RECOVERY: AtomicBool = AtomicBool::new(true);
static WATCHED_WORKERW: AtomicIsize = AtomicIsize::new(0);
/// 0 unknown, 1 raised, 2 classic.
static LAST_MODE: AtomicU8 = AtomicU8::new(0);

/// Restart bookkeeping for `TaskbarCreated`, which also arrives on DPI and
/// taskbar setting changes: only a new explorer process counts.
#[derive(Debug, Default)]
pub(crate) struct ShellWatch {
    pid: u32,
    last_restart: Option<Instant>,
}

impl ShellWatch {
    pub(crate) fn new(pid: u32) -> Self {
        ShellWatch {
            pid,
            last_restart: None,
        }
    }

    /// `None` when explorer did not restart; otherwise whether this restart
    /// came within 30 s of the previous one (a crash loop).
    pub(crate) fn taskbar_created(&mut self, pid: u32, now: Instant) -> Option<bool> {
        if pid == 0 || pid == self.pid {
            return None;
        }
        let crash_loop = self
            .last_restart
            .is_some_and(|t| now.duration_since(t) < CRASH_LOOP);
        self.pid = pid;
        self.last_restart = Some(now);
        Some(crash_loop)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PendingStep {
    Wait,
    Apply,
    Fail,
}

/// `retries` counts this attempt. A ready layer is applied until the hard
/// limit (the window thread may be slow to handle the post); a missing layer
/// fails after `PENDING_TRIES`.
pub(crate) fn pending_step(ready: bool, retries: u8) -> PendingStep {
    if ready && retries < PENDING_HARD_LIMIT {
        PendingStep::Apply
    } else if retries >= PENDING_TRIES {
        PendingStep::Fail
    } else {
        PendingStep::Wait
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Vanished {
    Quiet,
    Closed,
    Lost(Cause),
}

/// `shell_changed`: explorer's process is not the one the window was placed
/// under (it died or restarted), as opposed to a layer rebuilt in place.
pub(crate) fn vanished(
    attached_or_pending: bool,
    parent: isize,
    parent_alive: bool,
    shell_changed: bool,
) -> Vanished {
    if !attached_or_pending {
        Vanished::Quiet
    } else if parent != 0 && !parent_alive {
        Vanished::Lost(if shell_changed {
            Cause::ShellRestarted
        } else {
            Cause::LayerRebuilt
        })
    } else {
        Vanished::Closed
    }
}

#[derive(Debug, Clone, Copy)]
struct Gone {
    hwnd: isize,
    busy: bool,
    parent: isize,
    shell_pid: u32,
}

struct State {
    commands: Receiver<Command>,
    taskbar_created: u32,
    shell: ShellWatch,
    hook: isize,
    hook_target: isize,
    pending_timer: bool,
    stopped: bool,
    vanishing: Vec<Gone>,
}

thread_local! {
    static STATE: RefCell<Option<State>> = const { RefCell::new(None) };
}

fn with_state<R>(f: impl FnOnce(&mut State) -> R) -> Option<R> {
    STATE.with(|cell| {
        cell.try_borrow_mut()
            .ok()
            .and_then(|mut s| s.as_mut().map(f))
    })
}

pub(crate) fn running() -> bool {
    HELPER.load(Ordering::Acquire) != 0
}

pub(crate) fn start() -> Result<()> {
    let _guard = STARTING.lock().unwrap_or_else(|e| e.into_inner());
    if running() {
        return Ok(());
    }
    let (commands_tx, commands_rx) = mpsc::channel();
    let (ready_tx, ready_rx) = mpsc::channel();
    std::thread::Builder::new()
        .name("as-wallpaper".into())
        .spawn(move || run(commands_rx, ready_tx))
        .map_err(|_| Error::Os {
            call: "CreateThread",
            code: -1,
        })?;
    let helper = ready_rx.recv().map_err(|_| Error::Os {
        call: "CreateWindowExW",
        code: -1,
    })??;
    *SENDER.lock().unwrap_or_else(|e| e.into_inner()) = Some(commands_tx);
    HELPER.store(helper, Ordering::Release);
    Ok(())
}

pub(crate) fn send(command: Command) {
    let helper = HELPER.load(Ordering::Acquire);
    if helper == 0 {
        return;
    }
    if let Some(sender) = SENDER.lock().unwrap_or_else(|e| e.into_inner()).as_ref() {
        let _ = sender.send(command);
    }
    unsafe {
        let _ = PostMessageW(Some(win::hwnd(helper)), WM_WAKE, WPARAM(0), LPARAM(0));
    }
}

/// Recovery stops after a shell crash loop; the next attach turns it on.
pub(crate) fn enable_recovery() {
    RECOVERY.store(true, Ordering::Relaxed);
}

pub(crate) fn recovery_enabled() -> bool {
    RECOVERY.load(Ordering::Relaxed)
}

pub(crate) fn note_mode(mode: DesktopMode) {
    LAST_MODE.store(
        if mode == DesktopMode::Raised { 1 } else { 2 },
        Ordering::Relaxed,
    );
}

/// The last desktop mode seen, for a pending attach made while explorer is
/// not running. Classic until a raised desktop has been seen.
pub(crate) fn last_mode() -> DesktopMode {
    if LAST_MODE.load(Ordering::Relaxed) == 1 {
        DesktopMode::Raised
    } else {
        DesktopMode::Classic
    }
}

pub(crate) fn post_reconcile(hwnd: isize, code: usize) {
    unsafe {
        let _ = PostMessageW(
            Some(win::hwnd(hwnd)),
            win::reconcile_message(),
            WPARAM(code),
            LPARAM(0),
        );
    }
}

fn run(commands: Receiver<Command>, ready: Sender<Result<isize>>) {
    unsafe {
        SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    }
    let helper = match create_helper() {
        Ok(helper) => helper,
        Err(error) => {
            let _ = ready.send(Err(error));
            return;
        }
    };
    let taskbar_created = unsafe { RegisterWindowMessageW(w!("TaskbarCreated")) };
    let hwnd = win::hwnd(helper);
    unsafe {
        // An elevated host would otherwise never see explorer's broadcast.
        let _ = ChangeWindowMessageFilterEx(hwnd, taskbar_created, MSGFLT_ALLOW, None);
        let _ = WTSRegisterSessionNotification(hwnd, NOTIFY_FOR_THIS_SESSION);
        // Delivers the current display state at once, then every change.
        let _ = RegisterPowerSettingNotification(
            HANDLE(hwnd.0),
            &GUID_CONSOLE_DISPLAY_STATE,
            DEVICE_NOTIFY_WINDOW_HANDLE,
        );
        SetTimer(Some(hwnd), TIMER_TICK, TICK_MS, None);
    }
    STATE.with(|cell| {
        *cell.borrow_mut() = Some(State {
            commands,
            taskbar_created,
            shell: ShellWatch::new(win::shell_pid()),
            hook: 0,
            hook_target: 0,
            pending_timer: false,
            stopped: false,
            vanishing: Vec::new(),
        });
    });
    if let Some(layer) = desktop::current_layer() {
        note_mode(layer.mode);
    }
    let _ = ready.send(Ok(helper));
    // After `init` returned: this can call the sink.
    let _ = catch_unwind(|| scan::set_remote(win::remote_session()));

    let mut msg = MSG::default();
    unsafe {
        while GetMessageW(&mut msg, None, 0, 0).as_bool() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
}

fn create_helper() -> Result<isize> {
    unsafe {
        let instance = win::module();
        let name = win::class_name_for("as_wallpaper_owner");
        let class = windows::core::PCWSTR(name.as_ptr());
        let wc = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(helper_proc),
            hInstance: instance,
            lpszClassName: class,
            ..Default::default()
        };
        if RegisterClassExW(&wc) == 0 && GetLastError() != ERROR_CLASS_ALREADY_EXISTS {
            return Err(win::last_os("RegisterClassExW"));
        }
        let hwnd = CreateWindowExW(
            WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
            class,
            w!("as-wallpaper"),
            WS_POPUP,
            0,
            0,
            0,
            0,
            None,
            None,
            Some(instance),
            None,
        )
        .map_err(|e| win::os("CreateWindowExW", e))?;
        Ok(win::raw(hwnd))
    }
}

unsafe extern "system" fn helper_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let handled =
        catch_unwind(AssertUnwindSafe(|| handle(msg, wparam, lparam))).unwrap_or(Some(LRESULT(0)));
    match handled {
        Some(result) => result,
        None => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

fn helper() -> Option<HWND> {
    let helper = HELPER.load(Ordering::Acquire);
    (helper != 0).then(|| win::hwnd(helper))
}

fn set_timer(id: usize, ms: u32) {
    unsafe {
        SetTimer(helper(), id, ms, None);
    }
}

fn kill_timer(id: usize) {
    unsafe {
        let _ = KillTimer(helper(), id);
    }
}

fn handle(msg: u32, wparam: WPARAM, lparam: LPARAM) -> Option<LRESULT> {
    let taskbar_created = with_state(|s| s.taskbar_created).unwrap_or(0);
    match msg {
        WM_WAKE => drain(),
        WM_TIMER => match wparam.0 {
            TIMER_TICK => tick(),
            TIMER_DISPLAY => {
                kill_timer(TIMER_DISPLAY);
                post_attached(Cause::DisplayChanged);
            }
            TIMER_PENDING => pending_tick(),
            TIMER_LAYER => {
                kill_timer(TIMER_LAYER);
                layer_rebuilt();
            }
            TIMER_VANISH => {
                kill_timer(TIMER_VANISH);
                if stopped() {
                    return Some(LRESULT(0));
                }
                let gone = with_state(|s| std::mem::take(&mut s.vanishing)).unwrap_or_default();
                for g in gone {
                    report_gone(g, true);
                }
            }
            _ => return None,
        },
        WM_WORKERW_GONE => set_timer(TIMER_LAYER, LAYER_DELAY_MS),
        WM_DISPLAYCHANGE => set_timer(TIMER_DISPLAY, DISPLAY_DEBOUNCE_MS),
        WM_SETTINGCHANGE => {
            if wparam.0 as u32 == SPI_SETWORKAREA.0 {
                set_timer(TIMER_DISPLAY, DISPLAY_DEBOUNCE_MS);
            }
            return None;
        }
        WM_WTSSESSION_CHANGE => session(wparam.0 as u32),
        WM_POWERBROADCAST => {
            power(wparam.0 as u32, lparam);
            return Some(LRESULT(1));
        }
        WM_ENDSESSION => {
            if wparam.0 != 0 {
                stop();
            }
        }
        m if m != 0 && m == taskbar_created => shell_restarted(),
        _ => return None,
    }
    Some(LRESULT(0))
}

fn drain() {
    loop {
        let next = with_state(|s| s.commands.try_recv().ok()).flatten();
        let Some(command) = next else { break };
        if stopped() {
            continue;
        }
        match command {
            Command::Refresh => hooks::refresh(),
            Command::FixLayer => {
                if let Some(layer) = desktop::current_layer() {
                    desktop::fix_workerw(&layer);
                }
            }
            Command::Pending => {
                if with_state(|s| !std::mem::replace(&mut s.pending_timer, true)).unwrap_or(false) {
                    set_timer(TIMER_PENDING, PENDING_MS);
                }
            }
            Command::Gone(hwnd, generation) => gone(hwnd, generation),
        }
    }
}

fn stopped() -> bool {
    with_state(|s| s.stopped).unwrap_or(true)
}

fn tick() {
    if stopped() {
        return;
    }
    sweep();
    let targets = registry::targets();
    if targets.is_empty() {
        scan::forget();
        return;
    }
    scan::tick();
    let snapshot = desktop::capture(false);
    let Some(layer) = desktop::discover(&snapshot) else {
        return;
    };
    note_mode(layer.mode);
    watch_workerw(layer.workerw);
    if !recovery_enabled() {
        return;
    }
    desktop::fix_workerw(&layer);
    let now = Instant::now();
    for (hwnd, rect, _, _) in targets {
        if !win::is_window(hwnd) || desktop::verify(&snapshot, &layer, hwnd, rect) {
            continue;
        }
        let due = registry::modify(hwnd, |e| {
            let due = e
                .reconcile_posted
                .is_none_or(|at| now.duration_since(at) >= REPOST_AFTER);
            if due {
                e.reconcile_posted = Some(now);
            }
            due
        })
        .unwrap_or(false);
        if due {
            post_reconcile(hwnd, agent::code(Cause::Verification));
        }
    }
}

/// Entries whose window no longer exists: a thread that exits destroys its
/// windows without sending `WM_NCDESTROY` to them.
fn sweep() {
    let dead: Vec<(isize, u64)> = registry::entries()
        .into_iter()
        .filter(|(hwnd, _)| !win::is_window(*hwnd))
        .map(|(hwnd, e)| (hwnd, e.generation))
        .collect();
    for (hwnd, generation) in dead {
        gone(hwnd, generation);
    }
}

fn post_attached(cause: Cause) {
    if stopped() || !recovery_enabled() {
        return;
    }
    for (hwnd, _, _, _) in registry::targets() {
        post_reconcile(hwnd, agent::code(cause));
    }
}

fn pending_tick() {
    let pending: Vec<(isize, u8)> = registry::entries()
        .into_iter()
        .filter(|(_, e)| e.state.pending)
        .map(|(hwnd, e)| (hwnd, e.retries))
        .collect();
    if pending.is_empty() {
        kill_timer(TIMER_PENDING);
        with_state(|s| s.pending_timer = false);
        return;
    }
    let layer = desktop::current_layer();
    let ready = layer.is_some_and(|l| l.ready());
    if let Some(layer) = layer.filter(|l| l.workerw.is_none()) {
        desktop::request_layer(layer.progman);
    }
    for (hwnd, retries) in pending {
        if !win::is_window(hwnd) {
            continue;
        }
        let retries = retries.saturating_add(1);
        registry::update(hwnd, |e| e.retries = retries);
        match pending_step(ready, retries) {
            PendingStep::Apply => post_reconcile(hwnd, agent::APPLY),
            PendingStep::Fail => fail(hwnd),
            PendingStep::Wait => {}
        }
    }
}

/// A pending attach ran out of retries. The agent removes its subclass when
/// it handles the posted reconcile and finds nothing left to do.
fn fail(hwnd: isize) {
    // Check-and-set: the window thread may have finished the attach since the
    // pending list was read; then it already sent Attached.
    let claimed = registry::modify(hwnd, |e| {
        let claimed = e.state.pending;
        if claimed {
            e.state.pending = false;
            e.retries = 0;
            if e.state.level != Level::Normal {
                e.original = None;
            }
        }
        claimed
    })
    .unwrap_or(false);
    if !claimed {
        return;
    }
    registry::emit(Event::AttachFailed {
        hwnd,
        error: Error::DesktopNotFound,
        dump: dump::dump(),
    });
    post_reconcile(hwnd, agent::APPLY);
}

fn gone(hwnd: isize, generation: u64) {
    let Some(entry) = registry::remove_generation(hwnd, generation) else {
        return;
    };
    hooks::refresh();
    report_gone(
        Gone {
            hwnd,
            busy: entry.state.attached || entry.state.pending,
            parent: entry.parent,
            shell_pid: entry.shell_pid,
        },
        false,
    );
}

fn report_gone(gone: Gone, final_check: bool) {
    let alive = win::is_window(gone.parent);
    if gone.busy && gone.parent != 0 && alive && !final_check {
        with_state(|s| s.vanishing.push(gone));
        set_timer(TIMER_VANISH, VANISH_RECHECK_MS);
        return;
    }
    // The desktop's own process, not the taskbar's: the taskbar window may
    // outlive the desktop for a moment while explorer dies.
    let shell_changed = win::desktop_pid() != gone.shell_pid;
    match vanished(gone.busy, gone.parent, alive, shell_changed) {
        Vanished::Quiet => {}
        Vanished::Closed => {
            // Clear what the closed window left on the desktop. Raised: an invalidate,
            // which sends nothing; classic: its own thread. Neither blocks the library
            // thread.
            let _ = shell::repaint();
            registry::emit(Event::Detached { hwnd: gone.hwnd });
        }
        Vanished::Lost(cause) => registry::emit(Event::Lost {
            hwnd: gone.hwnd,
            cause,
        }),
    }
}

fn shell_restarted() {
    let pid = win::shell_pid();
    let Some(crash_loop) = with_state(|s| s.shell.taskbar_created(pid, Instant::now())).flatten()
    else {
        return;
    };
    // The old explorer thread is gone; the tick hooks the new WorkerW.
    watch_workerw(None);
    if crash_loop {
        RECOVERY.store(false, Ordering::Relaxed);
        registry::emit(Event::ShellRestarted { crash_loop: true });
    } else {
        registry::emit(Event::ShellRestarted { crash_loop: false });
        post_attached(Cause::ShellRestarted);
    }
}

fn layer_rebuilt() {
    let layer = desktop::current_layer();
    watch_workerw(layer.and_then(|l| l.workerw));
    if let Some(layer) = layer {
        if recovery_enabled() {
            desktop::fix_workerw(&layer);
        }
    }
    post_attached(Cause::LayerRebuilt);
}

fn session(event: u32) {
    if stopped() {
        return;
    }
    match event {
        WTS_SESSION_LOCK => scan::set_locked(true),
        WTS_SESSION_UNLOCK => {
            scan::set_locked(false);
            post_attached(Cause::Unlocked);
        }
        WTS_REMOTE_CONNECT => scan::set_remote(true),
        WTS_CONSOLE_CONNECT => scan::set_remote(false),
        _ => scan::set_remote(win::remote_session()),
    }
}

fn power(event: u32, lparam: LPARAM) {
    if stopped() {
        return;
    }
    match event {
        PBT_POWERSETTINGCHANGE if lparam.0 != 0 => unsafe {
            let setting = &*(lparam.0 as *const POWERBROADCAST_SETTING);
            if setting.PowerSetting == GUID_CONSOLE_DISPLAY_STATE && setting.DataLength >= 4 {
                // 0 off, 1 on, 2 dimmed.
                let value = std::ptr::read_unaligned(setting.Data.as_ptr() as *const u32);
                scan::set_display_on(value != 0);
            }
        },
        PBT_APMRESUMEAUTOMATIC => post_attached(Cause::Resumed),
        _ => {}
    }
}

fn stop() {
    with_state(|s| {
        s.stopped = true;
        s.vanishing.clear();
    });
    kill_timer(TIMER_VANISH);
    watch_workerw(None);
    hooks::shutdown();
    scan::reset();
}

unsafe extern "system" fn workerw_event(
    _hook: HWINEVENTHOOK,
    _event: u32,
    hwnd: HWND,
    object: i32,
    _child: i32,
    _thread: u32,
    _time: u32,
) {
    // OBJID_WINDOW is 0. Only flag it; the work runs 150 ms later.
    let watched = WATCHED_WORKERW.load(Ordering::Relaxed);
    if object == 0 && watched != 0 && win::raw(hwnd) == watched {
        if let Some(helper) = helper() {
            let _ = PostMessageW(Some(helper), WM_WORKERW_GONE, WPARAM(0), LPARAM(0));
        }
    }
}

/// Hooks `EVENT_OBJECT_DESTROY` on the WorkerW's thread, moving the hook when
/// the WorkerW changes (explorer restarted or rebuilt the layer).
fn watch_workerw(workerw: Option<isize>) {
    let target = workerw.unwrap_or(0);
    let Some((old_hook, old_target)) = with_state(|s| (s.hook, s.hook_target)) else {
        return;
    };
    if target == old_target {
        return;
    }
    if old_hook != 0 {
        unsafe {
            let _ = UnhookWinEvent(HWINEVENTHOOK(old_hook as *mut core::ffi::c_void));
        }
    }
    let mut hook = 0;
    if target != 0 {
        let (thread, pid) = win::thread_of(target);
        hook = unsafe {
            SetWinEventHook(
                EVENT_OBJECT_DESTROY,
                EVENT_OBJECT_DESTROY,
                None,
                Some(workerw_event),
                pid,
                thread,
                WINEVENT_OUTOFCONTEXT,
            )
        }
        .0 as isize;
    }
    WATCHED_WORKERW.store(if hook != 0 { target } else { 0 }, Ordering::Relaxed);
    with_state(|s| {
        s.hook = hook;
        s.hook_target = if hook != 0 { target } else { 0 };
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn same_pid_is_not_a_restart() {
        let mut watch = ShellWatch::new(100);
        assert_eq!(watch.taskbar_created(100, Instant::now()), None);
        assert_eq!(watch.taskbar_created(0, Instant::now()), None);
    }

    #[test]
    fn second_restart_within_30s_is_a_crash_loop() {
        let start = Instant::now();
        let mut watch = ShellWatch::new(100);
        assert_eq!(watch.taskbar_created(200, start), Some(false));
        assert_eq!(
            watch.taskbar_created(300, start + Duration::from_secs(10)),
            Some(true)
        );
        assert_eq!(
            watch.taskbar_created(400, start + Duration::from_secs(50)),
            Some(false)
        );
    }

    #[test]
    fn pending_retries_apply_when_ready_and_fail_when_exhausted() {
        assert_eq!(pending_step(false, 1), PendingStep::Wait);
        assert_eq!(pending_step(true, 1), PendingStep::Apply);
        assert_eq!(pending_step(false, PENDING_TRIES), PendingStep::Fail);
        // A ready layer keeps being applied past the soft limit until the hard
        // limit, when the window thread never answered.
        assert_eq!(pending_step(true, PENDING_TRIES), PendingStep::Apply);
        assert_eq!(pending_step(true, PENDING_HARD_LIMIT), PendingStep::Fail);
    }

    #[test]
    fn a_vanished_window_is_lost_only_with_its_desktop_parent() {
        assert_eq!(vanished(false, 0x10, false, true), Vanished::Quiet);
        assert_eq!(
            vanished(true, 0x10, true, false),
            Vanished::Closed,
            "host closed it"
        );
        assert_eq!(
            vanished(true, 0x10, false, true),
            Vanished::Lost(Cause::ShellRestarted),
            "explorer died"
        );
        assert_eq!(
            vanished(true, 0x10, false, false),
            Vanished::Lost(Cause::LayerRebuilt),
            "same explorer rebuilt the layer"
        );
        assert_eq!(
            vanished(true, 0, false, true),
            Vanished::Closed,
            "pending, no parent yet"
        );
    }

    #[test]
    fn first_explorer_after_none_counts_once() {
        let mut watch = ShellWatch::new(0);
        assert_eq!(watch.taskbar_created(500, Instant::now()), Some(false));
        assert_eq!(watch.taskbar_created(500, Instant::now()), None);
    }
}
