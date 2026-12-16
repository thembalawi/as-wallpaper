use crate::types::*;

const WHY: &str = "this platform is not supported yet";

pub fn init(_sink: impl EventSink) -> Result<()> {
    Err(Error::Unsupported(WHY))
}

pub fn attach(_hwnd: isize, _options: AttachOptions) -> Result<Attached> {
    Err(Error::Unsupported(WHY))
}

pub fn detach(_hwnd: isize) -> Result<()> {
    Err(Error::Unsupported(WHY))
}

pub fn set_level(_hwnd: isize, _level: Level) -> Result<()> {
    Err(Error::Unsupported(WHY))
}

pub fn set_placement(_hwnd: isize, _placement: Placement) -> Result<()> {
    Err(Error::Unsupported(WHY))
}

pub fn set_input(_hwnd: isize, _input: InputOptions) -> Result<()> {
    Err(Error::Unsupported(WHY))
}

pub fn state(_hwnd: isize) -> Option<WindowState> {
    None
}

pub fn visibility() -> Vec<MonitorVisibility> {
    Vec::new()
}

pub fn monitors() -> Result<Vec<Monitor>> {
    Err(Error::Unsupported(WHY))
}

pub fn capabilities() -> Capabilities {
    Capabilities::default()
}

pub fn dump_desktop() -> String {
    WHY.to_string()
}

pub fn repaint_desktop() -> Result<()> {
    Err(Error::Unsupported(WHY))
}

pub fn desktop_icons_visible() -> Result<bool> {
    Err(Error::Unsupported(WHY))
}

pub fn set_desktop_icons_visible(_visible: bool) -> Result<()> {
    Err(Error::Unsupported(WHY))
}
