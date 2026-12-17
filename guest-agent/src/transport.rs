//! Transports of the GuestAgent protocol.
//!
//! The protocol is a byte stream of frames, so any reliable stream carries it. Which one is used
//! depends on how the guest is hosted, not on the guest operating system:
//!
//! | Endpoint            | Used by                                                        |
//! | :------------------ | :------------------------------------------------------------- |
//! | `unix:<path>`       | the proot guest (a socket in the private display directory)    |
//! | `tcp:<host>:<port>` | QEMU guests behind user-mode networking; Windows guests        |
//! | `vsock:<cid>:<port>`| AVF and other VMMs with a vsock device (Linux guests)          |
//! | `serial:<path>`     | a virtio-serial / UART device (`/dev/hvc1`, `COM3`), no network |
//! | `stdio`             | a pipe to the process that started the agent                   |

use std::io::{self, Read, Write};
use std::net::{TcpListener, TcpStream, ToSocketAddrs};
use std::time::Duration;

/// A connected, bidirectional byte stream.
pub trait Stream: Read + Write + Send {
    /// A second handle on the same stream, so one thread can read while another writes.
    fn try_clone_stream(&self) -> io::Result<Box<dyn Stream>>;
    fn set_read_timeout(&self, timeout: Option<Duration>) -> io::Result<()>;
    fn peer(&self) -> String;
    /// Unblocks a reader on another handle.
    fn shutdown(&self);
}

pub trait Listener: Send {
    fn accept(&self) -> io::Result<Box<dyn Stream>>;
    fn describe(&self) -> String;
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Endpoint {
    Tcp(String),
    Unix(String),
    Vsock { cid: u32, port: u32 },
    Serial(String),
    Stdio,
}

impl Endpoint {
    /// Parses `tcp:127.0.0.1:7700`, `unix:/run/svbox/agent.sock`, `vsock:2:7700`, `serial:COM3`,
    /// `stdio`.
    pub fn parse(text: &str) -> Result<Endpoint, String> {
        let (scheme, rest) = text.split_once(':').unwrap_or((text, ""));
        match scheme {
            "stdio" if rest.is_empty() => Ok(Endpoint::Stdio),
            "tcp" if rest.contains(':') => Ok(Endpoint::Tcp(rest.to_string())),
            "unix" if !rest.is_empty() => Ok(Endpoint::Unix(rest.to_string())),
            "serial" if !rest.is_empty() => Ok(Endpoint::Serial(rest.to_string())),
            "vsock" => {
                let (cid, port) = rest.split_once(':').ok_or("vsock endpoint is vsock:<cid>:<port>")?;
                let cid = if cid == "any" { u32::MAX } else { cid.parse().map_err(|_| "vsock cid is not a number".to_string())? };
                Ok(Endpoint::Vsock { cid, port: port.parse().map_err(|_| "vsock port is not a number".to_string())? })
            }
            _ => Err(format!("unknown endpoint '{text}' (tcp:<host>:<port>, unix:<path>, vsock:<cid>:<port>, serial:<path>, stdio)")),
        }
    }

    /// Whether clients connect to this endpoint (as opposed to one fixed peer).
    pub fn accepts_connections(&self) -> bool {
        matches!(self, Endpoint::Tcp(_) | Endpoint::Unix(_) | Endpoint::Vsock { .. })
    }

    pub fn connect(&self, timeout: Duration) -> io::Result<Box<dyn Stream>> {
        match self {
            Endpoint::Tcp(address) => {
                let mut last = io::Error::new(io::ErrorKind::InvalidInput, "address did not resolve");
                for candidate in address.to_socket_addrs()? {
                    match TcpStream::connect_timeout(&candidate, timeout) {
                        Ok(stream) => {
                            let _ = stream.set_nodelay(true);
                            return Ok(Box::new(stream));
                        }
                        Err(error) => last = error,
                    }
                }
                Err(last)
            }
            Endpoint::Unix(path) => unix::connect(path),
            Endpoint::Vsock { cid, port } => vsock::connect(*cid, *port),
            Endpoint::Serial(path) => serial(path),
            Endpoint::Stdio => Ok(Box::new(StdioStream)),
        }
    }

