//! `ScanoutSink` wire protocol: whole-screen frames over a private Unix socket.
//!
//! A scanout guest does its own composition and hands the display core finished frames. The
//! host allocates the buffers (linear, CPU-readable, layout verified), sends their dma-buf file
//! descriptors with an explicit layout (width, height, row pitch, DRM format, LINEAR modifier),
//! and the guest's GPU driver imports them with exactly that layout. Nothing about the layout is
//! left to either driver's defaults: Stage 0 measured that an Android build of Mesa Turnip and
//! the vendor gralloc disagree about an `AHardwareBuffer`'s layout when it is left implicit.
//!
//! Each flip may carry the CRC of the frame as the guest driver reads it back. The host answers
//! with the CRC of the same buffer as its own CPU mapping and its own GPU see it. Three equal
//! values prove that guest GPU, host CPU and host GPU agree on every pixel.
//!
//! Framing: fixed 64-byte little-endian messages; file descriptors travel as `SCM_RIGHTS`
//! ancillary data of the message that announces them. The socket lives in a `0700` directory
//! inside the app's private storage.

use crate::damage::Rect;

pub const MAGIC: u32 = 0x4F53_5653; // "SVSO"
pub const VERSION: u32 = 1;
pub const MESSAGE_BYTES: usize = 64;
pub const MAX_BUFFERS: usize = 4;
/// `DRM_FORMAT_ABGR8888`: bytes in memory are R, G, B, A (`VK_FORMAT_R8G8B8A8_UNORM`).
pub const DRM_FORMAT_ABGR8888: u32 = 0x3432_4241;
pub const DRM_FORMAT_MOD_LINEAR: u64 = 0;

pub const FLIP_HAS_FENCE: u32 = 1;
/// The flip carries the guest's readback CRC and asks the host to verify the buffer.
pub const FLIP_VERIFY: u32 = 2;

pub const DONE_VERIFIED: u32 = 1;
pub const DONE_CPU_MATCH: u32 = 2;
pub const DONE_GPU_MATCH: u32 = 4;
pub const DONE_PRESENTED: u32 = 8;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Message {
    /// Guest -> host: open a scanout of the preferred size.
    Hello { version: u32, width: u32, height: u32, buffers: u32 },
    /// Host -> guest: the buffers (their fds follow as ancillary data) and their exact layout.
    Config { width: u32, height: u32, stride_bytes: u32, format: u32, modifier: u64, buffers: u32, size_bytes: u32, refresh_hz: u32 },
    /// Host -> guest: the next 128 bytes on the stream are the monitor's EDID.
    Edid,
    /// Guest -> host: buffer `buffer` holds frame `frame`.
    Flip { buffer: u32, frame: u32, damage: Rect, flags: u32, guest_crc: u32 },
    /// Host -> guest: the flip was consumed.
    FlipDone { buffer: u32, frame: u32, flags: u32, host_cpu_crc: u32, host_gpu_crc: u32, present_us: u32 },
    /// Guest -> host: hardware cursor position.
    Cursor { x: i32, y: i32, visible: bool },
    /// Either side: orderly shutdown.
    Bye,
    /// Host -> guest: the request cannot be served; `code` is one of the `REFUSE_*` values.
    Refused { code: u32 },
}

pub const REFUSE_VERSION: u32 = 1;
pub const REFUSE_BUDGET: u32 = 2;
pub const REFUSE_ALLOCATION: u32 = 3;
pub const REFUSE_BUSY: u32 = 4;

impl Message {
    fn kind(&self) -> u32 {
        match self {
            Message::Hello { .. } => 1,
            Message::Config { .. } => 2,
            Message::Edid => 3,
            Message::Flip { .. } => 4,
            Message::FlipDone { .. } => 5,
            Message::Cursor { .. } => 6,
            Message::Bye => 7,
            Message::Refused { .. } => 8,
        }
    }

