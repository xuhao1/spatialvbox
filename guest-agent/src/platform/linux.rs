//! Linux backend: `/proc`, `uname`, and the display / clipboard helpers a desktop guest has.

use super::which;
use crate::agent::Platform;
use crate::proto::Telemetry;
use std::io::Write;
use std::process::{Command, Stdio};

pub struct LinuxPlatform;

impl LinuxPlatform {
    pub fn new() -> LinuxPlatform {
        LinuxPlatform
    }
}

impl Default for LinuxPlatform {
    fn default() -> Self {
        LinuxPlatform::new()
    }
}

fn read(path: &str) -> String {
    std::fs::read_to_string(path).unwrap_or_default()
}

/// `PRETTY_NAME` of an os-release file.
pub fn pretty_name(os_release: &str) -> Option<String> {
    os_release.lines().find_map(|line| line.strip_prefix("PRETTY_NAME=")).map(|value| value.trim().trim_matches('"').to_string())
}

/// A `/proc/meminfo` field in MiB.
pub fn meminfo_mb(meminfo: &str, field: &str) -> u64 {
    meminfo
        .lines()
        .find_map(|line| line.strip_prefix(field)?.strip_prefix(':'))
        .and_then(|rest| rest.split_whitespace().next()?.parse::<u64>().ok())
        .map(|kb| kb / 1024)
        .unwrap_or(0)
}

/// Milliseconds from the first field of `/proc/uptime`.
pub fn uptime_ms(uptime: &str) -> u64 {
    uptime.split_whitespace().next().and_then(|seconds| seconds.parse::<f64>().ok()).map(|seconds| (seconds * 1000.0) as u64).unwrap_or(0)
}

/// `TracerPid` of a `/proc/<pid>/status` text.
pub fn tracer_pid(status: &str) -> u32 {
    status.lines().find_map(|line| line.strip_prefix("TracerPid:")).and_then(|value| value.trim().parse().ok()).unwrap_or(0)
}

/// How this guest is hosted, from what it can observe about itself.
fn hosting() -> String {
    // Under proot every guest process is ptraced by the proot binary.
    let tracer = tracer_pid(&read("/proc/self/status"));
    if tracer != 0 {
        let comm = read(&format!("/proc/{tracer}/comm"));
        let cmdline = read(&format!("/proc/{tracer}/cmdline"));
        if comm.contains("proot") || cmdline.contains("proot") {
            return "proot".into();
        }
    }
    let dmi = format!("{}{}", read("/sys/class/dmi/id/sys_vendor"), read("/sys/class/dmi/id/product_name")).to_lowercase();
    let hypervisor = std::path::Path::new("/sys/firmware/devicetree/base/hypervisor").exists() || std::path::Path::new("/sys/hypervisor/type").exists();
    if hypervisor || ["qemu", "kvm", "virtual", "crosvm", "gunyah"].iter().any(|mark| dmi.contains(mark)) {
        return "vm".into();
    }
    if read("/proc/cpuinfo").to_lowercase().contains("hypervisor") {
        return "vm".into();
    }
    "unknown".into()
}

fn uname() -> (String, String) {
    // SAFETY: utsname is plain old data and uname() fills it with NUL-terminated strings.
    unsafe {
        let mut name: libc::utsname = std::mem::zeroed();
        if libc::uname(&mut name) != 0 {
            return (String::new(), String::new());
        }
        let text = |field: &[libc::c_char]| std::ffi::CStr::from_ptr(field.as_ptr()).to_string_lossy().into_owned();
        (text(&name.release), text(&name.nodename))
    }
}