    pub fn listen(&self) -> io::Result<Box<dyn Listener>> {
        match self {
            Endpoint::Tcp(address) => Ok(Box::new(TcpListener::bind(address.as_str())?)),
            Endpoint::Unix(path) => unix::listen(path),
            Endpoint::Vsock { cid, port } => vsock::listen(*cid, *port),
            Endpoint::Serial(_) | Endpoint::Stdio => Err(io::Error::new(io::ErrorKind::Unsupported, "this endpoint is a single stream")),
        }
    }
}

// ---- TCP -----------------------------------------------------------------------------------------------

impl Stream for TcpStream {
    fn try_clone_stream(&self) -> io::Result<Box<dyn Stream>> {
        Ok(Box::new(self.try_clone()?))
    }
    fn set_read_timeout(&self, timeout: Option<Duration>) -> io::Result<()> {
        TcpStream::set_read_timeout(self, timeout)
    }
    fn peer(&self) -> String {
        self.peer_addr().map(|addr| format!("tcp:{addr}")).unwrap_or_else(|_| "tcp:?".into())
    }
    fn shutdown(&self) {
        let _ = TcpStream::shutdown(self, std::net::Shutdown::Both);
    }
}

impl Listener for TcpListener {
    fn accept(&self) -> io::Result<Box<dyn Stream>> {
        let (stream, _) = TcpListener::accept(self)?;
        let _ = stream.set_nodelay(true);
        Ok(Box::new(stream))
    }
    fn describe(&self) -> String {
        self.local_addr().map(|addr| format!("tcp:{addr}")).unwrap_or_else(|_| "tcp:?".into())
    }
}

// ---- stdio and serial ----------------------------------------------------------------------------------

/// The process's own stdin / stdout as one stream.
pub struct StdioStream;

impl Read for StdioStream {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        io::stdin().lock().read(buffer)
    }
}

impl Write for StdioStream {
    fn write(&mut self, buffer: &[u8]) -> io::Result<usize> {
        io::stdout().lock().write(buffer)
    }
    fn flush(&mut self) -> io::Result<()> {
        io::stdout().lock().flush()
    }
}

impl Stream for StdioStream {
    fn try_clone_stream(&self) -> io::Result<Box<dyn Stream>> {
        Ok(Box::new(StdioStream))
    }
    fn set_read_timeout(&self, _timeout: Option<Duration>) -> io::Result<()> {
        Ok(())
    }
    fn peer(&self) -> String {
        "stdio".into()
    }
    fn shutdown(&self) {}
}

/// A character device opened for reading and writing (UART, virtio-serial port, COM port).
struct SerialStream {
    file: std::fs::File,
    path: String,
}

fn serial(path: &str) -> io::Result<Box<dyn Stream>> {
    let file = std::fs::OpenOptions::new().read(true).write(true).open(path)?;
    Ok(Box::new(SerialStream { file, path: path.to_string() }))
}

impl Read for SerialStream {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        self.file.read(buffer)
    }
}

impl Write for SerialStream {
    fn write(&mut self, buffer: &[u8]) -> io::Result<usize> {
        self.file.write(buffer)
    }
    fn flush(&mut self) -> io::Result<()> {
        self.file.flush()
    }
}

impl Stream for SerialStream {
    fn try_clone_stream(&self) -> io::Result<Box<dyn Stream>> {
        Ok(Box::new(SerialStream { file: self.file.try_clone()?, path: self.path.clone() }))
    }
    fn set_read_timeout(&self, _timeout: Option<Duration>) -> io::Result<()> {
        Ok(())
    }
    fn peer(&self) -> String {
        format!("serial:{}", self.path)
    }
    fn shutdown(&self) {}
}

// ---- Unix domain sockets -------------------------------------------------------------------------------

#[cfg(unix)]
mod unix {
    use super::{Listener, Stream};
    use std::io;
    use std::os::unix::fs::PermissionsExt;
    use std::os::unix::net::{UnixListener, UnixStream};
    use std::time::Duration;

    impl Stream for UnixStream {
        fn try_clone_stream(&self) -> io::Result<Box<dyn Stream>> {
            Ok(Box::new(self.try_clone()?))
        }
        fn set_read_timeout(&self, timeout: Option<Duration>) -> io::Result<()> {
            UnixStream::set_read_timeout(self, timeout)
        }
        fn peer(&self) -> String {
            "unix".into()
        }
        fn shutdown(&self) {
            let _ = UnixStream::shutdown(self, std::net::Shutdown::Both);
        }
    }

    struct Bound {
        listener: UnixListener,
        path: String,
    }

    impl Listener for Bound {
        fn accept(&self) -> io::Result<Box<dyn Stream>> {
            Ok(Box::new(self.listener.accept()?.0))
        }
        fn describe(&self) -> String {
            format!("unix:{}", self.path)
        }
    }

    impl Drop for Bound {
        fn drop(&mut self) {
            let _ = std::fs::remove_file(&self.path);
        }
    }

    pub fn connect(path: &str) -> io::Result<Box<dyn Stream>> {
        Ok(Box::new(UnixStream::connect(path)?))
    }

    pub fn listen(path: &str) -> io::Result<Box<dyn Listener>> {
        // A socket left by a previous agent would make bind() fail.
        let _ = std::fs::remove_file(path);
        let listener = UnixListener::bind(path)?;
        // Only the owner may connect; the directory around it is private as well.
        let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600));
        Ok(Box::new(Bound { listener, path: path.to_string() }))
    }
}

