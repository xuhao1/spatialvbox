//! Minimal logging: stderr (which the Kotlin service forwards to logcat) plus an optional file.

use std::fmt::Arguments;
use std::fs::{File, OpenOptions};
use std::io::Write;
use std::path::Path;
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};

static FILE: Mutex<Option<File>> = Mutex::new(None);
const MAX_LOG_BYTES: u64 = 1024 * 1024;

pub fn now_ms() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0)
}

/// Appends to `path`, starting over when the previous log grew past 1 MiB.
pub fn open_file(path: &Path) {
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let truncate = std::fs::metadata(path).map(|meta| meta.len() > MAX_LOG_BYTES).unwrap_or(false);
    if let Ok(file) = OpenOptions::new().create(true).append(!truncate).write(true).truncate(truncate).open(path) {
        *FILE.lock().unwrap() = Some(file);
    }
}

pub fn write(args: Arguments<'_>) {
    let now = now_ms();
    let line = format!("{}.{:03} {}\n", now / 1000, now % 1000, args);
    let _ = std::io::stderr().write_all(line.as_bytes());
    if let Some(file) = FILE.lock().unwrap().as_mut() {
        let _ = file.write_all(line.as_bytes());
    }
}