    pub fn encode(&self) -> [u8; MESSAGE_BYTES] {
        let mut words = [0u32; MESSAGE_BYTES / 4];
        words[0] = MAGIC;
        words[1] = self.kind();
        match *self {
            Message::Hello { version, width, height, buffers } => {
                words[2..6].copy_from_slice(&[version, width, height, buffers]);
            }
            Message::Config { width, height, stride_bytes, format, modifier, buffers, size_bytes, refresh_hz } => {
                words[2..11].copy_from_slice(&[VERSION, width, height, stride_bytes, format, modifier as u32, (modifier >> 32) as u32, buffers, size_bytes]);
                words[11] = refresh_hz;
            }
            Message::Edid | Message::Bye => {}
            Message::Flip { buffer, frame, damage, flags, guest_crc } => {
                words[2..10].copy_from_slice(&[buffer, frame, damage.x, damage.y, damage.w, damage.h, flags, guest_crc]);
            }
            Message::FlipDone { buffer, frame, flags, host_cpu_crc, host_gpu_crc, present_us } => {
                words[2..8].copy_from_slice(&[buffer, frame, flags, host_cpu_crc, host_gpu_crc, present_us]);
            }
            Message::Cursor { x, y, visible } => {
                words[2..5].copy_from_slice(&[x as u32, y as u32, visible as u32]);
            }
            Message::Refused { code } => words[2] = code,
        }
        let mut bytes = [0u8; MESSAGE_BYTES];
        for (chunk, word) in bytes.chunks_exact_mut(4).zip(words) {
            chunk.copy_from_slice(&word.to_le_bytes());
        }
        bytes
    }

    pub fn decode(bytes: &[u8]) -> Result<Message, String> {
        if bytes.len() != MESSAGE_BYTES {
            return Err(format!("message is {} bytes, expected {MESSAGE_BYTES}", bytes.len()));
        }
        let mut words = [0u32; MESSAGE_BYTES / 4];
        for (word, chunk) in words.iter_mut().zip(bytes.chunks_exact(4)) {
            *word = u32::from_le_bytes(chunk.try_into().unwrap());
        }
        if words[0] != MAGIC {
            return Err(format!("bad magic {:#x}", words[0]));
        }
        Ok(match words[1] {
            1 => Message::Hello { version: words[2], width: words[3], height: words[4], buffers: words[5] },
            2 => Message::Config {
                width: words[3],
                height: words[4],
                stride_bytes: words[5],
                format: words[6],
                modifier: words[7] as u64 | (words[8] as u64) << 32,
                buffers: words[9],
                size_bytes: words[10],
                refresh_hz: words[11],
            },
            3 => Message::Edid,
            4 => Message::Flip {
                buffer: words[2],
                frame: words[3],
                damage: Rect::new(words[4], words[5], words[6], words[7]),
                flags: words[8],
                guest_crc: words[9],
            },
            5 => Message::FlipDone { buffer: words[2], frame: words[3], flags: words[4], host_cpu_crc: words[5], host_gpu_crc: words[6], present_us: words[7] },
            6 => Message::Cursor { x: words[2] as i32, y: words[3] as i32, visible: words[4] != 0 },
            7 => Message::Bye,
            8 => Message::Refused { code: words[2] },
            other => return Err(format!("unknown message kind {other}")),
        })
    }
}

/// Outcome of one verified flip, as recorded in the display statistics.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize)]
pub struct PixelCheck {
    pub frame: u32,
    pub guest_crc: u32,
    pub host_cpu_crc: u32,
    pub host_gpu_crc: u32,
    /// The host GPU readback was available (an output is attached).
    pub gpu_checked: bool,
    pub cpu_match: bool,
    pub gpu_match: bool,
}

impl PixelCheck {
    pub fn evaluate(frame: u32, guest_crc: u32, host_cpu_crc: u32, host_gpu_crc: Option<u32>) -> PixelCheck {
        PixelCheck {
            frame,
            guest_crc,
            host_cpu_crc,
            host_gpu_crc: host_gpu_crc.unwrap_or(0),
            gpu_checked: host_gpu_crc.is_some(),
            cpu_match: guest_crc == host_cpu_crc,
            gpu_match: host_gpu_crc == Some(guest_crc),
        }
    }

    /// Every view that could be checked agrees with the guest driver's readback.
    pub fn passed(&self) -> bool {
        self.cpu_match && (self.gpu_match || !self.gpu_checked)
    }

    pub fn done_flags(&self) -> u32 {
        DONE_VERIFIED | if self.cpu_match { DONE_CPU_MATCH } else { 0 } | if self.gpu_match { DONE_GPU_MATCH } else { 0 }
    }
}

// ---- socket transport ---------------------------------------------------------------------------