#[cfg(not(unix))]
mod unix {
    use super::{Listener, Stream};
    use std::io;

    fn unsupported<T>() -> io::Result<T> {
        Err(io::Error::new(io::ErrorKind::Unsupported, "Unix domain sockets are not used on this platform; use tcp: or serial:"))
    }
    pub fn connect(_path: &str) -> io::Result<Box<dyn Stream>> {
        unsupported()
    }
    pub fn listen(_path: &str) -> io::Result<Box<dyn Listener>> {
        unsupported()
    }
}

// ---- vsock -----------------------------------------------------------------------------------------------

#[cfg(any(target_os = "linux", target_os = "android"))]
mod vsock {
    use super::{Listener, Stream};
    use std::fs::File;
    use std::io::{self, Read, Write};
    use std::os::unix::io::{AsRawFd, FromRawFd, OwnedFd};
    use std::time::Duration;

    struct VsockStream {
        file: File,
        peer: (u32, u32),
    }

    fn address(cid: u32, port: u32) -> libc::sockaddr_vm {
        // SAFETY: sockaddr_vm is plain old data; all-zero is a valid starting value.
        let mut addr: libc::sockaddr_vm = unsafe { std::mem::zeroed() };
        addr.svm_family = libc::AF_VSOCK as libc::sa_family_t;
        addr.svm_cid = cid;
        addr.svm_port = port;
        addr
    }

    fn socket() -> io::Result<OwnedFd> {
        // SAFETY: plain syscall; the descriptor is owned by the returned value.
        let fd = unsafe { libc::socket(libc::AF_VSOCK, libc::SOCK_STREAM | libc::SOCK_CLOEXEC, 0) };
        if fd < 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(unsafe { OwnedFd::from_raw_fd(fd) })
    }

    pub fn connect(cid: u32, port: u32) -> io::Result<Box<dyn Stream>> {
        let fd = socket()?;
        let addr = address(cid, port);
        // SAFETY: `addr` is a valid sockaddr_vm of the stated size.
        let rc = unsafe { libc::connect(fd.as_raw_fd(), &addr as *const _ as *const libc::sockaddr, std::mem::size_of::<libc::sockaddr_vm>() as libc::socklen_t) };
        if rc != 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(Box::new(VsockStream { file: File::from(fd), peer: (cid, port) }))
    }

    struct VsockListener {
        fd: OwnedFd,
        port: u32,
    }

    pub fn listen(cid: u32, port: u32) -> io::Result<Box<dyn Listener>> {
        let fd = socket()?;
        let addr = address(cid, port);
        // SAFETY: as in `connect`.
        let rc = unsafe { libc::bind(fd.as_raw_fd(), &addr as *const _ as *const libc::sockaddr, std::mem::size_of::<libc::sockaddr_vm>() as libc::socklen_t) };
        if rc != 0 || unsafe { libc::listen(fd.as_raw_fd(), 8) } != 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(Box::new(VsockListener { fd, port }))
    }

    impl Listener for VsockListener {
        fn accept(&self) -> io::Result<Box<dyn Stream>> {
            // SAFETY: zeroed sockaddr_vm is valid; the kernel fills it in.
            let mut addr: libc::sockaddr_vm = unsafe { std::mem::zeroed() };
            let mut len = std::mem::size_of::<libc::sockaddr_vm>() as libc::socklen_t;
            let fd = unsafe { libc::accept4(self.fd.as_raw_fd(), &mut addr as *mut _ as *mut libc::sockaddr, &mut len, libc::SOCK_CLOEXEC) };
            if fd < 0 {
                return Err(io::Error::last_os_error());
            }
            Ok(Box::new(VsockStream { file: File::from(unsafe { OwnedFd::from_raw_fd(fd) }), peer: (addr.svm_cid, addr.svm_port) }))
        }
        fn describe(&self) -> String {
            format!("vsock:any:{}", self.port)
        }
    }

