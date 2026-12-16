//! xfdesktop reads `/desktop-icons/style` from the `xfdesktop` xfconf channel
//! (0 none, 1 minimised windows, 2 files and launchers). It is read and
//! written with `xfconf-query`, so no D-Bus crate is needed.

use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{Duration, Instant};

use x11rb::protocol::xproto::AtomEnum;

use super::conn;
use crate::linux::props;
use crate::{Error, Result};

const CHANNEL: &str = "xfdesktop";
const PROPERTY: &str = "/desktop-icons/style";
const DEFAULT_STYLE: u32 = 2;
const TIMEOUT: Duration = Duration::from_secs(3);
const NOT_XFCE: &str = "the desktop icon toggle works only on XFCE (xfdesktop)";

static SHOWN_STYLE: AtomicU32 = AtomicU32::new(DEFAULT_STYLE);

fn xfce() -> bool {
    let Ok(x) = conn::get() else {
        return false;
    };
    let owner = x.selection_owner(x.desk_selection);
    if owner == 0 {
        return false;
    }
    x.get_bytes(owner, AtomEnum::WM_CLASS.into())
        .map(|bytes| props::wm_class(&bytes))
        .is_some_and(|(instance, class)| {
            instance.eq_ignore_ascii_case("xfdesktop") || class.eq_ignore_ascii_case("xfdesktop")
        })
}

fn query(args: &[&str]) -> Result<std::result::Result<String, String>> {
    let mut child = Command::new("xfconf-query")
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| Error::Os {
            call: "xfconf-query",
            code: e.raw_os_error().unwrap_or(-1),
        })?;
    let start = Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(_)) => break,
            Ok(None) if start.elapsed() < TIMEOUT => std::thread::sleep(Duration::from_millis(10)),
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(Error::Os {
                    call: "xfconf-query",
                    code: -1,
                });
            }
        }
    }
    let output = child.wait_with_output().map_err(|e| Error::Os {
        call: "xfconf-query",
        code: e.raw_os_error().unwrap_or(-1),
    })?;
    let stdout = String::from_utf8_lossy(&output.stdout).trim().to_string();
    let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
    Ok(if output.status.success() {
        Ok(stdout)
    } else {
        Err(stderr)
    })
}

fn style() -> Result<u32> {
    match query(&["-c", CHANNEL, "-p", PROPERTY])? {
        Ok(value) => Ok(value.parse().unwrap_or(DEFAULT_STYLE)),
        // An unset property means xfdesktop's default.
        Err(_) => Ok(DEFAULT_STYLE),
    }
}

pub(crate) fn visible() -> Result<bool> {
    if !xfce() {
        return Err(Error::Unsupported(NOT_XFCE));
    }
    Ok(style()? != 0)
}

/// Starts the change on a short worker thread and returns: xfdesktop
/// applies it when xfconf tells it.
pub(crate) fn set_visible(visible: bool) -> Result<()> {
    if !xfce() {
        return Err(Error::Unsupported(NOT_XFCE));
    }
    std::thread::Builder::new()
        .name("as-wallpaper-icons".into())
        .spawn(move || {
            let target = if visible {
                SHOWN_STYLE.load(Ordering::Relaxed)
            } else {
                match style() {
                    Ok(current) if current != 0 => {
                        SHOWN_STYLE.store(current, Ordering::Relaxed);
                    }
                    _ => {}
                }
                0
            };
            let value = target.to_string();
            let _ = query(&[
                "-c", CHANNEL, "-p", PROPERTY, "-n", "-t", "int", "-s", &value,
            ]);
        })
        .map(|_| ())
        .map_err(|e| Error::Os {
            call: "spawn",
            code: e.raw_os_error().unwrap_or(-1),
        })
}
