//! `svbox-guest-agent`: the GuestAgent daemon and its small command-line tools.
//!
//! ```text
//! svbox-guest-agent serve --listen unix:/run/svbox/agent.sock [--listen tcp:0.0.0.0:7700] ...
//!                         [--stdio-lines] [--exec-token-file FILE] [--heartbeat-ms N]
//! svbox-guest-agent call <endpoint> '<json request>' [--timeout-ms N]
//! svbox-guest-agent telemetry
//! svbox-guest-agent tone <endpoint> [--hz 440] [--seconds 2] [--amplitude 0.2] [--rate 48000]
//! svbox-guest-agent play <endpoint> <file.wav>
//! svbox-guest-agent version
//! ```

use std::io::{BufRead, Write};
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::Duration;
use svbox_guest_agent::agent::{Agent, Client, AGENT_NAME, AGENT_VERSION};
use svbox_guest_agent::pcm::{self, StreamHeader};
use svbox_guest_agent::proto::Request;
use svbox_guest_agent::transport::Endpoint;
use svbox_guest_agent::platform;

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let code = match args.first().map(String::as_str) {
        Some("serve") => serve(&args[1..]),
        Some("call") => call(&args[1..]),
        Some("telemetry") => {
            let agent = Agent::new(platform::native(), None);
            println!("{}", serde_json::to_string_pretty(&agent.telemetry()).unwrap_or_default());
            0
        }
        Some("tone") => audio(&args[1..], false),
        Some("play") => audio(&args[1..], true),
        Some("version") => {
            println!("{AGENT_NAME} {AGENT_VERSION} ({} {})", std::env::consts::OS, std::env::consts::ARCH);
            0
        }
        _ => {
            eprintln!("usage: {AGENT_NAME} serve --listen <endpoint> [--stdio-lines] [--exec-token-file FILE] [--heartbeat-ms N]");
            eprintln!("       {AGENT_NAME} call <endpoint> '<json request>' [--timeout-ms N]");
            eprintln!("       {AGENT_NAME} telemetry | version");
            eprintln!("       {AGENT_NAME} tone <endpoint> [--hz 440] [--seconds 2] [--amplitude 0.2] [--rate 48000]");
            eprintln!("       {AGENT_NAME} play <endpoint> <file.wav>");
            eprintln!("endpoints: unix:<path>  tcp:<host>:<port>  vsock:<cid|any>:<port>  serial:<device>  stdio");
            2
        }
    };
    std::process::exit(code);
}

/// Value of `--name value`, if present.
fn option<'a>(args: &'a [String], name: &str) -> Option<&'a str> {
    args.iter().position(|arg| arg == name).and_then(|at| args.get(at + 1)).map(String::as_str)
}

fn options<'a>(args: &'a [String], name: &str) -> Vec<&'a str> {
    args.windows(2).filter(|pair| pair[0] == name).map(|pair| pair[1].as_str()).collect()
}

fn number<T: std::str::FromStr>(args: &[String], name: &str, default: T) -> T {
    option(args, name).and_then(|value| value.parse().ok()).unwrap_or(default)
}

fn serve(args: &[String]) -> i32 {
    let token = match option(args, "--exec-token-file") {
        Some(path) => match std::fs::read_to_string(path) {
            Ok(text) => Some(text.trim().to_string()),
            Err(error) => {
                eprintln!("{AGENT_NAME}: cannot read {path}: {error}");
                return 1;
            }
        },
        None => None,
    };
    let heartbeat = Duration::from_millis(number(args, "--heartbeat-ms", 5_000u64).max(100));
    let stdio_lines = args.iter().any(|arg| arg == "--stdio-lines");
    let agent = Arc::new(Agent::new(platform::native(), token));
    let mut serving = 0;
    for text in options(args, "--listen") {
        let endpoint = match Endpoint::parse(text) {
            Ok(endpoint) => endpoint,
            Err(error) => {
                eprintln!("{AGENT_NAME}: {error}");
                return 2;
            }
        };
        let server = agent.clone();
        if endpoint.accepts_connections() {
            match endpoint.listen() {
                Ok(listener) => {
                    eprintln!("{AGENT_NAME}: listening on {}", listener.describe());
                    std::thread::spawn(move || server.serve_listener(listener, heartbeat));
                    serving += 1;
                }
                // One unavailable transport (no vsock device, say) must not stop the others.
                Err(error) => eprintln!("{AGENT_NAME}: cannot listen on {text}: {error}"),
            }
        } else {
            match endpoint.connect(Duration::from_secs(5)) {
                Ok(stream) => {
                    eprintln!("{AGENT_NAME}: serving {text}");
                    // A serial port has no connections: when the host side is not attached a
                    // read ends at once (a virtio-serial port reports end of file), and the
                    // host may attach at any later time. Keep reopening it; stdin ends for good.
                    let reopen = matches!(endpoint, Endpoint::Serial(_));
                    std::thread::spawn(move || {
                        let mut stream = Some(stream);
                        loop {
                            if let Some(stream) = stream.take() {
                                server.serve(stream, heartbeat);
                            }
                            if !reopen || server.shutdown.load(Ordering::SeqCst) {
                                break;
                            }
                            std::thread::sleep(Duration::from_millis(300));
                            stream = endpoint.connect(Duration::from_secs(5)).ok();
                        }
                    });
                    serving += 1;
                }
                Err(error) => eprintln!("{AGENT_NAME}: cannot open {text}: {error}"),
            }
        }
    }
    if serving == 0 && !stdio_lines {
        eprintln!("{AGENT_NAME}: nothing to serve (see --listen)");
        return 1;
    }
    if stdio_lines {
        // The supervisor's pipe: closing it (the supervisor went away) stops the agent.
        return stdio_lines_loop(&agent);
    }
    while !agent.shutdown.load(Ordering::SeqCst) {
        std::thread::sleep(Duration::from_millis(200));
    }
    0
}