    impl Read for VsockStream {
        fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
            self.file.read(buffer)
        }
    }

    impl Write for VsockStream {
        fn write(&mut self, buffer: &[u8]) -> io::Result<usize> {
            self.file.write(buffer)
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    impl Stream for VsockStream {
        fn try_clone_stream(&self) -> io::Result<Box<dyn Stream>> {
            Ok(Box::new(VsockStream { file: self.file.try_clone()?, peer: self.peer }))
        }
        fn set_read_timeout(&self, timeout: Option<Duration>) -> io::Result<()> {
            let value = timeout.map(|t| libc::timeval { tv_sec: t.as_secs() as _, tv_usec: t.subsec_micros() as _ }).unwrap_or(libc::timeval { tv_sec: 0, tv_usec: 0 });
            // SAFETY: `value` is a valid timeval of the stated size.
            let rc = unsafe {
                libc::setsockopt(self.file.as_raw_fd(), libc::SOL_SOCKET, libc::SO_RCVTIMEO, &value as *const _ as *const libc::c_void, std::mem::size_of::<libc::timeval>() as libc::socklen_t)
            };
            if rc == 0 {
                Ok(())
            } else {
                Err(io::Error::last_os_error())
            }
        }
        fn peer(&self) -> String {
            format!("vsock:{}:{}", self.peer.0, self.peer.1)
        }
        fn shutdown(&self) {
            // SAFETY: shutting down a socket this value owns.
            unsafe { libc::shutdown(self.file.as_raw_fd(), libc::SHUT_RDWR) };
        }
    }
}

#[cfg(not(any(target_os = "linux", target_os = "android")))]
mod vsock {
    use super::{Listener, Stream};
    use std::io;

    // Windows guests reach a hypervisor socket through AF_HYPERV with a service GUID, which is
    // configured per VMM. Until an AVF Windows guest exists the Windows build uses tcp: or serial:.
    fn unsupported<T>() -> io::Result<T> {
        Err(io::Error::new(io::ErrorKind::Unsupported, "vsock needs a Linux guest kernel; use tcp: or serial:"))
    }
    pub fn connect(_cid: u32, _port: u32) -> io::Result<Box<dyn Stream>> {
        unsupported()
    }
    pub fn listen(_cid: u32, _port: u32) -> io::Result<Box<dyn Listener>> {
        unsupported()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn endpoints_parse() {
        assert_eq!(Endpoint::parse("tcp:0.0.0.0:7700"), Ok(Endpoint::Tcp("0.0.0.0:7700".into())));
        assert_eq!(Endpoint::parse("unix:/run/svbox/agent.sock"), Ok(Endpoint::Unix("/run/svbox/agent.sock".into())));
        assert_eq!(Endpoint::parse("vsock:2:7700"), Ok(Endpoint::Vsock { cid: 2, port: 7700 }));
        assert_eq!(Endpoint::parse("vsock:any:7700"), Ok(Endpoint::Vsock { cid: u32::MAX, port: 7700 }));
        assert_eq!(Endpoint::parse("serial:COM3"), Ok(Endpoint::Serial("COM3".into())));
        assert_eq!(Endpoint::parse("serial:/dev/hvc1"), Ok(Endpoint::Serial("/dev/hvc1".into())));
        assert_eq!(Endpoint::parse("stdio"), Ok(Endpoint::Stdio));
        for bad in ["", "tcp:7700", "unix:", "vsock:2", "vsock:x:1", "pipe:/x", "stdio:x"] {
            assert!(Endpoint::parse(bad).is_err(), "{bad}");
        }
        assert!(Endpoint::Tcp("a:1".into()).accepts_connections());
        assert!(!Endpoint::Stdio.accepts_connections());
        assert!(!Endpoint::Serial("COM3".into()).accepts_connections());
    }

    #[test]
    fn tcp_listener_and_stream_carry_bytes_both_ways() {
        let listener = Endpoint::Tcp("127.0.0.1:0".into()).listen().unwrap();
        let address = listener.describe();
        let server = std::thread::spawn(move || {
            let mut stream = listener.accept().unwrap();
            let mut buffer = [0u8; 4];
            stream.read_exact(&mut buffer).unwrap();
            stream.write_all(&buffer.map(|b| b + 1)).unwrap();
        });
        let mut client = Endpoint::parse(&address).unwrap().connect(Duration::from_secs(2)).unwrap();
        client.write_all(&[1, 2, 3, 4]).unwrap();
        let mut reply = [0u8; 4];
        client.read_exact(&mut reply).unwrap();
        assert_eq!(reply, [2, 3, 4, 5]);
        server.join().unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn unix_socket_is_private_and_replaces_a_stale_one() {
        use std::os::unix::fs::PermissionsExt;
        let path = std::env::temp_dir().join(format!("svbox-agent-{}.sock", std::process::id()));
        let endpoint = Endpoint::Unix(path.to_string_lossy().into_owned());
        let first = endpoint.listen().unwrap();
        std::mem::forget(first); // a crashed agent leaves its socket behind
        let listener = endpoint.listen().unwrap();
        assert_eq!(std::fs::metadata(&path).unwrap().permissions().mode() & 0o777, 0o600);
        let server = std::thread::spawn(move || {
            let mut stream = listener.accept().unwrap();
            stream.write_all(b"ok").unwrap();
        });
        let mut client = endpoint.connect(Duration::from_secs(2)).unwrap();
        let mut reply = [0u8; 2];
        client.read_exact(&mut reply).unwrap();
        assert_eq!(&reply, b"ok");
        server.join().unwrap();
        assert!(!path.exists(), "the listener removes its socket");
    }
}