#[cfg(unix)]
pub mod socket {
    //! `sendmsg` / `recvmsg` with `SCM_RIGHTS`, the only part of the protocol std does not cover.
    use super::{MAX_BUFFERS, MESSAGE_BYTES};
    use std::io;
    use std::os::unix::io::RawFd;

    const FD_SPACE: usize = MAX_BUFFERS * std::mem::size_of::<RawFd>();

    /// Sends one message with up to [`MAX_BUFFERS`] file descriptors attached.
    pub fn send(socket: RawFd, message: &[u8; MESSAGE_BYTES], fds: &[RawFd]) -> io::Result<()> {
        assert!(fds.len() <= MAX_BUFFERS);
        let mut iov = libc::iovec { iov_base: message.as_ptr() as *mut libc::c_void, iov_len: MESSAGE_BYTES };
        // u64 storage keeps the control buffer aligned for cmsghdr.
        let mut control = [0u64; 16];
        // SAFETY: zeroed msghdr is valid; all pointers set below outlive the call.
        let mut header: libc::msghdr = unsafe { std::mem::zeroed() };
        header.msg_iov = &mut iov;
        header.msg_iovlen = 1;
        if !fds.is_empty() {
            let payload = std::mem::size_of_val(fds);
            // SAFETY: CMSG_* compute sizes/pointers inside `control`, which is large enough
            // (CMSG_SPACE(16) <= 128 bytes on every supported target).
            unsafe {
                let space = libc::CMSG_SPACE(payload as u32) as usize;
                assert!(space <= std::mem::size_of_val(&control));
                header.msg_control = control.as_mut_ptr() as *mut libc::c_void;
                header.msg_controllen = space as _;
                let cmsg = libc::CMSG_FIRSTHDR(&header);
                (*cmsg).cmsg_level = libc::SOL_SOCKET;
                (*cmsg).cmsg_type = libc::SCM_RIGHTS;
                (*cmsg).cmsg_len = libc::CMSG_LEN(payload as u32) as _;
                std::ptr::copy_nonoverlapping(fds.as_ptr() as *const u8, libc::CMSG_DATA(cmsg), payload);
            }
        }
        loop {
            // SAFETY: `header` describes valid buffers.
            let sent = unsafe { libc::sendmsg(socket, &header, send_flags()) };
            if sent == MESSAGE_BYTES as isize {
                return Ok(());
            }
            if sent < 0 {
                let error = io::Error::last_os_error();
                if error.kind() == io::ErrorKind::Interrupted {
                    continue;
                }
                return Err(error);
            }
            return Err(io::Error::new(io::ErrorKind::WriteZero, "short scanout message"));
        }
    }

    #[cfg(any(target_os = "linux", target_os = "android"))]
    fn send_flags() -> libc::c_int {
        libc::MSG_NOSIGNAL
    }

    #[cfg(not(any(target_os = "linux", target_os = "android")))]
    fn send_flags() -> libc::c_int {
        0
    }

