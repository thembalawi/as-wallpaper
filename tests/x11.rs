//! X11 integration tests through the public API, against a real X server,
//! window manager and desktop manager. They run only inside the X desktop
//! that `tools/lab/run.sh` starts, which sets `AS_WALLPAPER_LAB=1`; anywhere
//! else every test returns at once, so they never touch a real desktop. Run
//! serially:
//!
//! ```text
//! bash tools/lab/run.sh cargo test --locked --test x11 -- --test-threads=1
//! LAB_DESKTOP=none bash tools/lab/run.sh cargo test --locked --test x11 -- --test-threads=1
//! LAB_DESKTOP=fake-argb bash tools/lab/run.sh cargo test --locked --test x11 -- --test-threads=1
//! LAB_WM=openbox bash tools/lab/run.sh cargo test --locked --test x11 -- --test-threads=1
//! ```
//!
//! A state is expected only where the window manager lists it in
//! `_NET_SUPPORTED` ([`Lab::lists`]): openbox lists no `STICKY`, and there
//! `_NET_WM_DESKTOP` all is what keeps a window on every workspace.
//!
//! The test process defines the two RandR monitors `L` and `R` (1920x1080
//! each, side by side) on its own connection: the X server frees a monitor
//! when the client that defined it disconnects, so `xrandr --setmonitor`
//! from a script does not last. The window manager is then replaced, so it starts with the
//! two monitors. With `LAB_DESKTOP=fake-argb` the test process also
//! plays the desktop manager: a transparent 32-bit `DESKTOP` window over
//! the whole screen that owns `_NET_DESKTOP_MANAGER_S0`, like GNOME's DING.

#![cfg(target_os = "linux")]

use std::collections::HashMap;
use std::io::IoSlice;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, MutexGuard, OnceLock};
use std::time::{Duration, Instant};

use as_wallpaper::{
    AttachOptions, Cause, DesktopMode, Error, Event, Icons, InputEvent, InputOptions, Keyboard,
    Level, MonitorSelector, MouseButton, Placement, Reasons, Rect,
};
use std::os::linux::net::SocketAddrExt;
use std::os::unix::net::{SocketAddr, UnixStream};
use x11rb::connection::{Connection, RequestConnection};
use x11rb::protocol::randr::{self, ConnectionExt as _};
use x11rb::protocol::shape::{self, ConnectionExt as _};
use x11rb::protocol::xproto::{
    AtomEnum, ChangeWindowAttributesAux, ClientMessageEvent, ColormapAlloc, ConnectionExt as _,
    CreateWindowAux, EventMask, ImageFormat, MapState, PropMode, UnmapNotifyEvent, VisualClass,
    Window, WindowClass, UNMAP_NOTIFY_EVENT,
};
use x11rb::protocol::Event as XEvent;
use x11rb::rust_connection::{DefaultStream, RustConnection};
use x11rb::wrapper::ConnectionExt as _;

const LEFT: Rect = Rect::new(0, 0, 1920, 1080);
const RIGHT: Rect = Rect::new(1920, 0, 1920, 1080);
const SCREEN: Rect = Rect::new(0, 0, 3840, 1080);
const ALL_DESKTOPS: u32 = 0xFFFF_FFFF;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Desktop {
    Xfdesktop,
    None,
    FakeArgb,
}

struct Lab {
    conn: RustConnection,
    root: Window,
    desktop: Desktop,
    atoms: Mutex<HashMap<&'static str, u32>>,
}

static LAB: OnceLock<Option<Lab>> = OnceLock::new();
static EVENTS: Mutex<Vec<Event>> = Mutex::new(Vec::new());
static SERIAL: Mutex<()> = Mutex::new(());

fn lab() -> Option<(&'static Lab, MutexGuard<'static, ()>)> {
    let lab = LAB.get_or_init(setup).as_ref()?;
    let serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    Some((lab, serial))
}

fn setup() -> Option<Lab> {
    if std::env::var("AS_WALLPAPER_LAB").as_deref() != Ok("1") {
        eprintln!("skipped: X11 tests run only in the X desktop of tools/lab/run.sh");
        return None;
    }
    let desktop = match std::env::var("LAB_DESKTOP").as_deref() {
        Ok("none") => Desktop::None,
        Ok("fake-argb") => Desktop::FakeArgb,
        _ => Desktop::Xfdesktop,
    };
    let conn = connect();
    let root = conn.setup().roots[0].root;
    let lab = Lab {
        conn,
        root,
        desktop,
        atoms: Mutex::new(HashMap::new()),
    };
    lab.define_monitors();
    lab.restart_window_manager();
    if desktop == Desktop::FakeArgb {
        lab.fake_desktop();
    }
    as_wallpaper::init(record).expect("init");
    std::thread::sleep(Duration::from_millis(500));
    Some(lab)
}

fn record(event: Event) {
    EVENTS.lock().unwrap_or_else(|e| e.into_inner()).push(event);
}

/// The test display through its Unix socket. `x11rb::connect` tries only
/// the socket path, then TCP on localhost, which may hang.
fn connect() -> RustConnection {
    let display = std::env::var("DISPLAY").expect("DISPLAY");
    let number = display
        .trim_start_matches(':')
        .split('.')
        .next()
        .unwrap_or_default()
        .to_string();
    // The abstract socket first: another server may own `/tmp/.X11-unix`,
    // and then the test server listens only on the abstract name.
    let name = format!("/tmp/.X11-unix/X{number}");
    let socket = SocketAddr::from_abstract_name(name.as_bytes())
        .and_then(|address| UnixStream::connect_addr(&address))
        .or_else(|_| UnixStream::connect(&name))
        .unwrap_or_else(|e| panic!("the test display {display}: {e}"));
    let (stream, _) = DefaultStream::from_unix_stream(socket).unwrap();
    RustConnection::connect_to_stream(stream, 0).expect("the test display accepts the connection")
}

