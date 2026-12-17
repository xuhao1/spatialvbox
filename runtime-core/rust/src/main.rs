//! Multi-call entry of the SpatialVBox runtime core.
//!
//! * `libspatialvbox_core.so daemon --root <dir> --native <dir> --data-dir <dir> [...]`
//!   runs the supervisor (started by the Android foreground service).
//! * invoked through the `bash` link sshd uses as the user's shell: session entry.
//! * `... ctl '<json>'` sends one request to the running daemon.

use std::path::{Path, PathBuf};
use svbox_core::{daemon, session};

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let invoked_as = args
        .first()
        .and_then(|arg0| Path::new(arg0.trim_start_matches('-')).file_name())
        .and_then(|name| name.to_str())
        .unwrap_or("")
        .to_string();
    let code = if invoked_as == "bash" || invoked_as == "sh" {
        session::run(&args)
    } else {
        match args.get(1).map(String::as_str) {
            Some("daemon") => run_daemon(&args[2..]),
            Some("ctl") => session::ctl(&args[2..]),
            // `export` needs the guest's package list, which only the running daemon can ask for.
            Some("migrate") if args.get(2).map(String::as_str) == Some("export") => {
                let out = args.iter().position(|arg| arg == "--out").and_then(|at| args.get(at + 1));
                let request = match out {
                    Some(out) => serde_json::json!({"op": "migrate_export", "out": out}),
                    None => serde_json::json!({"op": "migrate_export"}),
                };
                session::ctl(&[request.to_string()])
            }
            Some("migrate") => svbox_core::migrate::cli(&args[2..]),
            Some("vm-exec") => session::vm_exec(&args[2..]),
            Some("version") => {
                println!("spatialvbox-core {}", svbox_core::VERSION);
                0
            }
            _ => {
                eprintln!("usage: spatialvbox-core daemon --root DIR --native DIR --data-dir DIR [--ext-dir DIR] [--debug-socket NAME]");
                eprintln!("       spatialvbox-core ctl '<json request>'");
                eprintln!("       spatialvbox-core migrate export|inspect|plan|restore ...");
                2
            }
        }
    };
    std::process::exit(code);
}

fn run_daemon(args: &[String]) -> i32 {
    let mut values = std::collections::HashMap::new();
    let mut iter = args.iter();
    while let Some(flag) = iter.next() {
        match iter.next() {
            Some(value) if flag.starts_with("--") => {
                values.insert(flag.trim_start_matches("--").to_string(), value.clone());
            }
            _ => {
                eprintln!("unexpected argument '{flag}'");
                return 2;
            }
        }
    }
    let path = |name: &str| values.get(name).map(PathBuf::from);
    let (Some(root), Some(native), Some(data_dir)) = (path("root"), path("native"), path("data-dir")) else {
        eprintln!("--root, --native and --data-dir are required");
        return 2;
    };
    daemon::run(daemon::Options {
        root,
        native,
        data_dir,
        ext_dir: path("ext-dir"),
        debug_socket: values.get("debug-socket").cloned(),
    })
}
