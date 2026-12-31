#[cfg(target_os = "macos")]
mod macos;
#[cfg(target_os = "macos")]
pub use macos::*;

#[cfg(windows)]
mod windows;
#[cfg(windows)]
pub use windows::*;

#[cfg(not(any(windows, all(target_os = "macos", target_arch = "aarch64"))))]
compile_error!("Display Switch supports Apple silicon Macs and Windows PCs.");