    /// Receives one message and any file descriptors attached to it. `Ok(None)` on end of
    /// stream. Received descriptors are owned by the caller.
    pub fn recv(socket: RawFd) -> io::Result<Option<([u8; MESSAGE_BYTES], Vec<RawFd>)>> {
        let mut message = [0u8; MESSAGE_BYTES];
        let mut fds = Vec::new();
        let mut filled = 0;
        while filled < MESSAGE_BYTES {
            let mut iov = libc::iovec { iov_base: message[filled..].as_mut_ptr() as *mut libc::c_void, iov_len: MESSAGE_BYTES - filled };
            let mut control = [0u64; 16];
            // SAFETY: as in `send`.
            let mut header: libc::msghdr = unsafe { std::mem::zeroed() };
            header.msg_iov = &mut iov;
            header.msg_iovlen = 1;
            header.msg_control = control.as_mut_ptr() as *mut libc::c_void;
            header.msg_controllen = std::mem::size_of_val(&control) as _;
            // SAFETY: `header` describes valid, writable buffers.
            let received = unsafe { libc::recvmsg(socket, &mut header, 0) };
            if received < 0 {
                let error = io::Error::last_os_error();
                if error.kind() == io::ErrorKind::Interrupted {
                    continue;
                }
                close_all(&fds);
                return Err(error);
            }
            // SAFETY: walking the control messages the kernel wrote into `control`.
            unsafe {
                let mut cmsg = libc::CMSG_FIRSTHDR(&header);
                while !cmsg.is_null() {
                    if (*cmsg).cmsg_level == libc::SOL_SOCKET && (*cmsg).cmsg_type == libc::SCM_RIGHTS {
                        let payload = (*cmsg).cmsg_len as usize - libc::CMSG_LEN(0) as usize;
                        let count = (payload / std::mem::size_of::<RawFd>()).min(FD_SPACE / std::mem::size_of::<RawFd>());
                        for index in 0..count {
                            let mut fd: RawFd = -1;
                            std::ptr::copy_nonoverlapping(libc::CMSG_DATA(cmsg).add(index * std::mem::size_of::<RawFd>()), &mut fd as *mut RawFd as *mut u8, std::mem::size_of::<RawFd>());
                            fds.push(fd);
                        }
                    }
                    cmsg = libc::CMSG_NXTHDR(&header, cmsg);
                }
            }
            if received == 0 {
                close_all(&fds);
                return if filled == 0 { Ok(None) } else { Err(io::Error::new(io::ErrorKind::UnexpectedEof, "scanout peer closed mid-message")) };
            }
            filled += received as usize;
        }
        Ok(Some((message, fds)))
    }

