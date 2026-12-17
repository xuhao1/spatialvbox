//! Operating-system backends of the agent. Exactly one is compiled in as [`native`].

#[cfg(any(target_os = "linux", target_os = "android"))]
mod linux;
#[cfg(any(target_os = "linux", target_os = "android"))]
pub use linux::LinuxPlatform as Native;

#[cfg(windows)]
mod windows;
#[cfg(windows)]
pub use windows::WindowsPlatform as Native;

#[cfg(not(any(target_os = "linux", target_os = "android", windows)))]
mod generic;
#[cfg(not(any(target_os = "linux", target_os = "android", windows)))]
pub use generic::GenericPlatform as Native;

/// The backend for the operating system this binary was built for.
pub fn native() -> Box<dyn crate::agent::Platform> {
    Box::new(Native::new())
}

/// Finds `program` on `PATH` (used to pick clipboard and display helpers that exist).
pub fn which(program: &str) -> Option<std::path::PathBuf> {
    let path = std::env::var_os("PATH")?;
    std::env::split_paths(&path).map(|dir| dir.join(program)).find(|candidate| candidate.is_file())
}
