use windows::core::w;
use windows::Win32::Foundation::{LPARAM, WPARAM};
use windows::Win32::Graphics::Gdi::{RedrawWindow, RDW_ALLCHILDREN, RDW_ERASE, RDW_INVALIDATE};
use windows::Win32::UI::WindowsAndMessaging::{
    PostMessageW, SystemParametersInfoW, SPI_GETDESKWALLPAPER, SPI_SETDESKWALLPAPER,
    SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS, WM_COMMAND,
};

use super::{desktop, win};
use crate::{DesktopMode, Error, Result};

/// DefView's "show desktop icons" command; it toggles.
const TOGGLE_ICONS: usize = 0x7402;

/// Raised desktop: invalidates DefView. `SPI_SETDESKWALLPAPER` is never used
/// there: it destroys the WorkerW. Classic desktop: re-applies the current
/// wallpaper path on a short-lived thread, since the call blocks.
pub(crate) fn repaint() -> Result<()> {
    let layer = desktop::current_layer().ok_or(Error::DesktopNotFound)?;
    match layer.mode {
        DesktopMode::Raised => {
            if layer.defview == 0 {
                return Err(Error::DesktopNotFound);
            }
            let flags = RDW_INVALIDATE | RDW_ERASE | RDW_ALLCHILDREN;
            let _ = unsafe { RedrawWindow(Some(win::hwnd(layer.defview)), None, None, flags) };
            Ok(())
        }
        DesktopMode::Classic => std::thread::Builder::new()
            .name("as-wallpaper-repaint".into())
            .spawn(reapply_wallpaper)
            .map(|_| ())
            .map_err(|_| Error::Os {
                call: "CreateThread",
                code: -1,
            }),
        DesktopMode::DesktopType | DesktopMode::DesktopLevel => Err(Error::DesktopNotFound),
    }
}

fn reapply_wallpaper() {
    let mut path = [0u16; 1024];
    let none = SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0);
    unsafe {
        if SystemParametersInfoW(
            SPI_GETDESKWALLPAPER,
            path.len() as u32,
            Some(path.as_mut_ptr().cast()),
            none,
        )
        .is_ok()
        {
            let _ = SystemParametersInfoW(
                SPI_SETDESKWALLPAPER,
                0,
                Some(path.as_mut_ptr().cast()),
                none,
            );
        }
    }
}

fn icons() -> Result<(isize, isize)> {
    let layer = desktop::current_layer().ok_or(Error::DesktopNotFound)?;
    if layer.defview == 0 {
        return Err(Error::DesktopNotFound);
    }
    let list = win::find_child(layer.defview, w!("SysListView32"));
    if list == 0 {
        return Err(Error::DesktopNotFound);
    }
    Ok((layer.defview, list))
}

pub(crate) fn icons_visible() -> Result<bool> {
    let (_, list) = icons()?;
    Ok(win::visible(list))
}

pub(crate) fn set_icons_visible(visible: bool) -> Result<()> {
    let (defview, list) = icons()?;
    if win::visible(list) != visible {
        unsafe {
            PostMessageW(
                Some(win::hwnd(defview)),
                WM_COMMAND,
                WPARAM(TOGGLE_ICONS),
                LPARAM(0),
            )
        }
        .map_err(|e| win::os("PostMessageW", e))?;
    }
    Ok(())
}