    /// Receives a one-byte message and the descriptor attached to it, if any. Used for the X
    /// framebuffer hand-off; `Ok(None)` means the sender had nothing to hand over.
    pub fn recv_one_fd(socket: RawFd) -> io::Result<Option<RawFd>> {
        let mut byte = [0u8; 1];
        let mut iov = libc::iovec { iov_base: byte.as_mut_ptr() as *mut libc::c_void, iov_len: 1 };
        let mut control = [0u64; 8];
        // SAFETY: as in `recv`.
        let mut header: libc::msghdr = unsafe { std::mem::zeroed() };
        header.msg_iov = &mut iov;
        header.msg_iovlen = 1;
        header.msg_control = control.as_mut_ptr() as *mut libc::c_void;
        header.msg_controllen = std::mem::size_of_val(&control) as _;
        loop {
            // SAFETY: `header` describes valid, writable buffers.
            let received = unsafe { libc::recvmsg(socket, &mut header, 0) };
            if received < 0 {
                let error = io::Error::last_os_error();
                if error.kind() == io::ErrorKind::Interrupted {
                    continue;
                }
                return Err(error);
            }
            if received == 0 {
                return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "hand-off peer closed"));
            }
            break;
        }
        let mut found = None;
        // SAFETY: walking the control messages the kernel wrote into `control`.
        unsafe {
            let mut cmsg = libc::CMSG_FIRSTHDR(&header);
            while !cmsg.is_null() {
                if (*cmsg).cmsg_level == libc::SOL_SOCKET && (*cmsg).cmsg_type == libc::SCM_RIGHTS {
                    let mut fd: RawFd = -1;
                    std::ptr::copy_nonoverlapping(libc::CMSG_DATA(cmsg), &mut fd as *mut RawFd as *mut u8, std::mem::size_of::<RawFd>());
                    match found {
                        None => found = Some(fd),
                        Some(_) => {
                            libc::close(fd);
                        }
                    }
                }
                cmsg = libc::CMSG_NXTHDR(&header, cmsg);
            }
        }
        Ok(found)
    }

    pub fn close_all(fds: &[RawFd]) {
        for fd in fds {
            // SAFETY: closing descriptors this module received and owns.
            unsafe { libc::close(*fd) };
        }
    }

    /// Waits until a `sync_file` fence signals. Returns `false` on timeout.
    pub fn wait_fence(fence: RawFd, timeout_ms: i32) -> io::Result<bool> {
        let mut poll = libc::pollfd { fd: fence, events: libc::POLLIN, revents: 0 };
        loop {
            // SAFETY: one valid pollfd.
            let ready = unsafe { libc::poll(&mut poll, 1, timeout_ms) };
            if ready < 0 {
                let error = io::Error::last_os_error();
                if error.kind() == io::ErrorKind::Interrupted {
                    continue;
                }
                return Err(error);
            }
            return Ok(ready > 0);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_message_round_trips() {
        let messages = [
            Message::Hello { version: VERSION, width: 1920, height: 1080, buffers: 3 },
            Message::Config {
                width: 1920,
                height: 1080,
                stride_bytes: 7680,
                format: DRM_FORMAT_ABGR8888,
                modifier: DRM_FORMAT_MOD_LINEAR,
                buffers: 3,
                size_bytes: 8_294_400,
                refresh_hz: 60,
            },
            Message::Config { width: 1, height: 2, stride_bytes: 3, format: 4, modifier: 0x0102_0304_0506_0708, buffers: 5, size_bytes: 6, refresh_hz: 7 },
            Message::Edid,
            Message::Flip { buffer: 2, frame: 77, damage: Rect::new(10, 20, 300, 400), flags: FLIP_HAS_FENCE | FLIP_VERIFY, guest_crc: 0xDEAD_BEEF },
            Message::FlipDone { buffer: 2, frame: 77, flags: DONE_VERIFIED | DONE_CPU_MATCH, host_cpu_crc: 1, host_gpu_crc: 2, present_us: 900 },
            Message::Cursor { x: -5, y: 1079, visible: true },
            Message::Bye,
            Message::Refused { code: REFUSE_BUDGET },
        ];
        for message in messages {
            let bytes = message.encode();
            assert_eq!(bytes.len(), MESSAGE_BYTES);
            assert_eq!(Message::decode(&bytes), Ok(message));
        }
    }

    #[test]
    fn the_layout_announced_for_1080p_is_explicit_and_linear() {
        let bytes = Message::Config { width: 1920, height: 1080, stride_bytes: 7680, format: DRM_FORMAT_ABGR8888, modifier: DRM_FORMAT_MOD_LINEAR, buffers: 3, size_bytes: 8_294_400, refresh_hz: 60 }.encode();
        // The wire format is what the C client in tools/stage2/guest reads: check raw words.
        let word = |index: usize| u32::from_le_bytes(bytes[index * 4..index * 4 + 4].try_into().unwrap());
        assert_eq!(word(0), MAGIC);
        assert_eq!(&bytes[..4], b"SVSO");
        assert_eq!((word(1), word(2)), (2, VERSION));
        assert_eq!((word(3), word(4), word(5)), (1920, 1080, 7680));
        assert_eq!(&bytes[24..28], b"AB24");
        assert_eq!((word(7), word(8)), (0, 0), "DRM_FORMAT_MOD_LINEAR");
    }

    #[test]
    fn malformed_messages_are_rejected() {
        assert!(Message::decode(&[0u8; 10]).is_err());
        assert!(Message::decode(&[0u8; MESSAGE_BYTES]).is_err());
        let mut unknown = Message::Bye.encode();
        unknown[4] = 99;
        assert!(Message::decode(&unknown).unwrap_err().contains("unknown message kind"));
    }

    #[test]
    fn pixel_check_requires_every_available_view_to_agree() {
        let all = PixelCheck::evaluate(1, 0xABCD, 0xABCD, Some(0xABCD));
        assert!(all.passed());
        assert_eq!(all.done_flags(), DONE_VERIFIED | DONE_CPU_MATCH | DONE_GPU_MATCH);

        // The Stage 0 failure mode: the guest driver's view differs from the host CPU view.
        let layout_mismatch = PixelCheck::evaluate(2, 0xABCD, 0x1234, Some(0x1234));
        assert!(!layout_mismatch.passed());
        assert_eq!(layout_mismatch.done_flags(), DONE_VERIFIED);

        let gpu_differs = PixelCheck::evaluate(3, 0xABCD, 0xABCD, Some(0xFFFF));
        assert!(!gpu_differs.passed());

        // Headless: no output attached, only the CPU view can be checked.
        let headless = PixelCheck::evaluate(4, 0xABCD, 0xABCD, None);
        assert!(headless.passed() && !headless.gpu_checked && !headless.gpu_match);
    }

    #[cfg(unix)]
    #[test]
    fn file_descriptors_travel_with_their_message() {
        use std::io::{Read, Seek, SeekFrom, Write};
        use std::os::unix::io::{AsRawFd, FromRawFd};
        use std::os::unix::net::UnixStream;

        let (host, guest) = UnixStream::pair().unwrap();
        // Two "buffers": unlinked temporary files with distinguishable content.
        let dir = std::env::temp_dir();
        let mut files = Vec::new();
        for index in 0..2 {
            let path = dir.join(format!("svbox-scanout-test-{}-{index}", std::process::id()));
            let mut file = std::fs::OpenOptions::new().read(true).write(true).create(true).truncate(true).open(&path).unwrap();
            std::fs::remove_file(&path).unwrap();
            write!(file, "buffer {index}").unwrap();
            files.push(file);
        }
        let config = Message::Config { width: 4, height: 4, stride_bytes: 16, format: DRM_FORMAT_ABGR8888, modifier: 0, buffers: 2, size_bytes: 64, refresh_hz: 60 };
        let fds: Vec<i32> = files.iter().map(|file| file.as_raw_fd()).collect();
        socket::send(host.as_raw_fd(), &config.encode(), &fds).unwrap();
        socket::send(host.as_raw_fd(), &Message::Edid.encode(), &[]).unwrap();

        let (bytes, received) = socket::recv(guest.as_raw_fd()).unwrap().unwrap();
        assert_eq!(Message::decode(&bytes), Ok(config));
        assert_eq!(received.len(), 2);
        for (index, fd) in received.into_iter().enumerate() {
            // SAFETY: the descriptor was just received and is owned here.
            let mut file = unsafe { std::fs::File::from_raw_fd(fd) };
            file.seek(SeekFrom::Start(0)).unwrap();
            let mut text = String::new();
            file.read_to_string(&mut text).unwrap();
            assert_eq!(text, format!("buffer {index}"));
        }
        let (bytes, received) = socket::recv(guest.as_raw_fd()).unwrap().unwrap();
        assert_eq!(Message::decode(&bytes), Ok(Message::Edid));
        assert!(received.is_empty());

        drop(host);
        assert!(socket::recv(guest.as_raw_fd()).unwrap().is_none(), "end of stream");
    }

    #[cfg(unix)]
    #[test]
    fn a_single_descriptor_can_be_handed_over() {
        use std::io::{Read, Seek, SeekFrom, Write};
        use std::os::unix::io::{AsRawFd, FromRawFd};
        use std::os::unix::net::UnixStream;
        let (sender, receiver) = UnixStream::pair().unwrap();
        let path = std::env::temp_dir().join(format!("svbox-handoff-test-{}", std::process::id()));
        let mut file = std::fs::OpenOptions::new().read(true).write(true).create(true).truncate(true).open(&path).unwrap();
        std::fs::remove_file(&path).unwrap();
        file.write_all(b"framebuffer").unwrap();
        // The sender side of the real hand-off is the runtime core (same wire shape: one byte).
        let mut message = [0u8; MESSAGE_BYTES];
        message[0] = b'F';
        let fds = [file.as_raw_fd()];
        // Reuse `send` for the ancillary data, then read just the first byte with its fd.
        socket::send(sender.as_raw_fd(), &message, &fds).unwrap();
        let fd = socket::recv_one_fd(receiver.as_raw_fd()).unwrap().expect("a descriptor");
        // SAFETY: the descriptor was just received and is owned here.
        let mut received = unsafe { std::fs::File::from_raw_fd(fd) };
        received.seek(SeekFrom::Start(0)).unwrap();
        let mut text = String::new();
        received.read_to_string(&mut text).unwrap();
        assert_eq!(text, "framebuffer");

        // "Nothing to hand over" is a byte without a descriptor.
        let (sender, receiver) = UnixStream::pair().unwrap();
        (&sender).write_all(b"N").unwrap();
        assert_eq!(socket::recv_one_fd(receiver.as_raw_fd()).unwrap(), None);
        drop(sender);
        assert!(socket::recv_one_fd(receiver.as_raw_fd()).is_err(), "a closed peer is an error, not 'nothing'");
    }

    #[cfg(unix)]
    #[test]
    fn a_fence_that_never_signals_times_out() {
        use std::os::unix::io::AsRawFd;
        let (reader, writer) = std::os::unix::net::UnixStream::pair().unwrap();
        assert!(!socket::wait_fence(reader.as_raw_fd(), 20).unwrap());
        use std::io::Write;
        (&writer).write_all(b"x").unwrap();
        assert!(socket::wait_fence(reader.as_raw_fd(), 1000).unwrap());
    }
}