fn wait(ms: u64, mut done: impl FnMut() -> bool) -> bool {
    let end = Instant::now() + Duration::from_millis(ms);
    loop {
        if done() {
            return true;
        }
        if Instant::now() >= end {
            return false;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// Polls every 2 ms: for a state that lasts only until the guard puts it back
/// (its delay is 20 ms).
fn wait_fast(ms: u64, mut done: impl FnMut() -> bool) -> bool {
    let end = Instant::now() + Duration::from_millis(ms);
    loop {
        if done() {
            return true;
        }
        if Instant::now() >= end {
            return false;
        }
        std::thread::sleep(Duration::from_millis(2));
    }
}

fn dump_line(hwnd: isize) -> String {
    let dump = as_wallpaper::dump_desktop();
    let key = format!("  {hwnd:#x} attached=");
    dump.lines()
        .find(|line| line.starts_with(&key))
        .unwrap_or_default()
        .to_string()
}

fn desks_raised() -> u32 {
    as_wallpaper::dump_desktop()
        .lines()
        .find_map(|line| {
            line.strip_prefix("desk windows raised: ")?
                .strip_suffix(" times")?
                .parse()
                .ok()
        })
        .expect("the dump counts the raises of the desk windows")
}

fn mark() -> usize {
    EVENTS.lock().unwrap_or_else(|e| e.into_inner()).len()
}

fn events_since(since: usize) -> Vec<Event> {
    EVENTS.lock().unwrap_or_else(|e| e.into_inner())[since..].to_vec()
}

fn wait_event(since: usize, ms: u64, mut matches: impl FnMut(&Event) -> bool) -> Option<Event> {
    let mut found = None;
    wait(ms, || {
        found = events_since(since).into_iter().find(|e| matches(e));
        found.is_some()
    });
    found
}

fn run(program: &str, args: &[&str]) -> String {
    let output = Command::new(program)
        .args(args)
        .stdin(Stdio::null())
        .output()
        .unwrap_or_else(|e| panic!("{program}: {e}"));
    String::from_utf8_lossy(&output.stdout).trim().to_string()
}

impl Lab {
    fn atom(&self, name: &'static str) -> u32 {
        let mut atoms = self.atoms.lock().unwrap_or_else(|e| e.into_inner());
        *atoms.entry(name).or_insert_with(|| {
            self.conn
                .intern_atom(false, name.as_bytes())
                .unwrap()
                .reply()
                .unwrap()
                .atom
        })
    }

    fn flush(&self) {
        self.conn.flush().unwrap();
    }

    fn get32(&self, window: Window, property: u32) -> Option<Vec<u32>> {
        let reply = self
            .conn
            .get_property(false, window, property, AtomEnum::ANY, 0, 1024)
            .ok()?
            .reply()
            .ok()?;
        let values: Vec<u32> = reply.value32()?.collect();
        Some(values)
    }

    fn atoms_of(&self, window: Window, property: &'static str) -> Vec<u32> {
        self.get32(window, self.atom(property)).unwrap_or_default()
    }

    fn atom_names(&self, values: &[u32]) -> Vec<String> {
        values
            .iter()
            .map(|a| {
                self.conn
                    .get_atom_name(*a)
                    .ok()
                    .and_then(|c| c.reply().ok())
                    .map(|r| String::from_utf8_lossy(&r.name).into_owned())
                    .unwrap_or_else(|| format!("{a}"))
            })
            .collect()
    }

    fn describe(&self, window: Window) -> String {
        format!(
            "type={:?} state={:?} desktop={:x?} wm_state={:?} viewable={} rect={:?}",
            self.atom_names(&self.atoms_of(window, "_NET_WM_WINDOW_TYPE")),
            self.atom_names(&self.atoms_of(window, "_NET_WM_STATE")),
            self.atoms_of(window, "_NET_WM_DESKTOP"),
            self.wm_state(window),
            self.viewable(window),
            self.rect(window),
        )
    }

    fn lists(&self, name: &'static str) -> bool {
        self.atoms_of(self.root, "_NET_SUPPORTED")
            .contains(&self.atom(name))
    }

    fn undecorated(&self, window: Window) -> bool {
        self.get32(window, self.atom("_MOTIF_WM_HINTS"))
            .is_some_and(|m| m.len() >= 3 && m[0] & 2 != 0 && m[2] == 0)
    }

    fn attached_shown(&self, window: Window) -> bool {
        self.viewable(window)
            && self.wm_state(window) == Some(1)
            && self.atoms_of(window, "_NET_WM_WINDOW_TYPE")
                == vec![self.atom("_NET_WM_WINDOW_TYPE_DESKTOP")]
            && self.atoms_of(window, "_NET_WM_DESKTOP") == vec![ALL_DESKTOPS]
            && self.has_state(window, "_NET_WM_STATE_SKIP_TASKBAR")
            && self.undecorated(window)
    }

    fn shown_as_normal(&self, window: Window) -> bool {
        self.viewable(window)
            && self.wm_state(window) == Some(1)
            && self.atoms_of(window, "_NET_WM_WINDOW_TYPE").is_empty()
            && !self.has_state(window, "_NET_WM_STATE_BELOW")
    }

    fn make_normal(&self, window: Window) {
        self.set_atoms(
            window,
            "_NET_WM_WINDOW_TYPE",
            &[self.atom("_NET_WM_WINDOW_TYPE_NORMAL")],
        );
    }

    fn has_state(&self, window: Window, state: &'static str) -> bool {
        self.atoms_of(window, "_NET_WM_STATE")
            .contains(&self.atom(state))
    }

    fn set_atoms(&self, window: Window, property: &'static str, values: &[u32]) {
        self.conn
            .change_property32(
                PropMode::REPLACE,
                window,
                self.atom(property),
                AtomEnum::ATOM,
                values,
            )
            .unwrap();
        self.flush();
    }

    fn wm_state(&self, window: Window) -> Option<u32> {
        self.get32(window, self.atom("WM_STATE"))
            .and_then(|v| v.first().copied())
    }

    fn viewable(&self, window: Window) -> bool {
        self.conn
            .get_window_attributes(window)
            .ok()
            .and_then(|c| c.reply().ok())
            .is_some_and(|r| r.map_state == MapState::VIEWABLE)
    }

    fn rect(&self, window: Window) -> Option<Rect> {
        let geometry = self.conn.get_geometry(window).ok()?.reply().ok()?;
        let origin = self
            .conn
            .translate_coordinates(window, self.root, 0, 0)
            .ok()?
            .reply()
            .ok()?;
        Some(Rect::new(
            i32::from(origin.dst_x),
            i32::from(origin.dst_y),
            i32::from(geometry.width),
            i32::from(geometry.height),
        ))
    }

    fn active(&self) -> Window {
        self.get32(self.root, self.atom("_NET_ACTIVE_WINDOW"))
            .and_then(|v| v.first().copied())
            .unwrap_or(0)
    }

    fn stacking(&self) -> Vec<Window> {
        self.get32(self.root, self.atom("_NET_CLIENT_LIST_STACKING"))
            .unwrap_or_default()
    }

    fn desktop_owner(&self) -> Window {
        self.conn
            .get_selection_owner(self.atom("_NET_DESKTOP_MANAGER_S0"))
            .ok()
            .and_then(|c| c.reply().ok())
            .map(|r| r.owner)
            .unwrap_or(0)
    }

    fn desk_windows(&self, ours: Window) -> Vec<Window> {
        let desktop = self.atom("_NET_WM_WINDOW_TYPE_DESKTOP");
        self.stacking()
            .into_iter()
            .filter(|w| *w != ours)
            .filter(|w| self.atoms_of(*w, "_NET_WM_WINDOW_TYPE").first() == Some(&desktop))
            .collect()
    }

    fn root_message(&self, window: Window, kind: &'static str, data: [u32; 5]) {
        let event = ClientMessageEvent::new(32, window, self.atom(kind), data);
        self.conn
            .send_event(
                false,
                self.root,
                EventMask::SUBSTRUCTURE_REDIRECT | EventMask::SUBSTRUCTURE_NOTIFY,
                event,
            )
            .unwrap();
        self.flush();
    }

    fn define_monitors(&self) {
        let output = self
            .conn
            .randr_get_screen_resources_current(self.root)
            .unwrap()
            .reply()
            .unwrap()
            .outputs
            .first()
            .copied();
        for (name, rect, primary, outputs) in [
            // R takes the screen's only output, which drops the automatic
            // monitor that output would make. GDK (so xfwm4) reads a monitor
            // through its first output and skips one without: xfwm4 sees R
            // alone, which is where the tests maximise and fullscreen.
            ("L", LEFT, true, Vec::new()),
            ("R", RIGHT, false, output.into_iter().collect::<Vec<_>>()),
        ] {
            let monitor = randr::MonitorInfo {
                name: self.atom(name),
                primary,
                automatic: false,
                x: rect.x as i16,
                y: rect.y as i16,
                width: rect.width as u16,
                height: rect.height as u16,
                width_in_millimeters: 508,
                height_in_millimeters: 286,
                outputs,
            };
            self.conn
                .randr_set_monitor(self.root, monitor)
                .unwrap()
                .check()
                .unwrap_or_else(|e| panic!("RRSetMonitor {name}: {e:?}"));
        }
    }

    fn wm_check(&self) -> Window {
        self.get32(self.root, self.atom("_NET_SUPPORTING_WM_CHECK"))
            .and_then(|v| v.first().copied())
            .unwrap_or(0)
    }

    /// Replaces the window manager, so it starts with the monitors defined: xfwm4
    /// does not pick up monitors added while it runs, and would maximise windows
    /// over the whole screen.
    fn restart_window_manager(&self) {
        let command = match std::env::var("LAB_WM").as_deref() {
            Ok("xfwm4") | Err(_) => "xfwm4 --replace --compositor=\"$LAB_COMPOSITOR\" --vblank=off",
            Ok("openbox") => "openbox --replace",
            Ok(_) => return,
        };
        let before = self.wm_check();
        let script =
            format!("{command} </dev/null >>\"${{LAB_LOGS:-/tmp}}/wm-restart.log\" 2>&1 &");
        let started = Command::new("sh")
            .args(["-c", &script])
            .status()
            .expect("the window manager restarts");
        assert!(started.success());
        assert!(
            wait(10_000, || {
                let now = self.wm_check();
                now != 0 && now != before
            }),
            "the window manager is back"
        );
    }

    fn fake_desktop(&self) {
        let screen = &self.conn.setup().roots[0];
        let visual = screen
            .allowed_depths
            .iter()
            .filter(|d| d.depth == 32)
            .flat_map(|d| d.visuals.iter())
            .find(|v| v.class == VisualClass::TRUE_COLOR)
            .expect("a 32-bit visual")
            .visual_id;
        let colormap = self.conn.generate_id().unwrap();
        self.conn
            .create_colormap(ColormapAlloc::NONE, colormap, self.root, visual)
            .unwrap();
        let window = self.conn.generate_id().unwrap();
        self.conn
            .create_window(
                32,
                window,
                self.root,
                0,
                0,
                SCREEN.width as u16,
                SCREEN.height as u16,
                0,
                WindowClass::INPUT_OUTPUT,
                visual,
                &CreateWindowAux::new()
                    .background_pixel(0)
                    .border_pixel(0)
                    .colormap(colormap),
            )
            .unwrap();
        let desktop = self.atom("_NET_WM_WINDOW_TYPE_DESKTOP");
        self.set_atoms(window, "_NET_WM_WINDOW_TYPE", &[desktop]);
        self.conn
            .change_property8(
                PropMode::REPLACE,
                window,
                AtomEnum::WM_CLASS,
                AtomEnum::STRING,
                b"fakedesk\0FakeDesk\0",
            )
            .unwrap();
        self.conn
            .set_selection_owner(window, self.atom("_NET_DESKTOP_MANAGER_S0"), 0u32)
            .unwrap();
        self.conn.map_window(window).unwrap();
        self.flush();
        assert!(
            wait(3000, || self.viewable(window)),
            "the fake desktop window maps"
        );
    }

    fn expected_icons(&self) -> Icons {
        match self.desktop {
            Desktop::Xfdesktop => Icons::Covered,
            Desktop::None => Icons::Absent,
            Desktop::FakeArgb => Icons::Above,
        }
    }

    fn expects_below(&self) -> bool {
        self.desktop != Desktop::FakeArgb
    }

    /// One XTEST `FakeInput` request (x11rb has no XTEST binding here, so
    /// it is written by hand: 36 bytes). Unlike a pointer warp, it makes
    /// the raw events a real device makes.
    fn fake_input(&self, kind: u8, detail: u8, x: i16, y: i16) {
        let info = self
            .conn
            .extension_information("XTEST")
            .unwrap()
            .expect("the XTEST extension");
        let mut request = [0u8; 36];
        request[0] = info.major_opcode;
        request[1] = 2;
        request[2..4].copy_from_slice(&9u16.to_ne_bytes());
        request[4] = kind;
        request[5] = detail;
        request[12..16].copy_from_slice(&self.root.to_ne_bytes());
        request[24..26].copy_from_slice(&x.to_ne_bytes());
        request[26..28].copy_from_slice(&y.to_ne_bytes());
        self.conn
            .send_request_without_reply(&[IoSlice::new(&request)], Vec::new())
            .unwrap()
            .check()
            .unwrap();
    }

    fn move_pointer(&self, x: i16, y: i16) {
        self.fake_input(6, 0, x, y);
    }

    fn click(&self, button: u8) {
        self.fake_input(4, button, 0, 0);
        self.fake_input(5, button, 0, 0);
    }

    fn keycode(&self, keysym: u32) -> u8 {
        let setup = self.conn.setup();
        let (min, max) = (setup.min_keycode, setup.max_keycode);
        let map = self
            .conn
            .get_keyboard_mapping(min, max - min + 1)
            .unwrap()
            .reply()
            .unwrap();
        let per = usize::from(map.keysyms_per_keycode);
        let index = map
            .keysyms
            .chunks(per)
            .position(|syms| syms.first() == Some(&keysym))
            .expect("a keycode for the keysym");
        min + index as u8
    }

    fn root_pixel(&self, x: i16, y: i16) -> u32 {
        let image = self
            .conn
            .get_image(ImageFormat::Z_PIXMAP, self.root, x, y, 1, 1, !0)
            .unwrap()
            .reply()
            .unwrap();
        let d = &image.data;
        u32::from_le_bytes([d[0], d[1], d[2], 0])
    }
}

struct Win<'a> {
    lab: &'a Lab,
    id: Window,
}

impl<'a> Win<'a> {
    /// `pid`: write this process's `_NET_WM_PID`, as GTK does.
    fn new(lab: &'a Lab, rect: Rect, color: u32, pid: Option<u32>) -> Self {
        let id = lab.conn.generate_id().unwrap();
        lab.conn
            .create_window(
                0,
                id,
                lab.root,
                rect.x as i16,
                rect.y as i16,
                rect.width as u16,
                rect.height as u16,
                0,
                WindowClass::INPUT_OUTPUT,
                0,
                &CreateWindowAux::new().background_pixel(color),
            )
            .unwrap();
        lab.conn
            .change_property8(
                PropMode::REPLACE,
                id,
                AtomEnum::WM_NAME,
                AtomEnum::STRING,
                b"as-wallpaper test",
            )
            .unwrap();
        lab.conn
            .change_property8(
                PropMode::REPLACE,
                id,
                AtomEnum::WM_CLASS,
                AtomEnum::STRING,
                b"x11test\0X11Test\0",
            )
            .unwrap();
        // A user-given position and size (ICCCM `WM_NORMAL_HINTS`), which
        // window managers honour instead of placing the window themselves.
        let mut hints = [0u32; 18];
        hints[..5].copy_from_slice(&[
            3,
            rect.x as u32,
            rect.y as u32,
            rect.width as u32,
            rect.height as u32,
        ]);
        lab.conn
            .change_property32(
                PropMode::REPLACE,
                id,
                AtomEnum::WM_NORMAL_HINTS,
                AtomEnum::WM_SIZE_HINTS,
                &hints,
            )
            .unwrap();
        if let Some(pid) = pid {
            lab.conn
                .change_property32(
                    PropMode::REPLACE,
                    id,
                    lab.atom("_NET_WM_PID"),
                    AtomEnum::CARDINAL,
                    &[pid],
                )
                .unwrap();
        }
        lab.conn.map_window(id).unwrap();
        lab.flush();
        assert!(
            wait(3000, || lab.viewable(id) && lab.wm_state(id) == Some(1)),
            "the window manager maps the test window"
        );
        Win { lab, id }
    }

    fn ours(lab: &'a Lab, rect: Rect, color: u32) -> Self {
        Self::new(lab, rect, color, Some(std::process::id()))
    }

    fn hwnd(&self) -> isize {
        self.id as isize
    }
}

impl Drop for Win<'_> {
    fn drop(&mut self) {
        let _ = self.lab.conn.destroy_window(self.id);
        let _ = self.lab.conn.flush();
        // Let the core see the destruction before the next test.
        std::thread::sleep(Duration::from_millis(100));
    }
}

fn on(placement: Placement, input: InputOptions) -> AttachOptions {
    AttachOptions { placement, input }
}

fn on_monitor(name: &str) -> AttachOptions {
    on(
        Placement::Monitor(MonitorSelector::Device(name.into())),
        InputOptions::default(),
    )
}

#[test]
fn monitors_are_left_and_right() {
    let Some((_lab, _serial)) = lab() else {
        return;
    };
    let monitors = as_wallpaper::monitors().unwrap();
    let found: Vec<(String, Rect, bool)> = monitors
        .iter()
        .map(|m| (m.device.clone(), m.rect, m.primary))
        .collect();
    assert_eq!(
        found,
        vec![("L".into(), LEFT, true), ("R".into(), RIGHT, false)],
        "{monitors:?}"
    );
    assert!(monitors.iter().all(|m| m.scale > 0.0));
}

#[test]
fn attach_writes_desktop_properties_and_detach_restores_them() {
    let Some((lab, _serial)) = lab() else {
        return;
    };
    let original = Rect::new(300, 200, 400, 300);
    let w = Win::ours(lab, original, 0x00AA_2222);
    let before = lab.rect(w.id).unwrap();
    let since = mark();
    let attached = as_wallpaper::attach(w.hwnd(), on_monitor("L")).unwrap();
    assert_eq!(attached.mode, DesktopMode::DesktopType);
    assert_eq!(attached.rect, LEFT);
    assert_eq!(attached.monitor.as_deref(), Some("L"));
    assert_eq!(attached.icons, lab.expected_icons());
    assert!(!attached.pending);

    let desktop = lab.atom("_NET_WM_WINDOW_TYPE_DESKTOP");
    assert_eq!(lab.atoms_of(w.id, "_NET_WM_WINDOW_TYPE"), vec![desktop]);
    for state in [
        "_NET_WM_STATE_STICKY",
        "_NET_WM_STATE_SKIP_TASKBAR",
        "_NET_WM_STATE_SKIP_PAGER",
    ] {
        // Set exactly when listed: an unlisted one would be dropped again.
        assert_eq!(
            lab.has_state(w.id, state),
            lab.lists(state),
            "{state}: {}",
            lab.describe(w.id)
        );
    }
    assert_eq!(
        lab.has_state(w.id, "_NET_WM_STATE_BELOW"),
        lab.expects_below()
    );
    assert_eq!(
        lab.atoms_of(w.id, "_NET_WM_DESKTOP"),
        vec![ALL_DESKTOPS],
        "on every workspace"
    );
    let motif = lab.atoms_of(w.id, "_MOTIF_WM_HINTS");
    assert!(
        motif[0] & 2 != 0 && motif[2] == 0,
        "no decorations: {motif:?}"
    );
    assert!(lab.viewable(w.id));
    assert_eq!(lab.rect(w.id), Some(LEFT));
    assert!(wait_event(since, 1000, |e| matches!(e,
        Event::Attached { hwnd, info } if *hwnd == w.hwnd() && info.rect == LEFT))
    .is_some());

    let state = as_wallpaper::state(w.hwnd()).unwrap();
    assert!(state.attached);
    assert_eq!(state.icons, lab.expected_icons());

    let capabilities = as_wallpaper::capabilities();
    assert!(capabilities.supported);
    assert_eq!(capabilities.mode, Some(DesktopMode::DesktopType));
    assert_eq!(capabilities.keyboard, Keyboard::Available);
    assert_eq!(capabilities.icons, lab.expected_icons());
    assert!(as_wallpaper::dump_desktop().contains(&format!("{:#x}", w.id)));
    assert_eq!(as_wallpaper::repaint_desktop(), Ok(()));

    let since = mark();
    as_wallpaper::detach(w.hwnd()).unwrap();
    assert!(lab.atoms_of(w.id, "_NET_WM_WINDOW_TYPE").is_empty());
    for state in ["_NET_WM_STATE_STICKY", "_NET_WM_STATE_BELOW"] {
        assert!(!lab.has_state(w.id, state), "{state} removed");
    }
    assert!(lab.viewable(w.id));
    assert!(
        wait(1000, || lab.rect(w.id) == Some(before)),
        "back at {before:?}, is {:?}",
        lab.rect(w.id)
    );
    assert!(wait_event(since, 1000, |e| *e == Event::Detached { hwnd: w.hwnd() }).is_some());
    assert_eq!(as_wallpaper::state(w.hwnd()), None);
    assert_eq!(as_wallpaper::detach(w.hwnd()), Err(Error::NotAttached));
}

#[test]
fn refuses_missing_and_foreign_windows() {
    let Some((lab, _serial)) = lab() else {
        return;
    };
    assert_eq!(
        as_wallpaper::attach(0x7FF_FFFF, AttachOptions::default()).unwrap_err(),
        Error::InvalidWindow
    );
    let foreign = Win::new(lab, Rect::new(100, 100, 200, 150), 0x0022_2222, Some(1));
    assert!(matches!(
        as_wallpaper::attach(foreign.hwnd(), AttachOptions::default()),
        Err(Error::InvalidArgument(_))
    ));
    assert_eq!(
        as_wallpaper::set_level(foreign.hwnd(), Level::Desktop),
        Err(Error::Unsupported("Level::Desktop is not implemented yet"))
    );
    assert!(
        matches!(
            as_wallpaper::set_level(foreign.hwnd(), Level::Pinned),
            Err(Error::InvalidArgument(_))
        ),
        "a window of another process is not pinned"
    );
    assert!(!lab.has_state(foreign.id, "_NET_WM_STATE_ABOVE"));
    assert_eq!(as_wallpaper::state(foreign.hwnd()), None);
}

#[test]
fn refuses_child_windows_and_frames() {
    let Some((lab, _serial)) = lab() else {
        return;
    };
    let parent = Win::ours(lab, Rect::new(200, 200, 300, 200), 0x0044_2200);
    let child = lab.conn.generate_id().unwrap();
    lab.conn
        .create_window(
            0,
            child,
            parent.id,
            10,
            10,
            50,
            50,
            0,
            WindowClass::INPUT_OUTPUT,
            0,
            &CreateWindowAux::new().background_pixel(0x0000_00FF),
        )
        .unwrap();
    lab.conn.map_window(child).unwrap();
    lab.flush();
    assert_eq!(
        as_wallpaper::attach(child as isize, AttachOptions::default()),
        Err(Error::InvalidWindow),
        "a child window"
    );
    assert_eq!(as_wallpaper::state(child as isize), None);
    lab.conn.destroy_window(child).unwrap();
    lab.flush();
    let frame = lab
        .conn
        .query_tree(parent.id)
        .unwrap()
        .reply()
        .unwrap()
        .parent;
    if frame != lab.root {
        assert_eq!(
            as_wallpaper::attach(frame as isize, AttachOptions::default()),
            Err(Error::InvalidWindow),
            "a frame"
        );
    }
    assert!(!as_wallpaper::state(parent.hwnd()).is_some_and(|s| s.attached));
}

#[test]
fn refuses_the_window_managers_own_windows() {
    let Some((lab, _serial)) = lab() else {
        return;
    };
    let client = Win::ours(lab, Rect::new(200, 200, 300, 200), 0x0044_2200);
    let frame = lab
        .conn
        .query_tree(client.id)
        .unwrap()
        .reply()
        .unwrap()
        .parent;
    let base = !lab.conn.setup().resource_id_mask;
    let wm_base = lab.wm_check() & base;
    let mut pending: Vec<Window> = lab
        .conn
        .query_tree(lab.root)
        .unwrap()
        .reply()
        .unwrap()
        .children
        .into_iter()
        .filter(|&w| w & base == wm_base)
        .collect();
    if frame != lab.root {
        pending.push(frame);
    }
    let mut own = Vec::new();
    while let Some(w) = pending.pop() {
        if w & base != wm_base || own.contains(&w) {
            continue;
        }
        own.push(w);
        if let Ok(tree) = lab.conn.query_tree(w).unwrap().reply() {
            pending.extend(tree.children);
        }
    }
    assert!(!own.is_empty(), "the window manager has windows");
    let accepted: Vec<_> = own
        .iter()
        .filter(|&&w| as_wallpaper::attach(w as isize, AttachOptions::default()).is_ok())
        .map(|w| format!("{w:#x}"))
        .collect();
    assert!(
        accepted.is_empty(),
        "window manager windows accepted: {accepted:?}"
    );
    assert!(!as_wallpaper::state(client.hwnd()).is_some_and(|s| s.attached));
}

#[test]
fn takes_a_framed_client_that_has_no_wm_state_yet() {
    let Some((lab, _serial)) = lab() else {
        return;
    };
    let client = Win::ours(lab, Rect::new(200, 200, 300, 200), 0x0044_2200);
    let frame = lab
        .conn
        .query_tree(client.id)
        .unwrap()
        .reply()
        .unwrap()
        .parent;
    if frame == lab.root {
        return;
    }
    lab.conn
        .delete_property(client.id, lab.atom("WM_STATE"))
        .unwrap();
    lab.conn.get_input_focus().unwrap().reply().unwrap();
    assert!(as_wallpaper::attach(client.hwnd(), AttachOptions::default()).is_ok());
    as_wallpaper::detach(client.hwnd()).unwrap();
}

#[test]
fn refuses_a_window_embedded_in_another_clients_window() {
    let Some((lab, _serial)) = lab() else {
        return;
    };
    let other = connect();
    let parent = other.generate_id().unwrap();
    other
        .create_window(
            0,
            parent,
            lab.root,
            600,
            300,
            400,
            300,
            0,
            WindowClass::INPUT_OUTPUT,
            0,
            &CreateWindowAux::new().background_pixel(0x0000_FF00),
        )
        .unwrap();
    other.map_window(parent).unwrap();
    other.flush().unwrap();
    assert!(
        wait(3000, || lab.viewable(parent)
            && lab.wm_state(parent) == Some(1)),
        "the window manager manages the embedding window"
    );
    let child = lab.conn.generate_id().unwrap();
    lab.conn
        .create_window(
            0,
            child,
            parent,
            20,
            20,
            100,
            80,
            0,
            WindowClass::INPUT_OUTPUT,
            0,
            &CreateWindowAux::new().background_pixel(0x00FF_0000),
        )
        .unwrap();
    lab.conn.map_window(child).unwrap();
    lab.flush();
    assert!(wait(2000, || lab.viewable(child)));
    let rect = lab.rect(child);
    assert_eq!(
        as_wallpaper::attach(child as isize, on_monitor("L")),
        Err(Error::InvalidWindow)
    );
    assert_eq!(as_wallpaper::state(child as isize), None);
    assert!(lab.viewable(child), "still mapped");
    assert_eq!(lab.rect(child), rect, "still in place");
    assert_eq!(
        lab.conn.query_tree(child).unwrap().reply().unwrap().parent,
        parent,
        "still embedded"
    );
    assert_eq!(lab.wm_state(child), None);
    assert!(lab.atoms_of(child, "_NET_WM_WINDOW_TYPE").is_empty());
    assert!(lab.atoms_of(child, "_NET_WM_STATE").is_empty());
    other.destroy_window(parent).unwrap();
    other.flush().unwrap();
}

#[test]
fn refuses_a_window_embedded_in_an_unmanaged_window_of_another_client() {
    let Some((lab, _serial)) = lab() else {
        return;
    };
    let other = connect();
    for override_redirect in [true, false] {
        let parent = other.generate_id().unwrap();
        other
            .create_window(
                0,
                parent,
                lab.root,
                600,
                300,
                400,
                300,
                0,
                WindowClass::INPUT_OUTPUT,
                0,
                &CreateWindowAux::new()
                    .background_pixel(0x0000_FF00)
                    .override_redirect(u32::from(override_redirect)),
            )
            .unwrap();
        if override_redirect {
            other.map_window(parent).unwrap();
        }
        other.flush().unwrap();
        let child = lab.conn.generate_id().unwrap();
        lab.conn
            .create_window(
                0,
                child,
                parent,
                20,
                20,
                100,
                80,
                0,
                WindowClass::INPUT_OUTPUT,
                0,
                &CreateWindowAux::new().background_pixel(0x00FF_0000),
            )
            .unwrap();
        lab.conn.map_window(child).unwrap();
        lab.flush();
        let rect = lab.rect(child);
        assert_eq!(
            as_wallpaper::attach(child as isize, on_monitor("L")),
            Err(Error::InvalidWindow),
            "override_redirect {override_redirect}"
        );
        assert_eq!(as_wallpaper::state(child as isize), None);
        assert_eq!(lab.rect(child), rect, "still in place");
        other.destroy_window(parent).unwrap();
        other.flush().unwrap();
    }
}

#[test]
fn stacks_above_xfdesktop_with_icons_covered() {
    let Some((lab, _serial)) = lab() else {
        return;
    };
    if lab.desktop != Desktop::Xfdesktop {
        return;
    }
    let w = Win::ours(lab, Rect::new(100, 100, 300, 200), 0x0022_AA22);
    let attached = as_wallpaper::attach(w.hwnd(), on_monitor("L")).unwrap();
    assert_eq!(attached.icons, Icons::Covered);
    let desks = lab.desk_windows(w.id);
    assert!(!desks.is_empty(), "xfdesktop's window is in the stacking");
    let stacking = lab.stacking();
    let ours = stacking.iter().position(|x| *x == w.id).unwrap();
    for desk in desks {
        let theirs = stacking.iter().position(|x| *x == desk).unwrap();
        assert!(ours > theirs, "above xfdesktop: {stacking:x?}");
    }
}

#[test]
fn root_pixels_show_the_attached_window() {
    let Some((lab, _serial)) = lab() else {
        return;
    };
    let color = 0x0033_AA55;
    let w = Win::ours(lab, Rect::new(100, 100, 300, 200), color);
    as_wallpaper::attach(w.hwnd(), on_monitor("L")).unwrap();
    assert!(
        wait(2000, || lab.root_pixel(960, 540) == color),
        "the root window shows the wallpaper: {:06x}",
        lab.root_pixel(960, 540)
    );
    if let Ok(path) = std::env::var("LAB_SHOT") {
        let status = Command::new("import")
            .args(["-window", "root", &path])
            .status()
            .expect("ImageMagick import");
        assert!(status.success(), "screenshot to {path}");
    }
}

#[test]
fn placement_follows_left_right_and_span() {
    let Some((lab, _serial)) = lab() else {
        return;
    };
    let w = Win::ours(lab, Rect::new(100, 100, 300, 200), 0x0022_22AA);
    as_wallpaper::attach(w.hwnd(), on_monitor("L")).unwrap();
    assert_eq!(lab.rect(w.id), Some(LEFT));

    let since = mark();
    as_wallpaper::set_placement(
        w.hwnd(),
        Placement::Monitor(MonitorSelector::Device("R".into())),
    )
    .unwrap();
    assert!(
        wait(2000, || lab.rect(w.id) == Some(RIGHT)),
        "on R: {:?}",
        lab.rect(w.id)
    );
    assert!(wait_event(since, 1000, |e| matches!(e,
        Event::Geometry { hwnd, rect, monitor, .. }
            if *hwnd == w.hwnd() && *rect == RIGHT && monitor.as_deref() == Some("R")))
    .is_some());
    assert_eq!(
        as_wallpaper::state(w.hwnd()).unwrap().monitor.as_deref(),
        Some("R")
    );

    as_wallpaper::set_placement(w.hwnd(), Placement::Span).unwrap();
    assert!(
        wait(2000, || lab.rect(w.id) == Some(SCREEN)),
        "spans both: {:?}",
        lab.rect(w.id)
    );
    assert_eq!(
        as_wallpaper::set_placement(
            w.hwnd(),
            Placement::Monitor(MonitorSelector::Device("nowhere".into()))
        ),
        Err(Error::MonitorNotFound)
    );
}

#[test]
fn guard_restores_what_another_client_changes() {
    let Some((lab, _serial)) = lab() else {
        return;
    };
    let w = Win::ours(lab, Rect::new(100, 100, 300, 200), 0x0055_5555);
    as_wallpaper::attach(w.hwnd(), on_monitor("L")).unwrap();
    let sticky = lab.lists("_NET_WM_STATE_STICKY");
    let attached_again = || {
        let below = lab.has_state(w.id, "_NET_WM_STATE_BELOW") == lab.expects_below();
        below
            && lab.has_state(w.id, "_NET_WM_STATE_STICKY") == sticky
            && lab.has_state(w.id, "_NET_WM_STATE_SKIP_TASKBAR")
            && lab.atoms_of(w.id, "_NET_WM_WINDOW_TYPE")
                == vec![lab.atom("_NET_WM_WINDOW_TYPE_DESKTOP")]
            && lab.atoms_of(w.id, "_NET_WM_DESKTOP") == vec![ALL_DESKTOPS]
            && lab.viewable(w.id)
    };

    // A second client rewrites the properties of the mapped window, as a
    // toolkit does (xfwm4 ignores a pager's requests to take states from a
    // desktop-type window, so those would change nothing to restore).
    lab.set_atoms(
        w.id,
        "_NET_WM_STATE",
        &[lab.atom("_NET_WM_STATE_SKIP_PAGER")],
    );
    lab.conn
        .change_property32(
            PropMode::REPLACE,
            w.id,
            lab.atom("_NET_WM_DESKTOP"),
            AtomEnum::CARDINAL,
            &[0],
        )
        .unwrap();
    lab.flush();
    // The change must be seen first, or the check below proves nothing.
    // `SKIP_TASKBAR`: every window manager here lists it.
    assert!(
        wait_fast(2000, || !lab.has_state(w.id, "_NET_WM_STATE_SKIP_TASKBAR")
            || lab.atoms_of(w.id, "_NET_WM_DESKTOP") == vec![0]),
        "the other client's change is seen: {}",
        lab.describe(w.id)
    );
    assert!(
        wait(2000, attached_again),
        "the guard restores the states: {}",
        lab.describe(w.id)
    );

    // GTK's hide and show: withdraw, rewrite the states without BELOW and
    // the type as a normal window, map again.
    lab.conn.unmap_window(w.id).unwrap();
    let event = UnmapNotifyEvent {
        response_type: UNMAP_NOTIFY_EVENT,
        sequence: 0,
        event: lab.root,
        window: w.id,
        from_configure: false,
    };
    lab.conn
        .send_event(
            false,
            lab.root,
            EventMask::SUBSTRUCTURE_REDIRECT | EventMask::SUBSTRUCTURE_NOTIFY,
            event,
        )
        .unwrap();
    lab.flush();
    assert!(wait(2000, || lab.wm_state(w.id) != Some(1)), "withdrawn");
    lab.set_atoms(
        w.id,
        "_NET_WM_WINDOW_TYPE",
        &[lab.atom("_NET_WM_WINDOW_TYPE_NORMAL")],
    );
    lab.set_atoms(w.id, "_NET_WM_STATE", &[]);
    lab.conn.map_window(w.id).unwrap();
    lab.flush();
    assert!(
        wait(3000, attached_again),
        "the guard restores type and states after hide and show: {}",
        lab.describe(w.id)
    );
    assert!(as_wallpaper::state(w.hwnd()).unwrap().attached);
}

#[test]
fn guard_restores_an_iconic_window() {
    let Some((lab, _serial)) = lab() else {
        return;
    };
    let w = Win::ours(lab, Rect::new(100, 100, 300, 200), 0x0033_3355);
    as_wallpaper::attach(w.hwnd(), on_monitor("L")).unwrap();
    // ICCCM 4.1.4: a client asks for the iconic state, as `xdotool
    // windowminimize` does.
    lab.root_message(w.id, "WM_CHANGE_STATE", [3, 0, 0, 0, 0]);
    if !wait_fast(2000, || lab.wm_state(w.id) == Some(3)) {
        // openbox never iconifies a desktop-type window.
        assert!(
            lab.viewable(w.id) && lab.wm_state(w.id) == Some(1),
            "neither iconic nor shown: {}",
            lab.describe(w.id)
        );
        eprintln!("skipped: this window manager does not iconify a desktop-type window");
        return;
    }
    assert!(
        wait(3000, || lab.wm_state(w.id) == Some(1) && lab.viewable(w.id)),
        "the guard shows the iconic window again: {}",
        lab.describe(w.id)
    );
    assert!(as_wallpaper::state(w.hwnd()).unwrap().attached);
}

#[test]
fn the_guard_stops_against_a_client_that_always_undoes_it() {
    let Some((lab, _serial)) = lab() else {
        return;
    };
    let w = Win::ours(lab, Rect::new(100, 100, 300, 200), 0x0055_3333);
    as_wallpaper::attach(w.hwnd(), on_monitor("L")).unwrap();
    let motif = lab.atom("_MOTIF_WM_HINTS");
    let undecorated = || {
        lab.get32(w.id, motif)
            .is_some_and(|m| m.len() >= 3 && m[0] & 2 != 0 && m[2] == 0)
    };
    let failed = |since: usize| {
        events_since(since)
            .into_iter()
            .filter(|e| matches!(e, Event::AttachFailed { hwnd, .. } if *hwnd == w.hwnd()))
            .count()
    };
    let since = mark();
    // A client that writes decorations back every 50 ms, whatever the
    // guard does, for at most 8 s.
    let end = Instant::now() + Duration::from_secs(8);
    while Instant::now() < end && failed(since) == 0 {
        lab.conn
            .change_property32(PropMode::REPLACE, w.id, motif, motif, &[2, 0, 1, 0, 0])
            .unwrap();
        lab.flush();
        std::thread::sleep(Duration::from_millis(50));
    }
    assert_eq!(failed(since), 1, "{:?}", events_since(since));
    let error = events_since(since).into_iter().find_map(|e| match e {
        Event::AttachFailed { error, dump, .. } => Some((error, dump)),
        _ => None,
    });
    assert!(
        matches!(&error, Some((Error::Unsupported(_), dump)) if dump.contains("guard=stopped")),
        "{error:?}"
    );
    std::thread::sleep(Duration::from_millis(600));
    assert!(!undecorated(), "the guard stopped fixing");
    assert_eq!(failed(since), 1);
    assert!(
        dump_line(w.hwnd()).contains("guard=stopped"),
        "{}",
        as_wallpaper::dump_desktop()
    );
    assert!(as_wallpaper::state(w.hwnd()).unwrap().attached);
    as_wallpaper::set_placement(
        w.hwnd(),
        Placement::Monitor(MonitorSelector::Device("L".into())),
    )
    .unwrap();
    assert!(
        wait(2000, undecorated),
        "fixed again after set_placement: {}",
        dump_line(w.hwnd())
    );
    assert!(dump_line(w.hwnd()).contains("guard=on"));
}

struct Sink;

impl Drop for Sink {
    fn drop(&mut self) {
        as_wallpaper::init(record).expect("init");
    }
}

#[test]
fn the_sink_may_call_back_into_the_library() {
    let Some((lab, _serial)) = lab() else {
        return;
    };
    static CALLED: Mutex<Vec<as_wallpaper::Result<()>>> = Mutex::new(Vec::new());
    let w = Win::ours(lab, Rect::new(100, 100, 300, 200), 0x0022_5555);
    as_wallpaper::attach(w.hwnd(), on_monitor("L")).unwrap();
    let target = w.hwnd();
    let _restore = Sink;
    as_wallpaper::init(move |event: Event| {
        if matches!(&event, Event::Geometry { hwnd, .. } if *hwnd == target) {
            let input = InputOptions {
                mouse: true,
                keyboard: false,
            };
            let result = as_wallpaper::set_input(target, input);
            CALLED
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .push(result);
        }
        record(event);
    })
    .unwrap();
    // `Geometry` is sent from inside `set_placement`.
    as_wallpaper::set_placement(
        w.hwnd(),
        Placement::Monitor(MonitorSelector::Device("R".into())),
    )
    .unwrap();
    let called = || CALLED.lock().unwrap_or_else(|e| e.into_inner()).clone();
    assert!(wait(2000, || !called().is_empty()), "the sink ran");
    assert_eq!(called(), vec![Ok(())]);
    assert!(as_wallpaper::state(w.hwnd()).unwrap().input.mouse);
}

#[test]
fn raising_the_desk_windows_runs_once_per_desktop() {
    let Some((lab, _serial)) = lab() else {
        return;
    };
    if lab.desktop != Desktop::FakeArgb {
        return;
    }
    let w = Win::ours(lab, Rect::new(100, 100, 300, 200), 0x0066_4400);
    let base = desks_raised();
    let attached = as_wallpaper::attach(w.hwnd(), on_monitor("L")).unwrap();
    assert_eq!(attached.icons, Icons::Above);
    // Another client activates the wallpaper again and again, which lifts
    // it above the transparent desktop window each time.
    for _ in 0..3 {
        lab.root_message(w.id, "_NET_ACTIVE_WINDOW", [2, 0, 0, 0, 0]);
        std::thread::sleep(Duration::from_millis(500));
    }
    assert!(
        desks_raised() - base <= 1,
        "raised {} times for one desktop: {}",
        desks_raised() - base,
        as_wallpaper::dump_desktop()
    );
    // The activations lifted it and the chain gave up (no second raise):
    // otherwise this test proves nothing.
    assert!(
        dump_line(w.hwnd()).contains("stack_failed=true"),
        "{}",
        as_wallpaper::dump_desktop()
    );
    assert_eq!(as_wallpaper::state(w.hwnd()).unwrap().icons, Icons::Covered);
    let settled = desks_raised();
    // An unrelated window, raised again and again: nobody takes the focus
    // back from it.
    let app = Win::new(lab, Rect::new(2100, 100, 400, 300), 0x0099_9999, None);
    for _ in 0..5 {
        lab.root_message(app.id, "_NET_ACTIVE_WINDOW", [2, 0, 0, 0, 0]);
        assert!(
            wait(1000, || lab.active() == app.id),
            "the other window is active: {:#x}",
            lab.active()
        );
        std::thread::sleep(Duration::from_millis(200));
        assert_eq!(lab.active(), app.id, "the focus stays");
    }
    assert_eq!(desks_raised(), settled, "{}", as_wallpaper::dump_desktop());
    assert!(as_wallpaper::state(w.hwnd()).unwrap().attached);
}

#[test]
fn survives_an_xfdesktop_restart() {
    let Some((lab, _serial)) = lab() else {
        return;
    };
    if lab.desktop != Desktop::Xfdesktop {
        return;
    }
    let w = Win::ours(lab, Rect::new(100, 100, 300, 200), 0x0077_3377);
    as_wallpaper::attach(w.hwnd(), on_monitor("L")).unwrap();
    let since = mark();
    run("xfdesktop", &["--quit"]);
    assert!(wait(5000, || lab.desktop_owner() == 0), "xfdesktop quits");
    // In the background, as a session starts it: run.sh stops it at the end.
    let started = Command::new("sh")
        .args(["-c", "xfdesktop </dev/null >/dev/null 2>&1 &"])
        .status()
        .expect("xfdesktop starts");
    assert!(started.success());
    assert!(
        wait(10_000, || {
            let owner = lab.desktop_owner();
            owner != 0 && lab.viewable(owner)
        }),
        "xfdesktop is back"
    );
    assert!(
        wait_event(since, 5000, |e| matches!(e,
            Event::Reattached { hwnd, cause: Cause::ShellRestarted } if *hwnd == w.hwnd()))
        .is_some(),
        "{:?}",
        events_since(since)
    );
    assert!(
        wait(3000, || as_wallpaper::state(w.hwnd())
            .is_some_and(|s| s.attached && s.icons == Icons::Covered)),
        "{:?}",
        as_wallpaper::state(w.hwnd())
    );
    // Only this window counts: windows of earlier tests may report their
    // destruction late.
    assert!(
        !events_since(since).iter().any(|e| matches!(e,
            Event::Lost { hwnd, .. } | Event::Detached { hwnd } if *hwnd == w.hwnd())),
        "{:?}",
        events_since(since)
    );
    assert!(lab.viewable(w.id));
    let stacking = lab.stacking();
    let ours = stacking.iter().position(|x| *x == w.id).unwrap();
    for desk in lab.desk_windows(w.id) {
        let theirs = stacking.iter().position(|x| *x == desk).unwrap();
        assert!(ours > theirs, "above the new xfdesktop: {stacking:x?}");
    }
}

#[test]
fn show_desktop_keeps_it_mapped() {
    let Some((lab, _serial)) = lab() else {
        return;
    };
    let w = Win::ours(lab, Rect::new(100, 100, 300, 200), 0x0011_8899);
    as_wallpaper::attach(w.hwnd(), on_monitor("L")).unwrap();
    let app = Win::new(lab, Rect::new(2100, 100, 400, 300), 0x0099_9999, None);
    run("wmctrl", &["-k", "on"]);
    let hidden = wait(2000, || !lab.viewable(app.id));
    run("wmctrl", &["-k", "off"]);
    assert!(hidden, "show desktop hides an ordinary window");
    assert!(lab.viewable(w.id), "the wallpaper stays mapped");
    assert_eq!(lab.wm_state(w.id), Some(1));
    assert!(as_wallpaper::state(w.hwnd()).unwrap().attached);
}

#[test]
fn a_window_hidden_by_show_desktop_is_attached_and_shown() {
    let Some((lab, _serial)) = lab() else {
        return;
    };
    let w = Win::ours(lab, Rect::new(100, 100, 300, 200), 0x0011_9988);
    run("wmctrl", &["-k", "on"]);
    let hidden = wait(2000, || !lab.viewable(w.id));
    let attached = as_wallpaper::attach(w.hwnd(), on_monitor("L"));
    run("wmctrl", &["-k", "off"]);
    assert!(
        hidden,
        "show desktop hides the window: {}",
        lab.describe(w.id)
    );
    assert_eq!(attached.map(|a| a.rect), Ok(LEFT));
    assert!(
        wait(2000, || lab.attached_shown(w.id)),
        "attached and shown: {}",
        lab.describe(w.id)
    );
    assert!(as_wallpaper::state(w.hwnd()).unwrap().attached);
    as_wallpaper::detach(w.hwnd()).unwrap();
}

#[test]
fn pinned_is_above_and_on_every_workspace() {
    let Some((lab, _serial)) = lab() else {
        return;
    };
    let w = Win::ours(lab, Rect::new(400, 300, 300, 200), 0x00CC_8800);
    let workspace = lab.atoms_of(w.id, "_NET_WM_DESKTOP");
    assert_ne!(workspace, vec![ALL_DESKTOPS], "starts on one workspace");
    // Sticky where the window manager lists it, else the workspace
    // property (openbox).
    let sticky = lab.lists("_NET_WM_STATE_STICKY");
    as_wallpaper::set_level(w.hwnd(), Level::Pinned).unwrap();
    assert!(
        wait(2000, || lab.has_state(w.id, "_NET_WM_STATE_ABOVE")
            && if sticky {
                lab.has_state(w.id, "_NET_WM_STATE_STICKY")
            } else {
                lab.atoms_of(w.id, "_NET_WM_DESKTOP") == vec![ALL_DESKTOPS]
            }),
        "pinned: {}",
        lab.describe(w.id)
    );
    as_wallpaper::set_level(w.hwnd(), Level::Normal).unwrap();
    assert!(
        wait(2000, || !lab.has_state(w.id, "_NET_WM_STATE_ABOVE")
            && !lab.has_state(w.id, "_NET_WM_STATE_STICKY")
            && lab.atoms_of(w.id, "_NET_WM_DESKTOP") == workspace),
        "unpinned, back on {workspace:x?}: {}",
        lab.describe(w.id)
    );
}

#[test]
fn visibility_is_per_monitor() {
    let Some((lab, _serial)) = lab() else {
        return;
    };
    let w = Win::ours(lab, Rect::new(100, 100, 300, 200), 0x0044_4488);
    as_wallpaper::attach(w.hwnd(), on(Placement::Span, InputOptions::default())).unwrap();
    let entry = |name: &str| {
        as_wallpaper::visibility()
            .into_iter()
            .find(|m| m.monitor == name)
    };
    assert!(
        wait(3000, || entry("L")
            .is_some_and(|m| m.visible && m.hwnds == vec![w.hwnd()])
            && entry("R").is_some_and(|m| m.visible)),
        "{:?}",
        as_wallpaper::visibility()
    );

    let app = Win::new(lab, Rect::new(2100, 100, 600, 400), 0x0099_9999, None);
    let id = format!("{:#x}", app.id);
    let since = mark();
    run(
        "wmctrl",
        &["-i", "-r", &id, "-b", "add,maximized_vert,maximized_horz"],
    );
    assert!(
        wait(3000, || entry("R").is_some_and(
            |m| !m.visible && m.reasons.contains(Reasons::COVERED)
        ) && entry("L").is_some_and(|m| m.visible)),
        "maximised on R: {:?} at {:?}",
        as_wallpaper::visibility(),
        lab.rect(app.id)
    );
    assert!(wait_event(since, 2000, |e| matches!(e,
        Event::Visibility(m) if m.monitor == "R" && !m.visible))
    .is_some());

    run(
        "wmctrl",
        &[
            "-i",
            "-r",
            &id,
            "-b",
            "remove,maximized_vert,maximized_horz",
        ],
    );
    run("wmctrl", &["-i", "-r", &id, "-b", "add,fullscreen"]);
    assert!(
        wait(3000, || entry("R")
            .is_some_and(|m| m.reasons.contains(Reasons::FULLSCREEN))
            && entry("L").is_some_and(|m| m.visible)),
        "fullscreen on R: {:?} at {:?}",
        as_wallpaper::visibility(),
        lab.rect(app.id)
    );
    drop(app);
    assert!(
        wait(3000, || entry("R").is_some_and(|m| m.visible)),
        "{:?}",
        as_wallpaper::visibility()
    );
}

#[test]
fn mirrors_input_under_a_transparent_desktop() {
    let Some((lab, _serial)) = lab() else {
        return;
    };
    if lab.desktop != Desktop::FakeArgb {
        return;
    }
    let w = Win::ours(lab, Rect::new(100, 100, 300, 200), 0x0088_4422);
    let input = InputOptions {
        mouse: true,
        keyboard: true,
    };
    let attached = as_wallpaper::attach(
        w.hwnd(),
        on(
            Placement::Monitor(MonitorSelector::Device("L".into())),
            input,
        ),
    )
    .unwrap();
    assert_eq!(attached.icons, Icons::Above);
    assert!(!lab.has_state(w.id, "_NET_WM_STATE_BELOW"));
    let stacking = lab.stacking();
    let ours = stacking.iter().position(|x| *x == w.id).unwrap();
    for desk in lab.desk_windows(w.id) {
        let theirs = stacking.iter().position(|x| *x == desk).unwrap();
        assert!(
            ours < theirs,
            "below the transparent desktop: {stacking:x?}"
        );
    }
    let shape = lab
        .conn
        .shape_get_rectangles(w.id, shape::SK::INPUT)
        .unwrap()
        .reply()
        .unwrap();
    assert!(shape.rectangles.is_empty(), "an empty input shape");

    let since = mark();
    lab.move_pointer(500, 400);
    lab.move_pointer(520, 410);
    assert!(
        wait_event(since, 2000, |e| matches!(e,
            Event::Input { hwnd, event: InputEvent::MouseMove { x: 520, y: 410, .. } }
                if *hwnd == w.hwnd()))
        .is_some(),
        "{:?}",
        events_since(since)
    );

    let since = mark();
    lab.click(1);
    let down = wait_event(since, 2000, |e| {
        matches!(
            e,
            Event::Input {
                event: InputEvent::MouseDown { .. },
                ..
            }
        )
    });
    assert!(
        matches!(down, Some(Event::Input { hwnd, event: InputEvent::MouseDown {
            x: 520, y: 410, button: MouseButton::Left, click_count: 1, .. } }) if hwnd == w.hwnd()),
        "{:?}",
        events_since(since)
    );
    assert!(wait_event(since, 2000, |e| matches!(
        e,
        Event::Input {
            event: InputEvent::MouseUp {
                button: MouseButton::Left,
                ..
            },
            ..
        }
    ))
    .is_some());

    let since = mark();
    let a = lab.keycode(0x61);
    lab.fake_input(2, a, 0, 0);
    lab.fake_input(3, a, 0, 0);
    let key = wait_event(since, 2000, |e| {
        matches!(
            e,
            Event::Input {
                event: InputEvent::Key { down: true, .. },
                ..
            }
        )
    });
    assert!(
        matches!(&key, Some(Event::Input { hwnd, event: InputEvent::Key {
            vk: 0x41, scan: 0x1E, text: Some(text), .. } }) if *hwnd == w.hwnd() && text == "a"),
        "{:?}",
        events_since(since)
    );

    let since = mark();
    lab.fake_input(4, 4, 0, 0);
    lab.fake_input(5, 4, 0, 0);
    assert!(
        wait_event(since, 2000, |e| matches!(
            e,
            Event::Input {
                event: InputEvent::Wheel { delta_y: 120, .. },
                ..
            }
        ))
        .is_some(),
        "{:?}",
        events_since(since)
    );
}

#[test]
fn native_input_with_the_mouse_off_ignores_the_pointer() {
    let Some((lab, _serial)) = lab() else {
        return;
    };
    if lab.desktop == Desktop::FakeArgb {
        return;
    }
    let w = Win::ours(lab, Rect::new(100, 100, 300, 200), 0x0011_1188);
    let mouse = InputOptions {
        mouse: true,
        keyboard: false,
    };
    as_wallpaper::attach(
        w.hwnd(),
        on(
            Placement::Monitor(MonitorSelector::Device("L".into())),
            mouse,
        ),
    )
    .unwrap();
    let shape = |lab: &Lab| {
        lab.conn
            .shape_get_rectangles(w.id, shape::SK::INPUT)
            .unwrap()
            .reply()
            .unwrap()
            .rectangles
            .len()
    };
    assert!(
        shape(lab) > 0,
        "the window takes the pointer with the mouse on"
    );
    let since = mark();
    as_wallpaper::set_input(
        w.hwnd(),
        InputOptions {
            mouse: false,
            keyboard: false,
        },
    )
    .unwrap();
    assert_eq!(shape(lab), 0, "an empty input shape");
    lab.move_pointer(700, 500);
    lab.click(1);
    std::thread::sleep(Duration::from_millis(300));
    assert!(
        !events_since(since)
            .iter()
            .any(|e| matches!(e, Event::Input { .. })),
        "no mirrored input on the native path"
    );
}

#[test]
fn xfconf_icons_toggle_reads_back() {
    let Some((lab, _serial)) = lab() else {
        return;
    };
    if lab.desktop != Desktop::Xfdesktop {
        assert!(matches!(
            as_wallpaper::desktop_icons_visible(),
            Err(Error::Unsupported(_))
        ));
        return;
    }
    let style = || {
        run(
            "xfconf-query",
            &["-c", "xfdesktop", "-p", "/desktop-icons/style"],
        )
    };
    assert_eq!(as_wallpaper::desktop_icons_visible(), Ok(true));
    as_wallpaper::set_desktop_icons_visible(false).unwrap();
    assert!(wait(5000, || style() == "0"), "style {:?}", style());
    assert_eq!(as_wallpaper::desktop_icons_visible(), Ok(false));
    as_wallpaper::set_desktop_icons_visible(true).unwrap();
    assert!(wait(5000, || style() == "2"), "style {:?}", style());
    assert_eq!(as_wallpaper::desktop_icons_visible(), Ok(true));
}

#[test]
fn destroying_an_attached_window_sends_detached() {
    let Some((lab, _serial)) = lab() else {
        return;
    };
    let w = Win::ours(lab, Rect::new(100, 100, 300, 200), 0x0066_0066);
    let hwnd = w.hwnd();
    as_wallpaper::attach(hwnd, on_monitor("L")).unwrap();
    let since = mark();
    drop(w);
    assert!(
        wait_event(since, 2000, |e| *e == Event::Detached { hwnd }).is_some(),
        "{:?}",
        events_since(since)
    );
    assert_eq!(as_wallpaper::state(hwnd), None);
    assert!(!events_since(since)
        .iter()
        .any(|e| matches!(e, Event::Lost { .. })));
}

fn attach_failures(since: usize, hwnd: isize) -> usize {
    events_since(since)
        .iter()
        .filter(|e| matches!(e, Event::AttachFailed { hwnd: h, .. } if *h == hwnd))
        .count()
}

#[test]
fn a_repair_finishes_while_the_host_calls_set_input_every_2_ms() {
    let Some((lab, _serial)) = lab() else {
        return;
    };
    let w = Win::ours(lab, Rect::new(100, 100, 300, 200), 0x0035_5A3A);
    let hwnd = w.hwnd();
    as_wallpaper::attach(hwnd, on_monitor("L")).unwrap();
    assert!(
        wait(2000, || lab.attached_shown(w.id)),
        "{}",
        lab.describe(w.id)
    );
    let stop = AtomicBool::new(false);
    let mut withdrawn = false;
    std::thread::scope(|s| {
        // The host changes the input options again and again: each call
        // holds the attach lock briefly, or waits for the repair to end.
        s.spawn(|| {
            while !stop.load(Ordering::Relaxed) {
                let _ = as_wallpaper::set_input(hwnd, InputOptions::default());
                std::thread::sleep(Duration::from_millis(2));
            }
        });
        std::thread::sleep(Duration::from_millis(100));
        lab.make_normal(w.id);
        let end = Instant::now() + Duration::from_millis(1500);
        while Instant::now() < end {
            withdrawn |= !lab.viewable(w.id);
            std::thread::sleep(Duration::from_millis(2));
        }
        stop.store(true, Ordering::Relaxed);
    });
    // The repair ran (it withdraws the window), or this proves nothing.
    assert!(withdrawn, "the guard repaired the window the clean way");
    assert!(
        wait(3000, || lab.attached_shown(w.id)),
        "mapped and attached again: {} / {}",
        lab.describe(w.id),
        dump_line(hwnd)
    );
    assert!(as_wallpaper::state(hwnd).unwrap().attached);
    as_wallpaper::detach(hwnd).unwrap();
    assert!(
        wait(2000, || lab.shown_as_normal(w.id)),
        "shown as a normal window after detach: {}",
        lab.describe(w.id)
    );
}

#[test]
fn a_repair_finishes_when_one_host_call_lands_in_it() {
    let Some((lab, _serial)) = lab() else {
        return;
    };
    let w = Win::ours(lab, Rect::new(100, 100, 300, 200), 0x003A_355A);
    let hwnd = w.hwnd();
    as_wallpaper::attach(hwnd, on_monitor("L")).unwrap();
    assert!(
        wait(2000, || lab.attached_shown(w.id)),
        "{}",
        lab.describe(w.id)
    );
    for round in 0..20u64 {
        // 16 to 46 ms: while the repair withdraws and maps the window.
        let delay = 16 + (round * 7) % 31;
        lab.make_normal(w.id);
        std::thread::sleep(Duration::from_millis(delay));
        as_wallpaper::set_input(hwnd, InputOptions::default()).unwrap();
        assert!(
            wait(3000, || lab.attached_shown(w.id)),
            "round {round}, set_input after {delay} ms: {} / {}",
            lab.describe(w.id),
            dump_line(hwnd)
        );
        // Stay within the guard's fix budget (10 per 2 s).
        std::thread::sleep(Duration::from_millis(250));
    }
    as_wallpaper::detach(hwnd).unwrap();
    assert!(
        wait(2000, || lab.shown_as_normal(w.id)),
        "shown as a normal window after detach: {}",
        lab.describe(w.id)
    );
}

#[test]
fn detach_during_a_repair_leaves_the_window_shown() {
    let Some((lab, _serial)) = lab() else {
        return;
    };
    let w = Win::ours(lab, Rect::new(100, 100, 300, 200), 0x005A_3A35);
    let hwnd = w.hwnd();
    for round in 0..12u64 {
        as_wallpaper::attach(hwnd, on_monitor("L")).unwrap();
        assert!(
            wait(2000, || lab.attached_shown(w.id)),
            "round {round}: {}",
            lab.describe(w.id)
        );
        let delay = round * 4;
        lab.make_normal(w.id);
        std::thread::sleep(Duration::from_millis(delay));
        let since = mark();
        as_wallpaper::detach(hwnd).unwrap();
        assert!(
            wait(2000, || lab.shown_as_normal(w.id)),
            "round {round}, detach after {delay} ms: {}",
            lab.describe(w.id)
        );
        std::thread::sleep(Duration::from_millis(150));
        assert!(
            lab.shown_as_normal(w.id),
            "round {round}, detach after {delay} ms, later: {}",
            lab.describe(w.id)
        );
        let detached = events_since(since)
            .iter()
            .filter(|e| **e == Event::Detached { hwnd })
            .count();
        assert_eq!(detached, 1, "round {round}: {:?}", events_since(since));
    }
}

#[test]
fn the_guard_never_goes_quiet_against_a_client_that_undoes_each_fix_once() {
    let Some((lab, _serial)) = lab() else {
        return;
    };
    let w = Win::ours(lab, Rect::new(100, 100, 300, 200), 0x0035_3A5A);
    let hwnd = w.hwnd();
    as_wallpaper::attach(hwnd, on_monitor("L")).unwrap();
    std::thread::sleep(Duration::from_millis(300));
    let motif = lab.atom("_MOTIF_WM_HINTS");
    // A reactive opponent on its own connection, like a window manager: it
    // puts the decorations back once each time it sees the guard fix them.
    let opponent = connect();
    opponent
        .change_window_attributes(
            w.id,
            &ChangeWindowAttributesAux::new().event_mask(EventMask::PROPERTY_CHANGE),
        )
        .unwrap();
    let decorate = || {
        opponent
            .change_property32(PropMode::REPLACE, w.id, motif, motif, &[2, 0, 1, 0, 0])
            .unwrap();
        opponent.flush().unwrap();
    };
    let since = mark();
    decorate();
    let end = Instant::now() + Duration::from_secs(10);
    while Instant::now() < end && attach_failures(since, hwnd) == 0 {
        match opponent.poll_for_event().unwrap() {
            Some(XEvent::PropertyNotify(e)) if e.window == w.id && e.atom == motif => {
                if lab.undecorated(w.id) {
                    decorate();
                }
            }
            Some(_) => {}
            None => std::thread::sleep(Duration::from_millis(2)),
        }
    }
    drop(opponent);
    // Either the guard won and the fix stays, or it stopped and said so
    // exactly once; never quiet with the window left wrong.
    std::thread::sleep(Duration::from_millis(600));
    match attach_failures(since, hwnd) {
        0 => assert!(
            lab.undecorated(w.id),
            "neither fixed nor reported: {}",
            dump_line(hwnd)
        ),
        1 => {
            eprintln!("the guard stopped and reported it once");
            let line = dump_line(hwnd);
            assert!(line.contains("guard=stopped"), "{line}");
            let dump = events_since(since).into_iter().find_map(|e| match e {
                Event::AttachFailed { dump, .. } => Some(dump),
                _ => None,
            });
            assert!(dump.is_some_and(|d| d.contains("guard=stopped")));
        }
        n => panic!("{n} AttachFailed events: {:?}", events_since(since)),
    }
    assert!(as_wallpaper::state(hwnd).unwrap().attached);
}

/// The host hides the window the ICCCM way (unmap plus the synthetic
/// `UnmapNotify`), as a toolkit's hide does, and waits until the server has
/// handled it: requests on two connections are otherwise handled in no set
/// order, and the library could still see the window mapped. The window manager
/// handles the unmap after that, on its own time.
fn host_hide(lab: &Lab, w: Window) {
    host_hide_flushed(lab, w);
    lab.conn.get_input_focus().unwrap().reply().unwrap();
}

/// The host hides the window as [`host_hide`] does, without the round trip:
/// sent and flushed only, as a toolkit flushes its connection before the host
/// calls the library.
fn host_hide_flushed(lab: &Lab, w: Window) {
    lab.conn.unmap_window(w).unwrap();
    let event = UnmapNotifyEvent {
        response_type: UNMAP_NOTIFY_EVENT,
        sequence: 0,
        event: lab.root,
        window: w,
        from_configure: false,
    };
    lab.conn
        .send_event(
            false,
            lab.root,
            EventMask::SUBSTRUCTURE_REDIRECT | EventMask::SUBSTRUCTURE_NOTIFY,
            event,
        )
        .unwrap();
    lab.flush();
}

fn window_events(since: usize) -> Vec<Event> {
    events_since(since)
        .into_iter()
        .filter(|e| !matches!(e, Event::Input { .. } | Event::Visibility(_)))
        .collect()
}

fn with_set_input_loop<R>(hwnd: isize, pause: Option<Duration>, body: impl FnOnce() -> R) -> R {
    let stop = AtomicBool::new(false);
    std::thread::scope(|s| {
        s.spawn(|| {
            while !stop.load(Ordering::Relaxed) {
                let _ = as_wallpaper::set_input(hwnd, InputOptions::default());
                if let Some(pause) = pause {
                    std::thread::sleep(pause);
                }
            }
        });
        let result = body();
        stop.store(true, Ordering::Relaxed);
        result
    })
}

#[test]
fn hide_then_detach_keeps_the_window_hidden() {
    let Some((lab, _serial)) = lab() else {
        return;
    };
    // Another window whose title changes keep the window manager busy, so
    // it handles the host's unmap only after `detach` has looked.
    let busy = Win::new(lab, Rect::new(700, 100, 100, 100), 0x0099_9999, None);
    for round in 0..8 {
        let w = Win::ours(lab, Rect::new(100, 100, 300, 200), 0x0011_2233);
        let hwnd = w.hwnd();
        as_wallpaper::attach(hwnd, on_monitor("L")).unwrap();
        assert!(
            wait(2000, || lab.attached_shown(w.id)),
            "round {round}: {}",
            lab.describe(w.id)
        );
        std::thread::sleep(Duration::from_millis(100));
        let before = dump_line(hwnd);
        for title in 0..300u32 {
            lab.conn
                .change_property8(
                    PropMode::REPLACE,
                    busy.id,
                    AtomEnum::WM_NAME,
                    AtomEnum::STRING,
                    format!("busy {title}").as_bytes(),
                )
                .unwrap();
        }
        // Detach at once: `WM_STATE` still reads normal until the window
        // manager handles the unmap, which is not a shown window.
        host_hide(lab, w.id);
        as_wallpaper::detach(hwnd).unwrap();
        std::thread::sleep(Duration::from_millis(400));
        assert!(
            !lab.viewable(w.id),
            "round {round}: a window the host hid is shown again by detach: {} (before: {before})",
            lab.describe(w.id)
        );
        assert_eq!(as_wallpaper::state(hwnd), None);
    }
}

#[test]
fn hide_then_detach_while_the_desktop_is_shown_keeps_the_window_hidden() {
    let Some((lab, _serial)) = lab() else {
        return;
    };
    let busy = Win::new(lab, Rect::new(700, 100, 100, 100), 0x0099_9999, None);
    let mut shown = Vec::new();
    for round in 0..8 {
        let w = Win::ours(lab, Rect::new(100, 100, 300, 200), 0x0011_2266);
        let hwnd = w.hwnd();
        as_wallpaper::attach(hwnd, on_monitor("L")).unwrap();
        assert!(
            wait(2000, || lab.attached_shown(w.id)),
            "round {round}: {}",
            lab.describe(w.id)
        );
        run("wmctrl", &["-k", "on"]);
        std::thread::sleep(Duration::from_millis(100));
        keep_busy(lab, &busy);
        host_hide(lab, w.id);
        as_wallpaper::detach(hwnd).unwrap();
        std::thread::sleep(Duration::from_millis(400));
        let visible = lab.viewable(w.id);
        run("wmctrl", &["-k", "off"]);
        std::thread::sleep(Duration::from_millis(200));
        if visible || lab.viewable(w.id) {
            shown.push(format!("round {round}: {}", lab.describe(w.id)));
        }
        assert_eq!(as_wallpaper::state(hwnd), None);
    }
    assert!(
        shown.is_empty(),
        "detach showed {} of 8 windows the host hid while the desktop was shown:\n{}",
        shown.len(),
        shown.join("\n")
    );
}

/// The host hides its attached window and detaches it at once, as a toolkit
/// that flushes its own connection and calls `detach` right after: no round
/// trip, so the X server may handle the hide after `detach`'s first reads
/// on the library's connection (it orders two connections' requests as it
/// likes), and the window manager handles it while `detach` runs. The
/// crate promises this only in practice (a host that needs certainty syncs
/// first, as [`host_hide`] does), so one round in 40 may lose the race;
/// two or more mean `detach` no longer makes its round trip first.
#[test]
fn a_window_hidden_right_before_detach_stays_hidden() {
    let Some((lab, _serial)) = lab() else {
        return;
    };
    let mut shown = Vec::new();
    for round in 0..40 {
        let w = Win::ours(lab, Rect::new(100, 100, 300, 200), 0x0011_2244);
        let hwnd = w.hwnd();
        as_wallpaper::attach(hwnd, on_monitor("L")).unwrap();
        assert!(
            wait(2000, || lab.attached_shown(w.id)),
            "round {round}: {}",
            lab.describe(w.id)
        );
        std::thread::sleep(Duration::from_millis(100));
        host_hide_flushed(lab, w.id);
        let started = Instant::now();
        as_wallpaper::detach(hwnd).unwrap();
        let took = started.elapsed();
        // A window `detach` shows again is mapped before it returns; the
        // window manager may still be framing it.
        std::thread::sleep(Duration::from_millis(150));
        if lab.viewable(w.id) {
            shown.push(format!(
                "round {round}: detach took {took:?}: {}",
                lab.describe(w.id)
            ));
        }
        assert_eq!(as_wallpaper::state(hwnd), None);
    }
    assert!(
        shown.len() <= 1,
        "detach showed {} of 40 windows the host hid right before:\n{}",
        shown.len(),
        shown.join("\n")
    );
}

/// The host shows its hidden attached window and detaches it at once, as a
/// toolkit that flushes its own connection and calls `detach` right after: the
/// window manager maps the window on its own time, which may fall inside
/// `detach`. The window ends shown as the normal window it was, at its rect
/// from before the attach. Enough rounds run to catch a race lost one time in
/// 30.
#[test]
fn a_window_shown_right_before_detach_stays_shown() {
    let Some((lab, _serial)) = lab() else {
        return;
    };
    let w = Win::ours(lab, Rect::new(100, 100, 300, 200), 0x0017_2233);
    let hwnd = w.hwnd();
    let before = lab.rect(w.id).unwrap();
    let mut wrong = Vec::new();
    for round in 0..100 {
        as_wallpaper::attach(hwnd, on_monitor("L")).unwrap();
        assert!(
            wait(2000, || lab.attached_shown(w.id)),
            "round {round}: {}",
            lab.describe(w.id)
        );
        host_hide(lab, w.id);
        // Withdrawn: xfwm4 writes `WM_STATE` withdrawn, openbox deletes it.
        assert!(
            wait(2000, || lab.wm_state(w.id).is_none_or(|s| s == 0)),
            "round {round}: hidden: {}",
            lab.describe(w.id)
        );
        // The guard writes back what the window manager dropped at the
        // withdraw (20 ms after it sees it).
        std::thread::sleep(Duration::from_millis(60));
        lab.conn.map_window(w.id).unwrap();
        lab.flush();
        let started = Instant::now();
        as_wallpaper::detach(hwnd).unwrap();
        let took = started.elapsed();
        if !wait(1500, || {
            lab.shown_as_normal(w.id) && lab.rect(w.id) == Some(before)
        }) {
            wrong.push(format!(
                "round {round}: detach took {took:?}: {}",
                lab.describe(w.id)
            ));
            lab.conn.map_window(w.id).unwrap();
            lab.flush();
            assert!(wait(2000, || lab.viewable(w.id)), "round {round}");
            std::thread::sleep(Duration::from_millis(100));
        }
        assert_eq!(as_wallpaper::state(hwnd), None);
    }
    assert!(
        wrong.is_empty(),
        "{} of 100 windows the host showed right before detach did not end shown as \
         normal windows at {before:?}:\n{}",
        wrong.len(),
        wrong.join("\n")
    );
}

/// Keeps the window manager busy for a while: it handles another window's
/// title changes before what comes after them.
fn keep_busy(lab: &Lab, busy: &Win) {
    for title in 0..300u32 {
        lab.conn
            .change_property8(
                PropMode::REPLACE,
                busy.id,
                AtomEnum::WM_NAME,
                AtomEnum::STRING,
                format!("busy {title}").as_bytes(),
            )
            .unwrap();
    }
}

/// The host hides its normal window and attaches it at once while the window
/// manager is busy: `attach` reads the window unmapped, with `WM_STATE` still
/// normal and on the shown workspace, which is a window being hidden, not one
/// the window manager parked on a hidden workspace. It stays hidden, attached,
/// until the host shows it.
#[test]
fn a_window_hidden_right_before_attach_with_a_busy_window_manager_stays_hidden() {
    let Some((lab, _serial)) = lab() else {
        return;
    };
    let busy = Win::new(lab, Rect::new(700, 100, 100, 100), 0x0099_9999, None);
    for round in 0..10 {
        let w = Win::ours(lab, Rect::new(100, 100, 300, 200), 0x0044_1122);
        let hwnd = w.hwnd();
        std::thread::sleep(Duration::from_millis(100));
        keep_busy(lab, &busy);
        host_hide(lab, w.id);
        as_wallpaper::attach(hwnd, on_monitor("L")).unwrap();
        std::thread::sleep(Duration::from_millis(400));
        assert!(
            !lab.viewable(w.id),
            "round {round}: a window the host hid is shown by attach: {}",
            lab.describe(w.id)
        );
        assert!(as_wallpaper::state(hwnd).is_some_and(|s| s.attached));
        lab.conn.map_window(w.id).unwrap();
        lab.flush();
        assert!(
            wait(3000, || lab.attached_shown(w.id)),
            "round {round}: the host shows it attached: {}",
            lab.describe(w.id)
        );
        as_wallpaper::detach(hwnd).unwrap();
    }
}

/// The host shows its withdrawn window and attaches it at once: openbox has
/// reparented the window into its frame and not written `WM_STATE` yet (it
/// does when it shows the window), which is a client being managed, not a
/// child window. The attach succeeds and the window ends shown, attached.
#[test]
fn attach_right_after_a_show_takes_the_window_being_framed() {
    let Some((lab, _serial)) = lab() else {
        return;
    };
    for round in 0..10 {
        let w = Win::ours(lab, Rect::new(100, 100, 300, 200), 0x0044_1144);
        let hwnd = w.hwnd();
        host_hide(lab, w.id);
        assert!(
            wait(2000, || lab.wm_state(w.id).is_none_or(|s| s == 0)),
            "round {round}: hidden: {}",
            lab.describe(w.id)
        );
        std::thread::sleep(Duration::from_millis(50));
        lab.conn.map_window(w.id).unwrap();
        lab.flush();
        assert_eq!(
            as_wallpaper::attach(hwnd, on_monitor("L")).map(|a| a.rect),
            Ok(LEFT),
            "round {round}: {}",
            lab.describe(w.id)
        );
        assert!(
            wait(2000, || lab.attached_shown(w.id)),
            "round {round}: shown attached: {}",
            lab.describe(w.id)
        );
        as_wallpaper::detach(hwnd).unwrap();
    }
}

/// The host shows its hidden attached window and detaches it at once while the
/// window manager is busy: the server has handled the show, but the window
/// manager has not acted on it when `detach` reads the window withdrawn and
/// restores it, so it maps the window after `detach` returned, at the attached
/// size (xfwm4 maximises it). The library thread settles that map: the window
/// ends shown as the normal window it was, at its rect from before the attach,
/// and the library thread lets the window go.
#[test]
fn a_window_shown_right_before_detach_with_a_busy_window_manager_ends_as_it_was() {
    let Some((lab, _serial)) = lab() else {
        return;
    };
    let busy = Win::new(lab, Rect::new(700, 100, 100, 100), 0x0099_9999, None);
    for round in 0..10 {
        let w = Win::ours(lab, Rect::new(100, 100, 300, 200), 0x0044_1133);
        let hwnd = w.hwnd();
        let before = lab.rect(w.id).unwrap();
        as_wallpaper::attach(hwnd, on_monitor("L")).unwrap();
        assert!(
            wait(2000, || lab.attached_shown(w.id)),
            "round {round}: {}",
            lab.describe(w.id)
        );
        std::thread::sleep(Duration::from_millis(100));
        host_hide(lab, w.id);
        assert!(
            wait(2000, || lab.wm_state(w.id).is_none_or(|s| s == 0)),
            "round {round}: hidden: {}",
            lab.describe(w.id)
        );
        std::thread::sleep(Duration::from_millis(80));
        keep_busy(lab, &busy);
        lab.conn.map_window(w.id).unwrap();
        lab.conn.get_input_focus().unwrap().reply().unwrap();
        let started = Instant::now();
        as_wallpaper::detach(hwnd).unwrap();
        let took = started.elapsed();
        let normal =
            || lab.shown_as_normal(w.id) && !maximised(lab, w.id) && lab.rect(w.id) == Some(before);
        assert!(
            wait(2000, normal),
            "round {round}: detach took {took:?}: shown as a normal window at {before:?}: {}",
            lab.describe(w.id)
        );
        std::thread::sleep(Duration::from_millis(300));
        assert!(normal(), "round {round}: later: {}", lab.describe(w.id));
        assert!(
            wait(2000, || settling_records() == 0),
            "round {round}: the owner lets the window go"
        );
        assert_eq!(as_wallpaper::state(hwnd), None);
    }
}

/// The host's toolkit hides the window from another thread while `detach`
/// runs. A hide the X server handles before `detach` unmaps the window
/// sticks: the window's first `UnmapNotify` then comes from the host's own
/// request (it carries that request's sequence number on the host's
/// connection; one the library's unmap made carries an earlier one). A
/// hide handled after the library's unmap is the documented limit: the
/// map undoes it.
#[test]
fn a_hide_handled_before_detach_unmaps_the_window_sticks() {
    let Some((lab, _serial)) = lab() else {
        return;
    };
    let hider = connect();
    let w = Win::ours(lab, Rect::new(100, 100, 300, 200), 0x0018_2233);
    let hwnd = w.hwnd();
    hider
        .change_window_attributes(
            w.id,
            &ChangeWindowAttributesAux::new().event_mask(EventMask::STRUCTURE_NOTIFY),
        )
        .unwrap();
    hider.get_input_focus().unwrap().reply().unwrap();
    let mut undone = Vec::new();
    let mut first = Vec::new();
    // The host's hide lands before, inside and after `detach`'s first
    // requests, wherever those fall on this machine.
    let delays: Vec<u64> = (0..=30).map(|i| i * 20).collect();
    for delay_us in &delays {
        let delay_us = *delay_us;
        if !lab.viewable(w.id) {
            lab.conn.map_window(w.id).unwrap();
            lab.flush();
        }
        assert!(
            wait(2000, || lab.shown_as_normal(w.id)),
            "{delay_us} us: shown for the round: {}",
            lab.describe(w.id)
        );
        as_wallpaper::attach(hwnd, on_monitor("L")).unwrap();
        assert!(
            wait(2000, || lab.attached_shown(w.id)),
            "{delay_us} us: {}",
            lab.describe(w.id)
        );
        std::thread::sleep(Duration::from_millis(100));
        hider.get_input_focus().unwrap().reply().unwrap();
        while hider.poll_for_event().unwrap().is_some() {}
        let unmap = std::thread::scope(|s| {
            let hide = s.spawn(|| {
                std::thread::sleep(Duration::from_micros(delay_us));
                let unmap = hider.unmap_window(w.id).unwrap().sequence_number();
                let event = UnmapNotifyEvent {
                    response_type: UNMAP_NOTIFY_EVENT,
                    sequence: 0,
                    event: lab.root,
                    window: w.id,
                    from_configure: false,
                };
                hider
                    .send_event(
                        false,
                        lab.root,
                        EventMask::SUBSTRUCTURE_REDIRECT | EventMask::SUBSTRUCTURE_NOTIFY,
                        event,
                    )
                    .unwrap();
                hider.flush().unwrap();
                unmap
            });
            as_wallpaper::detach(hwnd).unwrap();
            hide.join().unwrap()
        });
        std::thread::sleep(Duration::from_millis(200));
        hider.get_input_focus().unwrap().reply().unwrap();
        let mut first_unmap = None;
        while let Some(event) = hider.poll_for_event().unwrap() {
            if let XEvent::UnmapNotify(e) = event {
                if e.event == w.id && e.window == w.id && e.response_type & 0x80 == 0 {
                    first_unmap.get_or_insert(e.sequence);
                }
            }
        }
        if first_unmap == Some(unmap as u16) {
            first.push(delay_us);
            if lab.viewable(w.id) {
                undone.push(format!("{delay_us} us: {}", lab.describe(w.id)));
            }
        }
    }
    eprintln!(
        "the host's unmap came first in {} of {} rounds, at {first:?} us",
        first.len(),
        delays.len()
    );
    assert!(
        undone.is_empty(),
        "detach showed {} windows the host hid before its unmap:\n{}",
        undone.len(),
        undone.join("\n")
    );
}

#[test]
fn a_hide_after_the_repair_map_lands_sticks() {
    let Some((lab, _serial)) = lab() else {
        return;
    };
    for round in 0..6 {
        let w = Win::ours(lab, Rect::new(100, 100, 300, 200), 0x0022_3344);
        let hwnd = w.hwnd();
        as_wallpaper::attach(hwnd, on_monitor("L")).unwrap();
        assert!(
            wait(2000, || lab.attached_shown(w.id)),
            "round {round}: {}",
            lab.describe(w.id)
        );
        std::thread::sleep(Duration::from_millis(150));
        // Host calls hold the lock often, so the repair waits its turn
        // behind them.
        let hid = with_set_input_loop(hwnd, Some(Duration::from_millis(1)), || {
            lab.make_normal(w.id);
            // The repair withdraws the window, then maps it: hide it the
            // moment the map lands.
            let hid =
                wait_fast(1500, || !lab.viewable(w.id)) && wait_fast(2000, || lab.viewable(w.id));
            if hid {
                host_hide(lab, w.id);
            }
            std::thread::sleep(Duration::from_millis(30));
            hid
        });
        assert!(hid, "round {round}: the repair ran: {}", dump_line(hwnd));
        // Work of the library thread that meets the window: the guard and the
        // stacking check after the map, then a client list change.
        assert!(
            !wait(800, || lab.viewable(w.id)),
            "round {round}: shown again after the host hid it: {} / {}",
            lab.describe(w.id),
            dump_line(hwnd)
        );
        let other = Win::new(lab, Rect::new(700, 100, 100, 100), 0x0099_9999, None);
        let shown = wait(800, || lab.viewable(w.id));
        drop(other);
        assert!(
            !shown,
            "round {round}: shown again after a client list change: {} / {}",
            lab.describe(w.id),
            dump_line(hwnd)
        );
        assert!(as_wallpaper::state(hwnd).unwrap().attached);
        as_wallpaper::detach(hwnd).unwrap();
        assert!(
            !lab.viewable(w.id),
            "round {round}: detach keeps it hidden: {}",
            lab.describe(w.id)
        );
    }
}

#[test]
fn a_window_destroyed_during_a_repair_is_detached_at_once() {
    let Some((lab, _serial)) = lab() else {
        return;
    };
    for round in 0..10u64 {
        let w = Win::ours(lab, Rect::new(100, 100, 300, 200), 0x0033_4455);
        let hwnd = w.hwnd();
        as_wallpaper::attach(hwnd, on_monitor("L")).unwrap();
        assert!(wait(2000, || lab.attached_shown(w.id)), "round {round}");
        std::thread::sleep(Duration::from_millis(100));
        let since = mark();
        lab.make_normal(w.id);
        std::thread::sleep(Duration::from_millis(round * 5));
        let destroyed = Instant::now();
        drop(w);
        assert!(
            wait_fast(2000, || events_since(since)
                .contains(&Event::Detached { hwnd })),
            "round {round}: {:?}",
            window_events(since)
        );
        let latency = destroyed.elapsed();
        assert!(
            latency < Duration::from_millis(600),
            "round {round}: Detached {latency:?} after the destruction"
        );
        std::thread::sleep(Duration::from_millis(150));
        let detached = events_since(since)
            .iter()
            .filter(|e| **e == Event::Detached { hwnd })
            .count();
        assert_eq!(detached, 1, "round {round}: {:?}", window_events(since));
        assert_eq!(as_wallpaper::state(hwnd), None);
    }
    // The library thread still works.
    let w = Win::ours(lab, Rect::new(100, 100, 300, 200), 0x0033_4466);
    as_wallpaper::attach(w.hwnd(), on_monitor("L")).unwrap();
    assert!(wait(2000, || lab.attached_shown(w.id)));
    as_wallpaper::detach(w.hwnd()).unwrap();
}

#[test]
fn detach_and_attach_again_during_a_repair() {
    let Some((lab, _serial)) = lab() else {
        return;
    };
    let w = Win::ours(lab, Rect::new(100, 100, 300, 200), 0x0044_5566);
    let hwnd = w.hwnd();
    for round in 0..10u64 {
        as_wallpaper::attach(hwnd, on_monitor("L")).unwrap();
        assert!(
            wait(2000, || lab.attached_shown(w.id)),
            "round {round}: {}",
            lab.describe(w.id)
        );
        std::thread::sleep(Duration::from_millis(100));
        lab.make_normal(w.id);
        std::thread::sleep(Duration::from_millis(round * 4));
        let since = mark();
        as_wallpaper::detach(hwnd).unwrap();
        as_wallpaper::attach(hwnd, on_monitor("R")).unwrap();
        assert!(
            wait(3000, || lab.attached_shown(w.id)),
            "round {round}: {} / {}",
            lab.describe(w.id),
            dump_line(hwnd)
        );
        std::thread::sleep(Duration::from_millis(300));
        assert!(
            lab.attached_shown(w.id) && lab.rect(w.id) == Some(RIGHT),
            "round {round}, later: {} / {}",
            lab.describe(w.id),
            dump_line(hwnd)
        );
        let events = window_events(since);
        assert_eq!(
            events
                .iter()
                .filter(|e| matches!(e, Event::Detached { .. }))
                .count(),
            1,
            "round {round}: {events:?}"
        );
        assert!(
            !events
                .iter()
                .any(|e| matches!(e, Event::AttachFailed { .. })),
            "round {round}: {events:?}"
        );
        as_wallpaper::detach(hwnd).unwrap();
        assert!(
            wait(2000, || lab.shown_as_normal(w.id)),
            "round {round}, after the last detach: {}",
            lab.describe(w.id)
        );
    }
}

#[test]
fn set_level_during_a_repair() {
    let Some((lab, _serial)) = lab() else {
        return;
    };
    for round in 0..8u64 {
        let w = Win::ours(lab, Rect::new(100, 100, 300, 200), 0x0055_6677);
        let hwnd = w.hwnd();
        as_wallpaper::attach(hwnd, on_monitor("L")).unwrap();
        assert!(wait(2000, || lab.attached_shown(w.id)), "round {round}");
        std::thread::sleep(Duration::from_millis(100));
        lab.make_normal(w.id);
        std::thread::sleep(Duration::from_millis(round * 4));
        as_wallpaper::set_level(hwnd, Level::Pinned).unwrap();
        assert!(
            wait(3000, || lab.attached_shown(w.id)),
            "round {round}: {} / {}",
            lab.describe(w.id),
            dump_line(hwnd)
        );
        as_wallpaper::detach(hwnd).unwrap();
        assert!(
            wait(2000, || lab.viewable(w.id) && lab.wm_state(w.id) == Some(1)),
            "round {round}, after detach: {}",
            lab.describe(w.id)
        );
        as_wallpaper::set_level(hwnd, Level::Normal).unwrap();
    }
}

#[test]
fn a_repair_finishes_while_the_host_calls_set_input_without_pause() {
    let Some((lab, _serial)) = lab() else {
        return;
    };
    let w = Win::ours(lab, Rect::new(100, 100, 300, 200), 0x0066_7788);
    let hwnd = w.hwnd();
    as_wallpaper::attach(hwnd, on_monitor("L")).unwrap();
    assert!(wait(2000, || lab.attached_shown(w.id)));
    std::thread::sleep(Duration::from_millis(150));
    let (withdrawn, back) = with_set_input_loop(hwnd, None, || {
        let started = Instant::now();
        lab.make_normal(w.id);
        let mut withdrawn = false;
        let mut back = None;
        while started.elapsed() < Duration::from_secs(4) && back.is_none() {
            if !lab.viewable(w.id) {
                withdrawn = true;
            } else if withdrawn && lab.attached_shown(w.id) {
                back = Some(started.elapsed());
            }
            std::thread::sleep(Duration::from_millis(2));
        }
        (withdrawn, back)
    });
    // The repair ran while the host kept calling, not only after it
    // stopped.
    assert!(
        withdrawn && back.is_some(),
        "withdrawn={withdrawn} back={back:?}: {} / {}",
        lab.describe(w.id),
        dump_line(hwnd)
    );
    assert!(wait(2000, || lab.attached_shown(w.id)));
    as_wallpaper::detach(hwnd).unwrap();
}

#[test]
fn a_hidden_attached_window_stays_hidden() {
    let Some((lab, _serial)) = lab() else {
        return;
    };
    let w = Win::ours(lab, Rect::new(100, 100, 300, 200), 0x0077_8899);
    let hwnd = w.hwnd();
    as_wallpaper::attach(hwnd, on_monitor("L")).unwrap();
    assert!(wait(2000, || lab.attached_shown(w.id)));
    std::thread::sleep(Duration::from_millis(300));
    host_hide(lab, w.id);
    let other = Win::new(lab, Rect::new(700, 100, 100, 100), 0x0099_9999, None);
    let shown = wait(1000, || lab.viewable(w.id));
    drop(other);
    assert!(!shown, "{} / {}", lab.describe(w.id), dump_line(hwnd));
    assert!(as_wallpaper::state(hwnd).unwrap().attached);
    as_wallpaper::detach(hwnd).unwrap();
    assert!(!lab.viewable(w.id), "{}", lab.describe(w.id));
}

#[test]
fn a_guard_stop_is_reported_while_the_host_calls_set_input() {
    let Some((lab, _serial)) = lab() else {
        return;
    };
    for round in 0..2 {
        let w = Win::ours(lab, Rect::new(100, 100, 300, 200), 0x0035_3A5B);
        let hwnd = w.hwnd();
        as_wallpaper::attach(hwnd, on_monitor("L")).unwrap();
        std::thread::sleep(Duration::from_millis(300));
        let motif = lab.atom("_MOTIF_WM_HINTS");
        // A reactive opponent on its own connection: it puts the
        // decorations back each time it sees the guard fix them.
        let opponent = connect();
        opponent
            .change_window_attributes(
                w.id,
                &ChangeWindowAttributesAux::new().event_mask(EventMask::PROPERTY_CHANGE),
            )
            .unwrap();
        let decorate = || {
            opponent
                .change_property32(PropMode::REPLACE, w.id, motif, motif, &[2, 0, 1, 0, 0])
                .unwrap();
            opponent.flush().unwrap();
        };
        let since = mark();
        with_set_input_loop(hwnd, Some(Duration::from_millis(1)), || {
            decorate();
            let end = Instant::now() + Duration::from_secs(8);
            while Instant::now() < end && !dump_line(hwnd).contains("guard=stopped") {
                match opponent.poll_for_event().unwrap() {
                    Some(XEvent::PropertyNotify(e)) if e.window == w.id && e.atom == motif => {
                        if lab.undecorated(w.id) {
                            decorate();
                        }
                    }
                    Some(_) => {}
                    None => std::thread::sleep(Duration::from_millis(2)),
                }
            }
            std::thread::sleep(Duration::from_millis(300));
        });
        drop(opponent);
        std::thread::sleep(Duration::from_millis(300));
        let stopped = dump_line(hwnd).contains("guard=stopped");
        let failures = attach_failures(since, hwnd);
        if stopped {
            assert_eq!(
                failures,
                1,
                "round {round}: a stopped guard is reported once: {:?}",
                window_events(since)
            );
        } else {
            assert!(
                failures == 0 && lab.undecorated(w.id),
                "round {round}: neither fixed nor reported: {}",
                dump_line(hwnd)
            );
        }
        let _ = as_wallpaper::detach(hwnd);
    }
}

#[test]
fn capabilities_report_the_icons_an_attach_gives() {
    let Some((lab, _serial)) = lab() else {
        return;
    };
    let w = Win::ours(lab, Rect::new(100, 100, 300, 200), 0x0046_4A4E);
    let hwnd = w.hwnd();
    // As in a session that just started: xfwm4 writes no stacking list
    // until the stacking first changes, and the desktop manager's window is
    // in the client list only. The window manager writes it again at the
    // next restack (the attach below).
    lab.conn
        .delete_property(lab.root, lab.atom("_NET_CLIENT_LIST_STACKING"))
        .unwrap();
    lab.conn.get_input_focus().unwrap().reply().unwrap();
    let before = as_wallpaper::capabilities();
    let attached = as_wallpaper::attach(hwnd, on_monitor("L")).unwrap();
    assert!(before.supported, "{before:?}");
    assert_eq!(
        before.icons,
        attached.icons,
        "capabilities before attach: {before:?}\n{}",
        as_wallpaper::dump_desktop()
    );
    assert_eq!(attached.icons, lab.expected_icons());
    assert_eq!(as_wallpaper::capabilities().icons, attached.icons);
    as_wallpaper::detach(hwnd).unwrap();
    assert_eq!(as_wallpaper::capabilities().icons, attached.icons);
}

#[test]
fn a_hide_right_after_the_repair_map_then_detach_keeps_it_hidden() {
    let Some((lab, _serial)) = lab() else {
        return;
    };
    for round in 0..8 {
        let w = Win::ours(lab, Rect::new(100, 100, 300, 200), 0x0022_3355);
        let hwnd = w.hwnd();
        as_wallpaper::attach(hwnd, on_monitor("L")).unwrap();
        assert!(
            wait(2000, || lab.attached_shown(w.id)),
            "round {round}: {}",
            lab.describe(w.id)
        );
        std::thread::sleep(Duration::from_millis(150));
        // The host keeps calling, so the repair competes with it for the
        // lock. The repair withdraws the window and maps it again: hide it
        // within 2 ms (the poll) of the map landing.
        let hid = with_set_input_loop(hwnd, Some(Duration::from_micros(200)), || {
            lab.make_normal(w.id);
            let hid =
                wait_fast(1500, || !lab.viewable(w.id)) && wait_fast(2000, || lab.viewable(w.id));
            if hid {
                host_hide(lab, w.id);
            }
            hid
        });
        assert!(hid, "round {round}: the repair ran: {}", dump_line(hwnd));
        let line = dump_line(hwnd);
        as_wallpaper::detach(hwnd).unwrap();
        std::thread::sleep(Duration::from_millis(300));
        assert!(
            !lab.viewable(w.id),
            "round {round}: detach shows a window the host hid: {} (at detach: {line})",
            lab.describe(w.id)
        );
        assert_eq!(as_wallpaper::state(hwnd), None);
    }
}

#[test]
fn a_replan_finishes_while_the_host_calls_set_input_without_pause() {
    let Some((lab, _serial)) = lab() else {
        return;
    };
    if lab.desktop != Desktop::Xfdesktop {
        return;
    }
    let icons = |hwnd: isize, icons: Icons| {
        move || as_wallpaper::state(hwnd).is_some_and(|s| s.attached && s.icons == icons)
    };
    for round in 0..3 {
        let w = Win::ours(lab, Rect::new(100, 100, 300, 200), 0x0077_3378);
        let hwnd = w.hwnd();
        as_wallpaper::attach(hwnd, on_monitor("L")).unwrap();
        std::thread::sleep(Duration::from_millis(300));
        // No assert inside: the loop thread runs until the body returns.
        let (quit, gone, back, reattached, covered) = with_set_input_loop(hwnd, None, || {
            run("xfdesktop", &["--quit"]);
            let quit = wait(5000, || lab.desktop_owner() == 0);
            let gone = wait(3000, icons(hwnd, Icons::Absent));
            let since = mark();
            let _ = Command::new("sh")
                .args(["-c", "xfdesktop </dev/null >/dev/null 2>&1 &"])
                .status();
            let back = wait(10_000, || {
                let owner = lab.desktop_owner();
                owner != 0 && lab.viewable(owner)
            });
            let reattached = wait_event(
                since,
                4000,
                |e| matches!(e, Event::Reattached { hwnd: h, .. } if *h == hwnd),
            )
            .is_some();
            let covered = wait(4000, icons(hwnd, Icons::Covered));
            (quit, gone, back, reattached, covered)
        });
        assert!(
            quit && back,
            "round {round}: xfdesktop quits and comes back"
        );
        assert!(
            gone && reattached && covered,
            "round {round}, while the host kept calling: icons Absent after the quit={gone}, \
             Reattached after the return={reattached}, icons Covered={covered}: {}",
            dump_line(hwnd)
        );
        as_wallpaper::detach(hwnd).unwrap();
    }
}

#[test]
fn a_host_call_waits_at_most_one_bounded_repair() {
    let Some((lab, _serial)) = lab() else {
        return;
    };
    // Each wait of a repair is capped at 250 ms and all of them together at
    // 1 s (`WAIT` and `REPAIR_WAITS` in `src/linux/os/attach.rs`); a repair
    // holds the attach lock that long plus its round trips, and a host call
    // waits for at most one repair.
    const WAIT: Duration = Duration::from_millis(250);
    const BOUND: Duration = Duration::from_millis(1250);
    let w = Win::ours(lab, Rect::new(100, 100, 300, 200), 0x0011_2299);
    let hwnd = w.hwnd();
    as_wallpaper::attach(hwnd, on_monitor("L")).unwrap();
    assert!(wait(2000, || lab.attached_shown(w.id)));
    std::thread::sleep(Duration::from_millis(300));
    let wm_state = lab.atom("WM_STATE");
    let stop = AtomicBool::new(false);
    let longest = Mutex::new((Duration::ZERO, 0u64));
    std::thread::scope(|s| {
        s.spawn(|| {
            while !stop.load(Ordering::Relaxed) {
                let started = Instant::now();
                let _ = as_wallpaper::set_input(hwnd, InputOptions::default());
                let took = started.elapsed();
                let mut longest = longest.lock().unwrap_or_else(|e| e.into_inner());
                longest.0 = longest.0.max(took);
                longest.1 += 1;
            }
        });
        for _ in 0..3 {
            // A client that keeps undoing the attach: it makes the window a
            // normal one, which the guard repairs by attaching it again
            // (withdraw, map), and keeps marking it iconic on its own
            // connection, so neither of the repair's waits (`WM_STATE`
            // withdrawn, then normal) ever ends before its cap.
            let opponent = connect();
            lab.make_normal(w.id);
            let end = Instant::now() + Duration::from_millis(900);
            while Instant::now() < end {
                opponent
                    .change_property32(PropMode::REPLACE, w.id, wm_state, wm_state, &[3, 0])
                    .unwrap();
                opponent.flush().unwrap();
                std::thread::sleep(Duration::from_millis(2));
            }
            drop(opponent);
            lab.conn
                .change_property32(PropMode::REPLACE, w.id, wm_state, wm_state, &[1, 0])
                .unwrap();
            lab.flush();
            // The guard may have stopped against that client: start it over.
            as_wallpaper::set_placement(
                hwnd,
                Placement::Monitor(MonitorSelector::Device("L".into())),
            )
            .unwrap();
            wait(2000, || lab.attached_shown(w.id));
        }
        stop.store(true, Ordering::Relaxed);
    });
    let (longest, calls) = *longest.lock().unwrap_or_else(|e| e.into_inner());
    eprintln!("{calls} host calls, the longest took {longest:?}");
    // The client made the repair's waits run out while a host call waited,
    // or this proves nothing.
    assert!(longest > WAIT, "the longest host call took {longest:?}");
    assert!(
        longest < BOUND,
        "a host call waited {longest:?}: {}",
        dump_line(hwnd)
    );
    assert!(
        wait(2000, || lab.attached_shown(w.id)),
        "{}",
        lab.describe(w.id)
    );
    as_wallpaper::detach(hwnd).unwrap();
}

fn wm_pid() -> Option<u32> {
    fn fields(stat: &str) -> Option<(String, Vec<String>)> {
        let open = stat.find('(')?;
        let close = stat.rfind(')')?;
        let rest = stat.get(close + 2..)?;
        Some((
            stat[open + 1..close].to_string(),
            rest.split_whitespace().map(str::to_string).collect(),
        ))
    }
    let (_, me) = fields(&std::fs::read_to_string("/proc/self/stat").ok()?)?;
    let group = me.get(2)?.clone();
    std::fs::read_dir("/proc")
        .ok()?
        .flatten()
        .find_map(|entry| {
            let pid: u32 = entry.file_name().to_str()?.parse().ok()?;
            let (command, rest) =
                fields(&std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?)?;
            (matches!(command.as_str(), "xfwm4" | "openbox") && rest.get(2) == Some(&group))
                .then_some(pid)
        })
}

struct Paused(u32);

impl Paused {
    fn new(pid: u32) -> Self {
        let status = Command::new("kill")
            .args(["-STOP", &pid.to_string()])
            .status()
            .expect("kill -STOP");
        assert!(status.success(), "the window manager pauses");
        Paused(pid)
    }
}

impl Drop for Paused {
    fn drop(&mut self) {
        let _ = Command::new("kill")
            .args(["-CONT", &self.0.to_string()])
            .status();
    }
}

/// The window manager stalls while the guard repairs the window, so both
/// waits of the repair run out and the lock is let go with the map only
/// requested; then the host detaches. `resume`: when the window manager runs
/// again, counted from the start of `detach` (`None`: before `detach`);
/// past [`LATE`], `detach` has returned by then (its waits run out). The
/// host never hid the window: it ends shown as the normal window it was, at
/// its rect from before the attach.
fn detach_after_a_stalled_repair(resume: Option<Duration>, rounds: u32) {
    let Some((lab, _serial)) = lab() else {
        return;
    };
    let Some(pid) = wm_pid() else {
        eprintln!("skipped: no window manager of this test process");
        return;
    };
    for round in 0..rounds {
        let w = Win::ours(lab, Rect::new(100, 100, 300, 200), 0x0012_3456);
        let hwnd = w.hwnd();
        let before = lab.rect(w.id).unwrap();
        as_wallpaper::attach(hwnd, on_monitor("L")).unwrap();
        assert!(
            wait(2000, || lab.attached_shown(w.id)),
            "round {round}: {}",
            lab.describe(w.id)
        );
        std::thread::sleep(Duration::from_millis(300));
        let paused = Paused::new(pid);
        lab.make_normal(w.id);
        // The repair withdraws the window; with the window manager paused,
        // its waits for the withdraw and the map both run out.
        assert!(
            wait_fast(1000, || !lab.viewable(w.id)),
            "round {round}: the repair ran: {}",
            dump_line(hwnd)
        );
        std::thread::sleep(Duration::from_millis(800));
        let at_detach = format!("{} / {}", lab.describe(w.id), dump_line(hwnd));
        let paused = match resume {
            None => {
                drop(paused);
                std::thread::sleep(Duration::from_millis(400));
                None
            }
            Some(_) => Some(paused),
        };
        let started = Instant::now();
        let (result, took) = std::thread::scope(|s| {
            let detach = s.spawn(|| (as_wallpaper::detach(hwnd), started.elapsed()));
            if let Some(after) = resume {
                std::thread::sleep(after);
            }
            drop(paused);
            detach.join().unwrap()
        });
        assert_eq!(result, Ok(()), "round {round}");
        if let Some(after) = resume.filter(|after| *after > LATE) {
            assert!(
                took < after,
                "round {round}: detach returned before the window manager was back: {took:?}"
            );
        }
        assert!(
            wait(3000, || lab.shown_as_normal(w.id)
                && lab.rect(w.id) == Some(before)),
            "round {round}: shown as a normal window at {before:?} after a detach that took \
             {took:?}: {} (at detach: {at_detach})",
            lab.describe(w.id)
        );
        std::thread::sleep(Duration::from_millis(500));
        assert!(
            lab.shown_as_normal(w.id) && lab.rect(w.id) == Some(before),
            "round {round}, later: {}",
            lab.describe(w.id)
        );
    }
}

/// The longest `detach` takes behind a stalled window manager: its wait for
/// the pending map and the map's own wait, 1 s each, plus round trips.
const LATE: Duration = Duration::from_millis(2200);

#[test]
fn detach_after_a_stalled_repair_with_the_window_manager_back() {
    detach_after_a_stalled_repair(None, 3);
}

#[test]
fn detach_while_the_window_manager_stalls_after_a_repair() {
    detach_after_a_stalled_repair(Some(Duration::from_millis(150)), 3);
}

#[test]
fn the_window_manager_back_after_detach_returned_shows_the_window_as_it_was() {
    detach_after_a_stalled_repair(Some(Duration::from_millis(3000)), 3);
}

#[test]
fn the_window_manager_back_just_after_detach_returned_shows_the_window_as_it_was() {
    detach_after_a_stalled_repair(Some(Duration::from_millis(2300)), 1);
}

/// The window manager stalls during a repair; the host detaches (the waits
/// run out: a late restore) and attaches the window again at once, still
/// stalled. Once the window manager is back, the window is shown attached;
/// a second `detach` puts it back as it was before the first attach.
#[test]
fn attach_again_after_a_late_detach() {
    let Some((lab, _serial)) = lab() else {
        return;
    };
    let Some(pid) = wm_pid() else {
        eprintln!("skipped: no window manager of this test process");
        return;
    };
    for round in 0..2 {
        let w = Win::ours(lab, Rect::new(100, 100, 300, 200), 0x0012_3456);
        let hwnd = w.hwnd();
        let before = lab.rect(w.id).unwrap();
        as_wallpaper::attach(hwnd, on_monitor("L")).unwrap();
        assert!(
            wait(2000, || lab.attached_shown(w.id)),
            "round {round}: {}",
            lab.describe(w.id)
        );
        std::thread::sleep(Duration::from_millis(300));
        let at_attach;
        {
            let _paused = Paused::new(pid);
            lab.make_normal(w.id);
            assert!(
                wait_fast(1000, || !lab.viewable(w.id)),
                "round {round}: the repair ran: {}",
                dump_line(hwnd)
            );
            std::thread::sleep(Duration::from_millis(800));
            as_wallpaper::detach(hwnd).unwrap();
            let attached = as_wallpaper::attach(hwnd, on_monitor("L")).unwrap();
            assert_eq!(attached.rect, LEFT, "round {round}");
            at_attach = dump_line(hwnd);
        }
        assert!(
            wait(3000, || lab.attached_shown(w.id)
                && lab.rect(w.id) == Some(LEFT)),
            "round {round}: shown attached once the window manager is back: {} / {} (at \
             attach: {at_attach})",
            lab.describe(w.id),
            dump_line(hwnd)
        );
        std::thread::sleep(Duration::from_millis(300));
        as_wallpaper::detach(hwnd).unwrap();
        assert!(
            wait(3000, || lab.shown_as_normal(w.id)
                && lab.rect(w.id) == Some(before)),
            "round {round}: shown as a normal window at {before:?} after the second detach: {}",
            lab.describe(w.id)
        );
        std::thread::sleep(Duration::from_millis(500));
        assert!(
            lab.shown_as_normal(w.id) && lab.rect(w.id) == Some(before),
            "round {round}, later: {}",
            lab.describe(w.id)
        );
    }
}

/// The host detaches right behind a running repair, with the window manager
/// stalled throughout: `detach` waits for the repair, then its own waits run
/// out. The window manager is back 500 ms after `detach` returned: the
/// window ends shown as the normal window it was, at its rect from before
/// the attach.
#[test]
fn detach_behind_a_stalled_repair_shows_the_window_as_it_was() {
    let Some((lab, _serial)) = lab() else {
        return;
    };
    let Some(pid) = wm_pid() else {
        eprintln!("skipped: no window manager of this test process");
        return;
    };
    for round in 0..2 {
        let w = Win::ours(lab, Rect::new(100, 100, 300, 200), 0x0012_3456);
        let hwnd = w.hwnd();
        let before = lab.rect(w.id).unwrap();
        as_wallpaper::attach(hwnd, on_monitor("L")).unwrap();
        assert!(
            wait(2000, || lab.attached_shown(w.id)),
            "round {round}: {}",
            lab.describe(w.id)
        );
        std::thread::sleep(Duration::from_millis(300));
        {
            let _paused = Paused::new(pid);
            lab.make_normal(w.id);
            // As soon as the repair has started: it withdrew the window.
            assert!(
                wait_fast(1000, || !lab.viewable(w.id)),
                "round {round}: the repair ran: {}",
                dump_line(hwnd)
            );
            as_wallpaper::detach(hwnd).unwrap();
            std::thread::sleep(Duration::from_millis(500));
        }
        assert!(
            wait(3000, || lab.shown_as_normal(w.id)
                && lab.rect(w.id) == Some(before)),
            "round {round}: shown as a normal window at {before:?}: {}",
            lab.describe(w.id)
        );
        std::thread::sleep(Duration::from_millis(500));
        assert!(
            lab.shown_as_normal(w.id) && lab.rect(w.id) == Some(before),
            "round {round}, later: {}",
            lab.describe(w.id)
        );
    }
}

fn settling_records() -> usize {
    as_wallpaper::dump_desktop()
        .lines()
        .find_map(|line| {
            line.strip_prefix("detached windows the window manager has yet to show: ")?
                .parse()
                .ok()
        })
        .expect("the dump counts the windows detached late")
}

fn maximised(lab: &Lab, w: Window) -> bool {
    lab.has_state(w, "_NET_WM_STATE_MAXIMIZED_VERT")
        || lab.has_state(w, "_NET_WM_STATE_MAXIMIZED_HORZ")
}

fn host_maximise(lab: &Lab, w: Window) {
    lab.root_message(
        w,
        "_NET_WM_STATE",
        [
            1,
            lab.atom("_NET_WM_STATE_MAXIMIZED_VERT"),
            lab.atom("_NET_WM_STATE_MAXIMIZED_HORZ"),
            1,
            0,
        ],
    );
}

/// Attaches `w`, pauses the window manager while the guard repairs it (so
/// the repair's waits run out with the map pending), then detaches: the
/// waits of `detach` run out too, and it returns with a settling record.
/// The window manager stays paused until the returned guard is dropped.
fn detach_late(lab: &Lab, pid: u32, w: &Win) -> Paused {
    let hwnd = w.hwnd();
    as_wallpaper::attach(hwnd, on_monitor("L")).unwrap();
    assert!(
        wait(2000, || lab.attached_shown(w.id)),
        "{}",
        lab.describe(w.id)
    );
    std::thread::sleep(Duration::from_millis(300));
    let paused = Paused::new(pid);
    lab.make_normal(w.id);
    assert!(
        wait_fast(1000, || !lab.viewable(w.id)),
        "the repair ran: {}",
        dump_line(hwnd)
    );
    std::thread::sleep(Duration::from_millis(800));
    as_wallpaper::detach(hwnd).unwrap();
    assert_eq!(settling_records(), 1, "detach returned late");
    paused
}

/// An `attach` that fails (no such monitor) and a `set_level` that changes
/// nothing (`Normal` on a window that is not pinned) while the window
/// manager is still stalled after a late `detach` leave the window to the
/// library thread's settle: once the window manager is back, the window is shown as
/// the normal window it was, at its rect from before the attach, and not
/// maximised (xfwm4 maximises a window mapped at the attached size).
#[test]
fn a_failed_attach_after_a_late_detach_leaves_the_settle_to_the_owner() {
    let Some((lab, _serial)) = lab() else {
        return;
    };
    let Some(pid) = wm_pid() else {
        eprintln!("skipped: no window manager of this test process");
        return;
    };
    let w = Win::ours(lab, Rect::new(100, 100, 300, 200), 0x0012_3457);
    let before = lab.rect(w.id).unwrap();
    {
        let _paused = detach_late(lab, pid, &w);
        assert_eq!(
            as_wallpaper::attach(w.hwnd(), on_monitor("NOPE")).map(|a| a.rect),
            Err(Error::MonitorNotFound)
        );
        assert_eq!(settling_records(), 1, "the failed attach kept the record");
        assert_eq!(as_wallpaper::set_level(w.hwnd(), Level::Normal), Ok(()));
        std::thread::sleep(Duration::from_millis(200));
    }
    assert!(
        wait(3000, || lab.shown_as_normal(w.id)
            && !maximised(lab, w.id)
            && lab.rect(w.id) == Some(before)),
        "shown as a normal window at {before:?}: {}",
        lab.describe(w.id)
    );
    std::thread::sleep(Duration::from_millis(500));
    assert!(
        lab.shown_as_normal(w.id) && !maximised(lab, w.id) && lab.rect(w.id) == Some(before),
        "later: {}",
        lab.describe(w.id)
    );
    assert_eq!(settling_records(), 0);
}

/// The host maximises a window detached late once the window manager is
/// back: 30 ms after it resumes (the library thread settles the late map as soon as
/// it reads its `MapNotify`, with the window manager's own maximise already
/// in place), and 600 ms after. The host's maximise stays. One sent the
/// moment the host sees the window shown again lands before the settle,
/// which cannot tell it from the window manager's own: the documented gap,
/// it may be undone. Either way the window ends shown as a normal window,
/// maximised or at its rect from before the attach, and stays so.
#[test]
fn a_maximise_after_the_window_manager_is_back_stays() {
    let Some((lab, _serial)) = lab() else {
        return;
    };
    let Some(pid) = wm_pid() else {
        eprintln!("skipped: no window manager of this test process");
        return;
    };
    {
        let w = Win::ours(lab, Rect::new(100, 100, 300, 200), 0x0012_3459);
        let before = lab.rect(w.id).unwrap();
        drop(detach_late(lab, pid, &w));
        let seen = wait_fast(2000, || lab.viewable(w.id));
        host_maximise(lab, w.id);
        assert!(seen, "at once: shown again: {}", lab.describe(w.id));
        let either = || {
            lab.shown_as_normal(w.id) && (maximised(lab, w.id) || (lab.rect(w.id) == Some(before)))
        };
        std::thread::sleep(Duration::from_millis(500));
        assert!(
            wait(2000, either),
            "at once: maximised or at {before:?}: {}",
            lab.describe(w.id)
        );
        let kept = maximised(lab, w.id);
        std::thread::sleep(Duration::from_millis(1000));
        assert!(
            either() && maximised(lab, w.id) == kept,
            "at once: still so: {}",
            lab.describe(w.id)
        );
        assert_eq!(settling_records(), 0, "at once");
    }
    for after in [30, 600] {
        let w = Win::ours(lab, Rect::new(100, 100, 300, 200), 0x0012_3458);
        drop(detach_late(lab, pid, &w));
        std::thread::sleep(Duration::from_millis(after));
        host_maximise(lab, w.id);
        assert!(
            wait(2000, || maximised(lab, w.id)),
            "{after} ms after: maximised: {}",
            lab.describe(w.id)
        );
        std::thread::sleep(Duration::from_millis(1000));
        assert!(
            maximised(lab, w.id) && lab.viewable(w.id),
            "{after} ms after: still maximised: {}",
            lab.describe(w.id)
        );
        assert_eq!(settling_records(), 0, "{after} ms after");
    }
}

#[test]
fn mirrored_clicks_keep_their_place_and_time_while_the_owner_is_busy() {
    let Some((lab, _serial)) = lab() else {
        return;
    };
    if lab.desktop != Desktop::FakeArgb {
        return;
    }
    let Some(pid) = wm_pid() else {
        eprintln!("skipped: no window manager of this test process");
        return;
    };
    let input = InputOptions {
        mouse: true,
        keyboard: false,
    };
    // A takes the clicks; B is repaired meanwhile, which keeps the library thread
    // thread busy for the repair's waits (the window manager is paused).
    let a = Win::ours(lab, Rect::new(2100, 100, 300, 200), 0x0021_4365);
    let b = Win::ours(lab, Rect::new(100, 100, 300, 200), 0x0065_4321);
    as_wallpaper::attach(
        a.hwnd(),
        on(
            Placement::Monitor(MonitorSelector::Device("R".into())),
            input,
        ),
    )
    .unwrap();
    as_wallpaper::attach(b.hwnd(), on_monitor("L")).unwrap();
    assert!(wait(2000, || lab.attached_shown(a.id)
        && lab.attached_shown(b.id)));
    std::thread::sleep(Duration::from_millis(400));
    lab.move_pointer(2500, 300);
    std::thread::sleep(Duration::from_millis(200));
    let since = mark();
    {
        let _paused = Paused::new(pid);
        lab.make_normal(b.id);
        assert!(
            wait_fast(1000, || !lab.viewable(b.id)),
            "the repair ran: {}",
            dump_line(b.hwnd())
        );
        // Two clicks 30 px and 120 ms apart while the library thread waits in the
        // repair: two single clicks, each where it happened. The pointer
        // moves on 20 ms after the second: the reader asks where the
        // pointer is when it reads the press (raw events carry no
        // position), and a move within that read is the documented limit.
        lab.click(1);
        std::thread::sleep(Duration::from_millis(120));
        lab.move_pointer(2530, 300);
        lab.click(1);
        std::thread::sleep(Duration::from_millis(20));
        lab.move_pointer(3000, 600);
        std::thread::sleep(Duration::from_millis(100));
    }
    let downs = || {
        events_since(since)
            .into_iter()
            .filter_map(|e| match e {
                Event::Input {
                    hwnd,
                    event:
                        InputEvent::MouseDown {
                            x, y, click_count, ..
                        },
                } if hwnd == a.hwnd() => Some((x, y, click_count)),
                _ => None,
            })
            .collect::<Vec<_>>()
    };
    assert!(
        wait(3000, || downs().len() >= 2),
        "{:?}",
        events_since(since)
    );
    assert_eq!(
        downs(),
        vec![(580, 300, 1), (610, 300, 1)],
        "{:?}",
        events_since(since)
    );
    assert!(
        wait(3000, || lab.attached_shown(b.id)),
        "{}",
        lab.describe(b.id)
    );
}

fn above_the_desk(lab: &Lab, window: Window) -> bool {
    let stacking = lab.stacking();
    let desks = lab.desk_windows(window);
    let Some(ours) = stacking.iter().position(|w| *w == window) else {
        return false;
    };
    !desks.is_empty()
        && desks.iter().all(|d| {
            stacking
                .iter()
                .position(|w| w == d)
                .is_some_and(|i| i < ours)
        })
}

#[test]
fn an_owner_restack_reaches_its_remap_when_the_requests_before_it_time_out() {
    let Some((lab, _serial)) = lab() else {
        return;
    };
    // Above an opaque desk window: the chain ends in a remap (after the
    // restack message and request where the window manager lists
    // `_NET_RESTACK_WINDOW`: openbox).
    if lab.desktop != Desktop::Xfdesktop {
        return;
    }
    let Some(pid) = wm_pid() else {
        eprintln!("skipped: no window manager of this test process");
        return;
    };
    let w = Win::ours(lab, Rect::new(100, 100, 300, 200), 0x0044_2211);
    let hwnd = w.hwnd();
    as_wallpaper::attach(hwnd, on_monitor("L")).unwrap();
    assert!(wait(2000, || lab.attached_shown(w.id)
        && above_the_desk(lab, w.id)));
    std::thread::sleep(Duration::from_millis(500));
    // The stacking list as a window manager writes it after another client
    // put the desk window above ours. With the window manager paused,
    // nothing the library asks for moves the window, and the list stays.
    let desk = *lab.desk_windows(w.id).last().unwrap();
    let mut stacking: Vec<Window> = lab.stacking().into_iter().filter(|x| *x != w.id).collect();
    let at = stacking.iter().position(|x| *x == desk).unwrap();
    stacking.insert(at, w.id);
    {
        let _paused = Paused::new(pid);
        lab.conn
            .change_property32(
                PropMode::REPLACE,
                lab.root,
                lab.atom("_NET_CLIENT_LIST_STACKING"),
                AtomEnum::WINDOW,
                &stacking,
            )
            .unwrap();
        lab.flush();
        // The request waits run out, then the remap withdraws the window:
        // within one repair's 1 s of waits.
        assert!(
            wait_fast(1500, || !lab.viewable(w.id)),
            "the remap ran: {}",
            dump_line(hwnd)
        );
    }
    assert!(
        wait(3000, || lab.attached_shown(w.id)
            && above_the_desk(lab, w.id)),
        "{} / {:x?} / {}",
        lab.describe(w.id),
        lab.stacking(),
        dump_line(hwnd)
    );
    as_wallpaper::detach(hwnd).unwrap();
}