/// Line protocol on stdin / stdout for the process that started the agent: `ping <text>`,
/// `sync`, `quit`, or one JSON request per line answered by one JSON response per line.
fn stdio_lines_loop(agent: &Arc<Agent>) -> i32 {
    let stdout = std::io::stdout();
    let say = |line: &str| {
        let mut out = stdout.lock();
        let _ = writeln!(out, "{line}");
        let _ = out.flush();
    };
    say(&format!("ready {}", std::process::id()));
    for line in std::io::stdin().lock().lines() {
        let Ok(line) = line else { break };
        let line = line.trim_end();
        if let Some(rest) = line.strip_prefix("ping") {
            say(&format!("pong{rest}"));
        } else if line == "sync" {
            agent.handle(Request::PrepareSuspend { reason: "line".into() });
            say("synced");
        } else if line == "quit" {
            break;
        } else if line.starts_with('{') {
            let response = match serde_json::from_str::<Request>(line) {
                Ok(request) => serde_json::to_string(&agent.handle(request)),
                Err(error) => Ok(format!(r#"{{"type":"error","code":"bad_request","message":{}}}"#, serde_json::Value::String(error.to_string()))),
            };
            say(&response.unwrap_or_default());
        } else {
            say("error unknown request");
        }
        if agent.shutdown.load(Ordering::SeqCst) {
            break;
        }
    }
    0
}

fn call(args: &[String]) -> i32 {
    let (Some(endpoint), Some(payload)) = (args.first(), args.get(1)) else {
        eprintln!("usage: {AGENT_NAME} call <endpoint> '<json request>' [--timeout-ms N]");
        return 2;
    };
    let timeout = Duration::from_millis(number(args, "--timeout-ms", 10_000u64));
    let request: Request = match serde_json::from_str(payload) {
        Ok(request) => request,
        Err(error) => {
            eprintln!("invalid request: {error}");
            return 2;
        }
    };
    let result = Endpoint::parse(endpoint)
        .and_then(|endpoint| endpoint.connect(timeout).map_err(|e| format!("cannot connect to {endpoint:?}: {e}")))
        .and_then(|stream| Client::new(stream).call(&request, timeout));
    match result {
        Ok(response) => {
            println!("{}", serde_json::to_string_pretty(&response).unwrap_or_default());
            0
        }
        Err(error) => {
            eprintln!("{error}");
            1
        }
    }
}

fn audio(args: &[String], from_file: bool) -> i32 {
    let Some(endpoint) = args.first() else {
        eprintln!("usage: {AGENT_NAME} tone|play <endpoint> ...");
        return 2;
    };
    let file;
    let (header, samples): (StreamHeader, std::borrow::Cow<[u8]>) = if from_file {
        let Some(path) = args.get(1) else {
            eprintln!("usage: {AGENT_NAME} play <endpoint> <file.wav>");
            return 2;
        };
        file = match std::fs::read(path) {
            Ok(file) => file,
            Err(error) => {
                eprintln!("{path}: {error}");
                return 1;
            }
        };
        match pcm::parse_wav(&file) {
            Ok((header, data)) => (header, data.into()),
            Err(error) => {
                eprintln!("{path}: {error}");
                return 1;
            }
        }
    } else {
        let header = StreamHeader::new(number(args, "--rate", 48_000u32), number(args, "--channels", 2u8));
        if let Err(error) = StreamHeader::parse(&header.encode()) {
            eprintln!("{error}");
            return 2;
        }
        (header, pcm::tone(header, number(args, "--hz", 440.0f32), number(args, "--seconds", 2.0f32).clamp(0.05, 600.0), number(args, "--amplitude", 0.2f32)).into())
    };
    let stream = Endpoint::parse(endpoint).and_then(|endpoint| endpoint.connect(Duration::from_secs(5)).map_err(|e| format!("cannot connect to {endpoint:?}: {e}")));
    let mut stream = match stream {
        Ok(stream) => stream,
        Err(error) => {
            eprintln!("{error}");
            return 1;
        }
    };
    let frames = samples.len() / (header.channels as usize * 2);
    match pcm::play(&mut stream, header, &samples) {
        Ok(took_ms) => {
            // The header announced the stream's length: the host reports what it played once
            // it has received that many frames, then closes.
            let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
            let report = pcm::read_report(&mut stream);
            println!(
                "{}",
                serde_json::json!({"sent_frames": frames, "rate": header.rate, "channels": header.channels, "sent_ms": took_ms, "host": serde_json::from_str::<serde_json::Value>(&report).unwrap_or(serde_json::Value::String(report))})
            );
            0
        }
        Err(error) => {
            eprintln!("audio stream failed: {error}");
            1
        }
    }
}
