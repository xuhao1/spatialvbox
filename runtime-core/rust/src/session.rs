//! Session entry: the program sshd starts as the app user's shell.
//!
//! sshd runs `<shell> -c <command>` for remote commands and subsystems and `-<shell>` for an
//! interactive login. This entry reports the request to the daemon, receives the command to run
//! (a shell inside the guest, the SFTP server, or the L0 rescue shell) and `exec`s it, so the
//! session process keeps the pid the daemon recorded. If the daemon cannot be reached the entry
//! still gives a rescue shell: SSH must stay usable when everything else is broken.

use crate::backend::CommandSpec;
use serde_json::{json, Value};
use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::UnixStream;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

/// Sends one request to the daemon's private control socket and returns its `result`.
pub fn request(root: &Path, request: &Value) -> Result<Value, String> {
    request_within(root, request, Duration::from_secs(20))
}

/// Same, for operations that take as long as the data they move (a migration export).
pub fn request_within(root: &Path, request: &Value, limit: Duration) -> Result<Value, String> {
    let socket = root.join("run/core.sock");
    let mut stream = UnixStream::connect(&socket).map_err(|e| format!("cannot reach the core at {}: {e}", socket.display()))?;
    let _ = stream.set_read_timeout(Some(limit));
    stream.write_all(format!("{request}\n").as_bytes()).map_err(|e| e.to_string())?;
    let mut line = String::new();
    BufReader::new(&stream).read_line(&mut line).map_err(|e| e.to_string())?;
    let response: Value = serde_json::from_str(&line).map_err(|e| format!("bad response from the core: {e}"))?;
    if response["ok"].as_bool() == Some(true) {
        Ok(response["result"].clone())
    } else {
        Err(response["error"].as_str().unwrap_or("request failed").to_string())
    }
}

fn exec(spec: &CommandSpec) -> std::io::Error {
    let mut command = Command::new(&spec.program);
    if let Some(arg0) = &spec.arg0 {
        command.arg0(arg0);
    }
    command.args(&spec.args).env_clear().envs(&spec.env);
    if let Some(cwd) = spec.cwd.as_deref().filter(|cwd| Path::new(cwd).is_dir()) {
        command.current_dir(cwd);
    }
    command.exec()
}

/// Rescue shell built without the daemon, from nothing but this binary's own location.
fn standalone_rescue(root: Option<&Path>, command: Option<&str>) -> std::io::Error {
    let native = std::env::current_exe().ok().and_then(|exe| exe.parent().map(Path::to_path_buf)).unwrap_or_else(|| PathBuf::from("/system/bin"));
    let busybox = native.join("libbusybox.so");
    let mut path = String::from("/system/bin");
    if let Some(root) = root {
        path = format!("{}:{path}", root.join("rescue/bin").display());
    }
    let mut cmd = if busybox.exists() { Command::new(&busybox) } else { Command::new("/system/bin/sh") };
    cmd.arg0(if command.is_some() { "sh" } else { "-sh" });
    if let Some(command) = command {
        cmd.args(["-c", command]);
    }
    cmd.env_clear()
        .env("PATH", path)
        .env("LD_LIBRARY_PATH", &native)
        .env("HOME", root.map(|root| root.join("rescue/home")).unwrap_or_else(|| PathBuf::from("/")))
        .env("TERM", std::env::var("TERM").unwrap_or_else(|_| "xterm-256color".into()))
        .env("PS1", "rescue:\\w\\$ ");
    cmd.exec()
}

/// Entry point when invoked as the login shell. Only returns (with an exit code) on failure.
pub fn run(args: &[String]) -> i32 {
    let command = match args.get(1).map(String::as_str) {
        Some("-c") => args.get(2).cloned(),
        _ => None,
    };
    let root = std::env::var_os("SVBOX_ROOT").map(PathBuf::from);
    let var = |name: &str| std::env::var(name).ok().filter(|value| !value.is_empty());
    let Some(root) = root else {
        eprintln!("spatialvbox: SVBOX_ROOT is not set; starting the rescue shell");
        let error = standalone_rescue(None, command.as_deref());
        eprintln!("spatialvbox: cannot start a shell: {error}");
        return 127;
    };
    let open = json!({
        "op": "session_open",
        "pid": std::process::id(),
        "mode": var("SVBOX_MODE").unwrap_or_else(|| "dev".into()),
        "command": command,
        "connection": var("SSH_CONNECTION").unwrap_or_default(),
        "tty": var("SSH_TTY"),
        "term": var("TERM"),
    });
    let plan = match request(&root, &open) {
        Ok(plan) => plan,
        Err(error) => {
            eprintln!("spatialvbox: {error}; starting the rescue shell");
            let error = standalone_rescue(Some(&root), command.as_deref());
            eprintln!("spatialvbox: cannot start a shell: {error}");
            return 127;
        }
    };
    if let Some(banner) = plan["banner"].as_str() {
        eprintln!("{banner}");
    }
    let spec: CommandSpec = match serde_json::from_value(plan["command"].clone()) {
        Ok(spec) => spec,
        Err(error) => {
            eprintln!("spatialvbox: invalid session plan: {error}");
            return 126;
        }
    };
    let error = exec(&spec);
    eprintln!("spatialvbox: cannot execute {}: {error}", spec.program);
    126
}