/// Runs a helper with optional stdin and returns its stdout when it succeeds.
fn run(program: &str, args: &[&str], input: Option<&str>) -> Result<String, String> {
    let mut child = Command::new(program)
        .args(args)
        .stdin(if input.is_some() { Stdio::piped() } else { Stdio::null() })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("{program}: {e}"))?;
    if let (Some(input), Some(mut stdin)) = (input, child.stdin.take()) {
        let _ = stdin.write_all(input.as_bytes());
    }
    let output = child.wait_with_output().map_err(|e| e.to_string())?;
    if output.status.success() {
        Ok(String::from_utf8_lossy(&output.stdout).into_owned())
    } else {
        Err(format!("{program} exited with {}: {}", output.status, String::from_utf8_lossy(&output.stderr).trim()))
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum ClipboardTool {
    WlClipboard,
    Xclip,
    Xsel,
}

fn clipboard_tool() -> Option<ClipboardTool> {
    let wayland = std::env::var_os("WAYLAND_DISPLAY").is_some();
    let x11 = std::env::var_os("DISPLAY").is_some();
    if wayland && which("wl-paste").is_some() && which("wl-copy").is_some() {
        Some(ClipboardTool::WlClipboard)
    } else if x11 && which("xclip").is_some() {
        Some(ClipboardTool::Xclip)
    } else if x11 && which("xsel").is_some() {
        Some(ClipboardTool::Xsel)
    } else {
        None
    }
}

impl Platform for LinuxPlatform {
    fn os(&self) -> &'static str {
        "linux"
    }

    fn telemetry(&self) -> Telemetry {
        let meminfo = read("/proc/meminfo");
        let (kernel, hostname) = uname();
        let os_release = { let text = read("/etc/os-release"); if text.is_empty() { read("/usr/lib/os-release") } else { text } };
        Telemetry {
            os_name: pretty_name(&os_release).unwrap_or_else(|| "Linux".into()),
            kernel,
            hostname,
            uptime_ms: uptime_ms(&read("/proc/uptime")),
            ram_total_mb: meminfo_mb(&meminfo, "MemTotal"),
            ram_available_mb: meminfo_mb(&meminfo, "MemAvailable"),
            cpus: std::thread::available_parallelism().map(|n| n.get() as u32).unwrap_or(0),
            load_1m: read("/proc/loadavg").split_whitespace().next().and_then(|v| v.parse().ok()).unwrap_or(0.0),
            hosting: hosting(),
            ..Telemetry::default()
        }
    }

    fn resize(&self, width: u32, height: u32, refresh_hz: u32, _scale_120: u32) -> Result<String, String> {
        let size = format!("{width}x{height}");
        if std::env::var_os("DISPLAY").is_some() && which("xrandr").is_some() {
            let mut args = vec!["-s", size.as_str()];
            let rate = refresh_hz.to_string();
            if refresh_hz > 0 {
                args.extend(["-r", rate.as_str()]);
            }
            return run("xrandr", &args, None).map(|_| format!("xrandr -s {size}"));
        }
        if std::env::var_os("WAYLAND_DISPLAY").is_some() && which("wlr-randr").is_some() {
            let outputs = run("wlr-randr", &[], None)?;
            let output = outputs.lines().find(|line| !line.starts_with(' ') && !line.is_empty()).and_then(|line| line.split_whitespace().next()).ok_or("wlr-randr lists no output")?.to_string();
            return run("wlr-randr", &["--output", &output, "--custom-mode", &size], None).map(|_| format!("wlr-randr {output} {size}"));
        }
        Err("no display server reachable from the agent (DISPLAY / WAYLAND_DISPLAY unset or no xrandr / wlr-randr); under proot the host display core switches modes itself".into())
    }

    fn clipboard_get(&self) -> Option<String> {
        match clipboard_tool()? {
            ClipboardTool::WlClipboard => Some(run("wl-paste", &["--no-newline", "--type", "text/plain"], None).unwrap_or_default()),
            ClipboardTool::Xclip => Some(run("xclip", &["-selection", "clipboard", "-o"], None).unwrap_or_default()),
            ClipboardTool::Xsel => Some(run("xsel", &["--clipboard", "--output"], None).unwrap_or_default()),
        }
    }

    fn clipboard_set(&self, text: &str) -> Result<(), String> {
        match clipboard_tool().ok_or("no clipboard helper (wl-clipboard, xclip or xsel) for the running display server")? {
            ClipboardTool::WlClipboard => run("wl-copy", &["--type", "text/plain"], Some(text)).map(|_| ()),
            ClipboardTool::Xclip => run("xclip", &["-selection", "clipboard", "-i"], Some(text)).map(|_| ()),
            ClipboardTool::Xsel => run("xsel", &["--clipboard", "--input"], Some(text)).map(|_| ()),
        }
    }

    fn sync(&self) {
        // SAFETY: sync has no preconditions.
        unsafe { libc::sync() };
    }

    fn process_running(&self, name: &str) -> Option<bool> {
        let entries = std::fs::read_dir("/proc").ok()?;
        Some(entries.flatten().any(|entry| {
            entry.file_name().to_str().map(|pid| pid.bytes().all(|b| b.is_ascii_digit())).unwrap_or(false) && read(&format!("{}/comm", entry.path().display())).trim() == name
        }))
    }

    fn capabilities(&self) -> Vec<String> {
        let mut capabilities = vec!["platform:linux".to_string()];
        match clipboard_tool() {
            Some(ClipboardTool::WlClipboard) => capabilities.push("clipboard:wl-clipboard".into()),
            Some(ClipboardTool::Xclip) => capabilities.push("clipboard:xclip".into()),
            Some(ClipboardTool::Xsel) => capabilities.push("clipboard:xsel".into()),
            None => capabilities.push("clipboard:agent-store".into()),
        }
        if which("xrandr").is_some() {
            capabilities.push("resize:xrandr".into());
        }
        capabilities.push("transport:vsock".into());
        capabilities
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn proc_files_are_parsed() {
        let os_release = "NAME=\"Ubuntu\"\nPRETTY_NAME=\"Ubuntu 24.04.5 LTS\"\nID=ubuntu\n";
        assert_eq!(pretty_name(os_release).as_deref(), Some("Ubuntu 24.04.5 LTS"));
        assert_eq!(pretty_name("PRETTY_NAME=Alpine Linux v3.21\n").as_deref(), Some("Alpine Linux v3.21"));
        assert_eq!(pretty_name("ID=x\n"), None);
        let meminfo = "MemTotal:       15771540 kB\nMemFree:          412345 kB\nMemAvailable:    3145728 kB\n";
        assert_eq!(meminfo_mb(meminfo, "MemTotal"), 15401);
        assert_eq!(meminfo_mb(meminfo, "MemAvailable"), 3072);
        assert_eq!(meminfo_mb(meminfo, "SwapTotal"), 0);
        assert_eq!(uptime_ms("12345.67 99999.00\n"), 12_345_670);
        assert_eq!(uptime_ms(""), 0);
        assert_eq!(tracer_pid("Name:\tsh\nTracerPid:\t4321\nUid:\t0\n"), 4321);
        assert_eq!(tracer_pid("Name:\tsh\n"), 0);
    }

    #[test]
    fn telemetry_of_the_running_system_is_plausible() {
        let telemetry = LinuxPlatform::new().telemetry();
        assert!(telemetry.uptime_ms > 0);
        assert!(telemetry.ram_total_mb > 0 && telemetry.ram_available_mb <= telemetry.ram_total_mb);
        assert!(telemetry.cpus > 0);
        assert!(!telemetry.kernel.is_empty());
        assert_eq!(LinuxPlatform::new().process_running("definitely-not-a-process"), Some(false));
    }
}
