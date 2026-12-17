//! Windows backend (Windows 11 on ARM): Win32 for the clipboard, the display mode, memory and
//! uptime. Built and linked for `aarch64-pc-windows-gnullvm`; see guest-agent/README.md for what
//! has and has not been run on a real Windows guest.

use crate::agent::Platform;
use crate::proto::Telemetry;
use std::process::Command;
use windows_sys::Win32::Foundation::{CloseHandle, GlobalFree, GENERIC_WRITE, HANDLE, INVALID_HANDLE_VALUE};
use windows_sys::Win32::Graphics::Gdi::{ChangeDisplaySettingsExW, EnumDisplaySettingsW, CDS_UPDATEREGISTRY, DEVMODEW, DISP_CHANGE_SUCCESSFUL, DM_DISPLAYFREQUENCY, DM_PELSHEIGHT, DM_PELSWIDTH, ENUM_CURRENT_SETTINGS};
use windows_sys::Win32::Storage::FileSystem::{CreateFileW, FlushFileBuffers, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING};
use windows_sys::Win32::System::DataExchange::{CloseClipboard, EmptyClipboard, GetClipboardData, OpenClipboard, SetClipboardData};
use windows_sys::Win32::System::Memory::{GlobalAlloc, GlobalLock, GlobalUnlock, GMEM_MOVEABLE};
use windows_sys::Win32::System::SystemInformation::{GetTickCount64, GlobalMemoryStatusEx, MEMORYSTATUSEX};

/// `CF_UNICODETEXT`: NUL-terminated UTF-16.
const CF_UNICODETEXT: u32 = 13;

pub struct WindowsPlatform;

impl WindowsPlatform {
    pub fn new() -> WindowsPlatform {
        WindowsPlatform
    }
}

impl Default for WindowsPlatform {
    fn default() -> Self {
        WindowsPlatform::new()
    }
}

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(std::iter::once(0)).collect()
}

/// Output of a console command, trimmed (`cmd /c ver`, `tasklist`).
fn command_output(program: &str, args: &[&str]) -> Option<String> {
    let output = Command::new(program).args(args).output().ok()?;
    output.status.success().then(|| String::from_utf8_lossy(&output.stdout).trim().to_string())
}

