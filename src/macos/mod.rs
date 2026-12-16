#[cfg(any(target_os = "macos", test))]
pub mod api;

mod coords;
mod events;
mod keycode;
mod plan;
mod wheel;
mod windows;

#[cfg(target_os = "macos")]
mod os;
