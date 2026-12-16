//! The per-window agent, a `SetWindowSubclass` on the host window.
//!
//! Frameworks rewrite the whole style on show, hide and always-on-top, which
//! would drop `WS_CHILD` and make the window fall off the desktop, so
//! `WM_STYLECHANGING` forces the attached bits back while attached.
//! `WM_WINDOWPOSCHANGING` blocks Show Desktop's move to -32000 for a pinned
//! window that is not attached.

use std::panic::{catch_unwind, AssertUnwindSafe};

use windows::Win32::Foundation::{E_FAIL, HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::UI::Shell::{DefSubclassProc, RemoveWindowSubclass, SetWindowSubclass};
use windows::Win32::UI::WindowsAndMessaging::{
    GWL_EXSTYLE, GWL_STYLE, HWND_TOPMOST, STYLESTRUCT, SWP_NOMOVE, SWP_NOSIZE, SWP_NOZORDER,
    WINDOWPOS, WM_NCDESTROY, WM_STYLECHANGING, WM_WINDOWPOSCHANGING,
};

use super::{desktop, owner, registry, win};
use crate::{Cause, Error, Level};

const SUBCLASS_ID: usize = 0x6173_7770;

/// `wparam` of `AsWallpaperReconcile` for a placement change or a pending
/// attach completing; a recovery carries `code(cause)`.
pub(crate) const APPLY: usize = 0;

const CAUSES: [Cause; 6] = [
    Cause::ShellRestarted,
    Cause::LayerRebuilt,
    Cause::Unlocked,
    Cause::Resumed,
    Cause::DisplayChanged,
    Cause::Verification,
];

pub(crate) fn code(cause: Cause) -> usize {
    CAUSES
        .iter()
        .position(|c| *c == cause)
        .map(|i| i + 1)
        .unwrap_or(APPLY)
}

pub(crate) fn cause(code: usize) -> Option<Cause> {
    code.checked_sub(1).and_then(|i| CAUSES.get(i).copied())
}

/// Window thread only: `SetWindowSubclass` works only there.
pub(crate) fn install(hwnd: isize) -> crate::Result<()> {
    if unsafe { SetWindowSubclass(win::hwnd(hwnd), Some(agent_proc), SUBCLASS_ID, 0) }.as_bool() {
        Ok(())
    } else {
        // SetWindowSubclass does not set the last error.
        Err(Error::Os {
            call: "SetWindowSubclass",
            code: E_FAIL.0,
        })
    }
}

pub(crate) fn remove(hwnd: isize) {
    unsafe {
        let _ = RemoveWindowSubclass(win::hwnd(hwnd), Some(agent_proc), SUBCLASS_ID);
    }
}

unsafe fn guard_style(hwnd: isize, wparam: WPARAM, lparam: LPARAM) {
    let Some((true, Some(mode))) = registry::with(hwnd, |e| (e.state.attached, e.mode)) else {
        return;
    };
    let change = &mut *(lparam.0 as *mut STYLESTRUCT);
    let which = wparam.0 as i32;
    if which == GWL_STYLE.0 {
        change.styleNew = desktop::attached_style(change.styleNew);
    } else if which == GWL_EXSTYLE.0 {
        change.styleNew = desktop::attached_ex_style(change.styleNew, mode);
    }
}

unsafe fn guard_position(hwnd: isize, lparam: LPARAM) {
    let Some((attached, level, insert_after)) =
        registry::with(hwnd, |e| (e.state.attached, e.state.level, e.insert_after))
    else {
        return;
    };
    let pos = &mut *(lparam.0 as *mut WINDOWPOS);
    if attached {
        if insert_after != 0
            && !pos.flags.contains(SWP_NOZORDER)
            && win::raw(pos.hwndInsertAfter) != insert_after
        {
            pos.hwndInsertAfter = win::hwnd(insert_after);
        }
    } else if level == Level::Pinned {
        if pos.x == -32000 {
            pos.flags |= SWP_NOMOVE | SWP_NOSIZE;
        }
        pos.hwndInsertAfter = HWND_TOPMOST;
    }
}

fn destroyed(hwnd: isize) {
    if let Some(generation) = registry::with(hwnd, |e| e.generation) {
        owner::send(owner::Command::Gone(hwnd, generation));
    }
    remove(hwnd);
}

unsafe extern "system" fn agent_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
    _id: usize,
    _data: usize,
) -> LRESULT {
    let raw = win::raw(hwnd);
    if msg == win::reconcile_message() {
        let _ = catch_unwind(AssertUnwindSafe(|| {
            desktop::reconcile(raw, cause(wparam.0))
        }));
        return LRESULT(0);
    }
    let _ = catch_unwind(AssertUnwindSafe(|| match msg {
        WM_STYLECHANGING => guard_style(raw, wparam, lparam),
        WM_WINDOWPOSCHANGING => guard_position(raw, lparam),
        WM_NCDESTROY => destroyed(raw),
        _ => {}
    }));
    DefSubclassProc(hwnd, msg, wparam, lparam)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reconcile_codes_round_trip() {
        assert_eq!(cause(APPLY), None);
        for c in CAUSES {
            assert_eq!(cause(code(c)), Some(c));
        }
        assert_eq!(cause(99), None);
    }
}