/// Opens the clipboard, retrying briefly: another program may hold it for a moment.
fn with_clipboard<T>(action: impl FnOnce() -> Result<T, String>) -> Result<T, String> {
    for _ in 0..10 {
        // SAFETY: a null owner window is allowed; the clipboard is closed below.
        if unsafe { OpenClipboard(std::ptr::null_mut()) } != 0 {
            let result = action();
            // SAFETY: closing the clipboard opened above.
            unsafe { CloseClipboard() };
            return result;
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    Err("the clipboard is held by another program".into())
}

impl Platform for WindowsPlatform {
    fn os(&self) -> &'static str {
        "windows"
    }

    fn telemetry(&self) -> Telemetry {
        // SAFETY: MEMORYSTATUSEX is plain old data; dwLength is set as the API requires.
        let (total, available) = unsafe {
            let mut status: MEMORYSTATUSEX = std::mem::zeroed();
            status.dwLength = std::mem::size_of::<MEMORYSTATUSEX>() as u32;
            if GlobalMemoryStatusEx(&mut status) != 0 {
                (status.ullTotalPhys / (1024 * 1024), status.ullAvailPhys / (1024 * 1024))
            } else {
                (0, 0)
            }
        };
        // `ver` prints e.g. "Microsoft Windows [Version 10.0.26100.2314]".
        let version = command_output("cmd", &["/c", "ver"]).unwrap_or_default();
        let kernel = version.split("Version ").nth(1).map(|rest| rest.trim_end_matches(']').to_string()).unwrap_or_default();
        Telemetry {
            os_name: if version.is_empty() { "Windows".into() } else { version },
            kernel,
            hostname: std::env::var("COMPUTERNAME").unwrap_or_default(),
            // SAFETY: GetTickCount64 has no preconditions.
            uptime_ms: unsafe { GetTickCount64() },
            ram_total_mb: total,
            ram_available_mb: available,
            cpus: std::thread::available_parallelism().map(|n| n.get() as u32).unwrap_or(0),
            load_1m: 0.0,
            hosting: "vm".into(),
            ..Telemetry::default()
        }
    }

    fn resize(&self, width: u32, height: u32, refresh_hz: u32, _scale_120: u32) -> Result<String, String> {
        // SAFETY: DEVMODEW is plain old data; dmSize is set as the API requires and the struct
        // lives across both calls.
        unsafe {
            let mut mode: DEVMODEW = std::mem::zeroed();
            mode.dmSize = std::mem::size_of::<DEVMODEW>() as u16;
            if EnumDisplaySettingsW(std::ptr::null(), ENUM_CURRENT_SETTINGS, &mut mode) == 0 {
                return Err("EnumDisplaySettingsW failed: no primary display".into());
            }
            mode.dmPelsWidth = width;
            mode.dmPelsHeight = height;
            mode.dmFields = DM_PELSWIDTH | DM_PELSHEIGHT;
            if refresh_hz > 0 {
                mode.dmDisplayFrequency = refresh_hz;
                mode.dmFields |= DM_DISPLAYFREQUENCY;
            }
            let result = ChangeDisplaySettingsExW(std::ptr::null(), &mode, std::ptr::null_mut(), CDS_UPDATEREGISTRY, std::ptr::null());
            if result == DISP_CHANGE_SUCCESSFUL {
                Ok(format!("ChangeDisplaySettingsExW {width}x{height}"))
            } else {
                Err(format!("ChangeDisplaySettingsExW returned {result} (the virtual monitor's EDID does not offer {width}x{height})"))
            }
        }
    }

    fn clipboard_get(&self) -> Option<String> {
        let text = with_clipboard(|| {
            // SAFETY: the clipboard is open; the handle stays valid while it is, and the locked
            // memory holds NUL-terminated UTF-16.
            unsafe {
                let handle = GetClipboardData(CF_UNICODETEXT);
                if handle.is_null() {
                    return Ok(String::new());
                }
                let pointer = GlobalLock(handle) as *const u16;
                if pointer.is_null() {
                    return Ok(String::new());
                }
                let mut len = 0usize;
                while *pointer.add(len) != 0 {
                    len += 1;
                }
                let text = String::from_utf16_lossy(std::slice::from_raw_parts(pointer, len));
                GlobalUnlock(handle);
                Ok(text)
            }
        });
        Some(text.unwrap_or_default())
    }

    fn clipboard_set(&self, text: &str) -> Result<(), String> {
        let data = wide(text);
        with_clipboard(|| {
            // SAFETY: the block is allocated movable as SetClipboardData requires, filled while
            // locked, and owned by the system once SetClipboardData succeeds.
            unsafe {
                EmptyClipboard();
                let handle = GlobalAlloc(GMEM_MOVEABLE, data.len() * 2);
                if handle.is_null() {
                    return Err("GlobalAlloc failed".into());
                }
                let pointer = GlobalLock(handle) as *mut u16;
                if pointer.is_null() {
                    GlobalFree(handle);
                    return Err("GlobalLock failed".into());
                }
                std::ptr::copy_nonoverlapping(data.as_ptr(), pointer, data.len());
                GlobalUnlock(handle);
                if SetClipboardData(CF_UNICODETEXT, handle).is_null() {
                    GlobalFree(handle);
                    return Err("SetClipboardData failed".into());
                }
                Ok(())
            }
        })
    }

    fn sync(&self) {
        // Flushing a volume needs its handle, which a service account can open. Best effort.
        let volume = wide("\\\\.\\C:");
        // SAFETY: `volume` is NUL terminated; the handle is closed after use.
        unsafe {
            let handle: HANDLE = CreateFileW(volume.as_ptr(), GENERIC_WRITE, FILE_SHARE_READ | FILE_SHARE_WRITE, std::ptr::null(), OPEN_EXISTING, 0, std::ptr::null_mut());
            if handle != INVALID_HANDLE_VALUE {
                FlushFileBuffers(handle);
                CloseHandle(handle);
            }
        }
    }

    fn process_running(&self, name: &str) -> Option<bool> {
        let image = if name.to_lowercase().ends_with(".exe") { name.to_string() } else { format!("{name}.exe") };
        let listing = command_output("tasklist", &["/FI", &format!("IMAGENAME eq {image}"), "/NH"])?;
        Some(listing.to_lowercase().contains(&image.to_lowercase()))
    }

    fn capabilities(&self) -> Vec<String> {
        vec!["platform:windows".into(), "clipboard:win32".into(), "resize:ChangeDisplaySettingsEx".into()]
    }
}
