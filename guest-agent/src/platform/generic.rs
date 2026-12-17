//! Fallback backend for hosts that are neither Linux nor Windows (development machines).
//! It reports what the standard library knows and keeps the clipboard inside the agent.

use crate::agent::Platform;
use crate::proto::Telemetry;

pub struct GenericPlatform;

impl GenericPlatform {
    pub fn new() -> GenericPlatform {
        GenericPlatform
    }
}

impl Default for GenericPlatform {
    fn default() -> Self {
        GenericPlatform::new()
    }
}

impl Platform for GenericPlatform {
    fn os(&self) -> &'static str {
        std::env::consts::OS
    }
    fn telemetry(&self) -> Telemetry {
        Telemetry {
            os_name: std::env::consts::OS.to_string(),
            cpus: std::thread::available_parallelism().map(|n| n.get() as u32).unwrap_or(0),
            hosting: "unknown".into(),
            ..Telemetry::default()
        }
    }
    fn resize(&self, _width: u32, _height: u32, _refresh_hz: u32, _scale_120: u32) -> Result<String, String> {
        Err("display control is not implemented for this operating system".into())
    }
    fn clipboard_get(&self) -> Option<String> {
        None
    }
    fn clipboard_set(&self, _text: &str) -> Result<(), String> {
        Err("no system clipboard backend".into())
    }
    fn sync(&self) {}
    fn process_running(&self, _name: &str) -> Option<bool> {
        None
    }
    fn capabilities(&self) -> Vec<String> {
        vec!["platform:generic".into()]
    }
}
