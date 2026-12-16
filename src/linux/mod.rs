#[cfg(any(target_os = "linux", test))]
pub mod api;

pub(crate) mod facts;
pub(crate) mod keysym;
pub(crate) mod plan;
pub(crate) mod props;
pub(crate) mod raw;

#[cfg(target_os = "linux")]
pub(crate) mod os;
