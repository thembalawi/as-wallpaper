use crate::types::*;

/// `init` takes `impl EventSink`; a plain `fn(Event)` is one.
macro_rules! signatures {
    ($($api:ident)::+) => {{
        let _: fn(fn(Event)) -> Result<()> = $($api)::+::init;
        let _: fn(isize, AttachOptions) -> Result<Attached> = $($api)::+::attach;
        let _: fn(isize) -> Result<()> = $($api)::+::detach;
        let _: fn(isize, Level) -> Result<()> = $($api)::+::set_level;
        let _: fn(isize, Placement) -> Result<()> = $($api)::+::set_placement;
        let _: fn(isize, InputOptions) -> Result<()> = $($api)::+::set_input;
        let _: fn(isize) -> Option<WindowState> = $($api)::+::state;
        let _: fn() -> Vec<MonitorVisibility> = $($api)::+::visibility;
        let _: fn() -> Result<Vec<Monitor>> = $($api)::+::monitors;
        let _: fn() -> Capabilities = $($api)::+::capabilities;
        let _: fn() -> String = $($api)::+::dump_desktop;
        let _: fn() -> Result<()> = $($api)::+::repaint_desktop;
        let _: fn() -> Result<bool> = $($api)::+::desktop_icons_visible;
        let _: fn(bool) -> Result<()> = $($api)::+::set_desktop_icons_visible;
    }};
}

#[test]
fn every_api_module_has_the_same_signatures() {
    signatures!(crate::unsupported);
    signatures!(crate::linux::api);
    signatures!(crate::macos::api);
    #[cfg(windows)]
    signatures!(crate::sys::api);
}