/// `spatialvbox-core ctl '<json request>'`: talk to the running daemon from a rescue shell.
pub fn ctl(args: &[String]) -> i32 {
    let Some(root) = std::env::var_os("SVBOX_ROOT").map(PathBuf::from) else {
        eprintln!("SVBOX_ROOT is not set");
        return 2;
    };
    let Some(payload) = args.first() else {
        eprintln!("usage: ctl '{{\"op\":\"snapshot\"}}'");
        return 2;
    };
    let payload: Value = match serde_json::from_str(payload) {
        Ok(value) => value,
        Err(error) => {
            eprintln!("invalid JSON: {error}");
            return 2;
        }
    };
    match request_within(&root, &payload, Duration::from_secs(1_800)) {
        Ok(result) => {
            println!("{}", serde_json::to_string_pretty(&result).unwrap_or_default());
            0
        }
        Err(error) => {
            eprintln!("{error}");
            1
        }
    }
}

/// `spatialvbox-core vm-exec --agent HOST:PORT --token-file FILE [--cwd DIR] [--env K=V]... -- ARGV`:
/// runs a program inside a virtual machine through its GuestAgent and mirrors its output and
/// exit code. This is what `QemuTcgBackend::guest_command` resolves to.
pub fn vm_exec(args: &[String]) -> i32 {
    use svbox_guest_agent::agent::Client;
    use svbox_guest_agent::proto::{Request, Response};
    use svbox_guest_agent::transport::Endpoint;
    let split = args.iter().position(|arg| arg == "--").unwrap_or(args.len());
    let (options, argv) = (&args[..split], args.get(split + 1..).unwrap_or(&[]));
    let option = |name: &str| options.iter().position(|arg| arg == name).and_then(|at| options.get(at + 1)).cloned();
    let (Some(agent), false) = (option("--agent"), argv.is_empty()) else {
        eprintln!("usage: vm-exec --agent HOST:PORT [--token-file FILE] [--cwd DIR] [--env K=V]... -- program [args]");
        return 2;
    };
    let token = option("--token-file").and_then(|path| std::fs::read_to_string(path).ok()).map(|text| text.trim().to_string()).unwrap_or_default();
    let env: Vec<(String, String)> = options.windows(2).filter(|pair| pair[0] == "--env").filter_map(|pair| pair[1].split_once('=')).map(|(key, value)| (key.to_string(), value.to_string())).collect();
    let timeout_ms: u64 = option("--timeout-ms").and_then(|value| value.parse().ok()).unwrap_or(600_000);
    let request = Request::Exec { argv: argv.to_vec(), env, cwd: option("--cwd"), timeout_ms, token };
    let result = Endpoint::Tcp(agent.clone())
        .connect(Duration::from_secs(5))
        .map_err(|e| format!("cannot reach the guest agent at {agent}: {e}"))
        .and_then(|stream| Client::new(stream).call(&request, Duration::from_millis(timeout_ms + 5_000)));
    match result {
        Ok(Response::Exec { exit, stdout, stderr, timed_out }) => {
            print!("{stdout}");
            eprint!("{stderr}");
            if timed_out {
                eprintln!("vm-exec: timed out");
            }
            exit.unwrap_or(124)
        }
        Ok(Response::Error { code, message }) => {
            eprintln!("vm-exec: {code}: {message}");
            126
        }
        Ok(other) => {
            eprintln!("vm-exec: unexpected answer {other:?}");
            126
        }
        Err(error) => {
            eprintln!("vm-exec: {error}");
            127
        }
    }
}
