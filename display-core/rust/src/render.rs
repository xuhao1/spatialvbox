//! The render loop's logic, independent of EGL and of threads.
//!
//! [`Renderer`] owns the [`Scheduler`], the presenter (which exists only while an output is
//! attached) and the statistics. The engine feeds it commands and calls [`Renderer::step`]; the
//! NDK presenter and a recording fake both implement [`Presenter`], so the properties that
//! matter (no blit on a static screen, no GPU object while detached, one upload per damaged
//! rectangle) are unit-tested on the host.

use crate::compositor::{ActiveSource, Mode, Transport};
use crate::damage::Rect;
use crate::dmabuf::DmabufBuffer;
use crate::png::{self, ByteOrder};
use crate::scanout::PixelCheck;
use crate::scheduler::{Plan, Scheduler};
use crate::tier;
use serde::Serialize;
use std::os::unix::io::OwnedFd;
use std::sync::Arc;

/// CPU-visible pixels of the windowed desktop (the X server's shared framebuffer).
pub trait SharedFrame: Send + Sync {
    /// Pixels from `(0, 0)`; rows are [`SharedFrame::stride_bytes`] apart.
    fn pixels(&self) -> &[u8];
    fn stride_bytes(&self) -> usize;
    fn byte_order(&self) -> ByteOrder;
}

/// The output side: a GPU context bound to the output `Surface`. Dropping it must release every
/// GPU resource it holds.
pub trait Presenter: Sized {
    /// What the output is created from (an `ANativeWindow`).
    type Window;
    /// A set of GPU buffers shared with a scanout guest.
    type Buffers;

    fn create(window: Self::Window, width: u32, height: u32) -> Result<Self, String>;
    fn info(&self) -> String;
    fn set_source_size(&mut self, mode: Mode) -> Result<(), String>;
    fn upload(&mut self, rect: Rect, frame: &dyn SharedFrame) -> Result<(), String>;
    /// Draws the uploaded desktop to the output. Returns the time spent, in microseconds.
    fn present_staging(&mut self, order: ByteOrder, damage: &[Rect]) -> Result<u32, String>;
    /// Draws scanout buffer `index` to the output without copying it.
    fn present_buffer(&mut self, buffers: &Self::Buffers, index: u32, damage: &[Rect]) -> Result<u32, String>;
    /// Reads back what the blit produces for the staging texture: tight RGBA rows, top first.
    fn readback_staging(&mut self, order: ByteOrder, mode: Mode) -> Result<Vec<u8>, String>;
    fn readback_buffer(&mut self, buffers: &Self::Buffers, index: u32, mode: Mode) -> Result<Vec<u8>, String>;
    /// Forgets every texture made from scanout buffers (their owner is about to free them).
    fn release_buffers(&mut self) {}

    /// `"egl"` or `"vulkan"`: which driver interface draws to the output.
    fn kind(&self) -> &'static str {
        "egl"
    }
    /// Whether [`Presenter::present_dmabuf`] works: the driver imports buffers a client
    /// allocated. The vendor EGL does not (it takes `AHardwareBuffer`s only).
    fn supports_dmabuf(&self) -> bool {
        false
    }
    /// Draws a client-allocated dma-buf to the output without copying it through the CPU.
    /// `fence` is the client's rendering as a `sync_file`; the GPU waits for it.
    fn present_dmabuf(&mut self, _buffer: &DmabufBuffer, _fence: Option<OwnedFd>, _damage: &[Rect]) -> Result<u32, String> {
        Err("this presenter cannot import a client-allocated dma-buf".into())
    }
    /// What the blit produces for that buffer: tight RGBA rows, top first.
    fn readback_dmabuf(&mut self, _buffer: &DmabufBuffer) -> Result<Vec<u8>, String> {
        Err("this presenter cannot import a client-allocated dma-buf".into())
    }
    /// One line of JSON with the presenter's own running totals, if it keeps any.
    fn counters(&self) -> Option<String> {
        None
    }
}

pub enum Command<P: Presenter> {
    Attach { window: P::Window, width: u32, height: u32 },
    Detach,
    /// The windowed desktop's framebuffer became available (`Some`) or went away.
    Windowed(Option<(Arc<dyn SharedFrame>, Mode)>),
    Mode(Mode),
    Damage(Rect),
    /// A scanout guest connected with these buffers.
    ScanoutBuffers(Arc<P::Buffers>, Mode),
    Flip { buffer: u32, damage: Rect },
    /// A client presented a buffer it allocated itself. It takes the output over exactly like
    /// a scanout flip and is sampled in place; `fence` signals when its rendering is complete.
    Dmabuf { buffer: Arc<DmabufBuffer>, fence: Option<OwnedFd>, damage: Rect },
    ScanoutGone,
}

#[derive(Clone, Debug, Default, Serialize)]
pub struct Stats {
    pub attached: bool,
    pub output_width: u32,
    pub output_height: u32,
    pub mode_width: u32,
    pub mode_height: u32,
    pub source: &'static str,
    pub transport: &'static str,
    /// Frames submitted to the output since start.
    pub frames: u64,
    /// Frames submitted during the last full second.
    pub fps: u32,
    /// Rectangles and pixels uploaded during the last full second.
    pub damage_rects_per_s: u32,
    pub damage_pixels_per_s: u64,
    /// Share of the screen uploaded per presented frame, last second, in percent.
    pub damage_percent: f32,
    pub uploaded_bytes_total: u64,
    /// Average time of one upload + draw + queue, last second, in microseconds.
    pub present_us_avg: u32,
    pub present_us_max: u32,
    /// Microseconds since the last submitted frame (`None` before the first).
    pub idle_us: Option<u64>,
    pub full_frames: u64,
    pub attach_count: u64,
    pub detach_count: u64,
    pub errors: u64,
    pub last_error: String,
    /// GPU memory held for the desktop, by accounting (see [`crate::tier::usage`]).
    pub gpu_bytes: u64,
    pub gpu_budget_bytes: u64,
    pub presenter: String,
    pub pixel_check: Option<PixelCheck>,
    /// `"egl"`, `"vulkan"` or empty while detached.
    pub presenter_kind: &'static str,
    /// Frames that showed a client-allocated dma-buf with no CPU copy.
    pub dmabuf_frames: u64,
    /// The presenter's own counters (JSON), when it has any.
    pub presenter_counters: Option<serde_json::Value>,
}

#[derive(Default)]
struct Window1s {
    start_us: u64,
    frames: u32,
    rects: u32,
    pixels: u64,
    present_us_sum: u64,
    present_us_max: u32,
}

pub struct Renderer<P: Presenter> {
    scheduler: Scheduler,
    presenter: Option<P>,
    output: (u32, u32),
    frame: Option<Arc<dyn SharedFrame>>,
    buffers: Option<Arc<P::Buffers>>,
    /// The client-allocated buffer on screen, and the fence of its frame until it is drawn.
    dmabuf: Option<(Arc<DmabufBuffer>, Option<OwnedFd>)>,
    /// Size the staging texture currently has.
    staged: Option<Mode>,
    stats: Stats,
    window: Window1s,
    last_present_us: Option<u64>,
    consecutive_failures: u32,
}

/// Failed frames in a row after which the output is treated as gone (its consumer died without
/// detaching) and the presenter is dropped instead of failing on every damage event.
pub const MAX_CONSECUTIVE_FAILURES: u32 = 3;

impl<P: Presenter> Renderer<P> {
    pub fn new(mode: Mode) -> Renderer<P> {
        Renderer {
            scheduler: Scheduler::new(mode),
            presenter: None,
            output: (0, 0),
            frame: None,
            buffers: None,
            dmabuf: None,
            staged: None,
            stats: Stats { gpu_budget_bytes: tier::GPU_SOFT_BUDGET, ..Stats::default() },
            window: Window1s::default(),
            last_present_us: None,
            consecutive_failures: 0,
        }
    }

    pub fn attached(&self) -> bool {
        self.presenter.is_some()
    }

    pub fn mode(&self) -> Mode {
        self.scheduler.mode()
    }

    fn fail(&mut self, error: String) {
        self.stats.errors += 1;
        self.stats.last_error = error;
    }

    pub fn handle(&mut self, command: Command<P>) {
        match command {
            Command::Attach { window, width, height } => {
                // A new Surface replaces the old one: drop the old presenter first so two
                // contexts never exist at once.
                self.presenter = None;
                self.staged = None;
                match P::create(window, width, height) {
                    Ok(presenter) => {
                        self.stats.presenter = presenter.info();
                        self.stats.presenter_kind = presenter.kind();
                        self.presenter = Some(presenter);
                        self.output = (width, height);
                        self.stats.attach_count += 1;
                        self.scheduler.attach();
                    }
                    Err(error) => {
                        self.scheduler.detach();
                        self.fail(format!("attach failed: {error}"));
                    }
                }
            }
            Command::Detach => {
                if self.presenter.take().is_some() {
                    self.stats.detach_count += 1;
                }
                self.stats.presenter_kind = "";
                self.staged = None;
                self.output = (0, 0);
                self.scheduler.detach();
            }
            Command::Windowed(source) => match source {
                Some((frame, mode)) => {
                    self.frame = Some(frame);
                    self.scheduler.set_mode(mode);
                    self.scheduler.set_windowed(true);
                }
                None => {
                    self.frame = None;
                    self.scheduler.set_windowed(false);
                }
            },
            Command::Mode(mode) => self.scheduler.set_mode(mode),
            Command::Damage(rect) => self.scheduler.damage(rect),
            Command::ScanoutBuffers(buffers, mode) => {
                if let Some(presenter) = self.presenter.as_mut() {
                    presenter.release_buffers();
                }
                self.buffers = Some(buffers);
                self.dmabuf = None;
                self.scheduler.set_mode(mode);
            }
            Command::Flip { buffer, damage } => {
                if self.buffers.is_some() {
                    self.dmabuf = None;
                    self.scheduler.flip(buffer, damage);
                }
            }
            Command::Dmabuf { buffer, fence, damage } => {
                // Only a presenter that can import it may be handed one; without an output the
                // buffer is remembered so the first frame after attach shows it.
                if self.presenter.as_ref().map(|presenter| presenter.supports_dmabuf()).unwrap_or(true) {
                    self.dmabuf = Some((buffer, fence));
                    self.scheduler.flip(0, damage);
                }
            }
            Command::ScanoutGone => {
                if let Some(presenter) = self.presenter.as_mut() {
                    presenter.release_buffers();
                }
                self.buffers = None;
                self.dmabuf = None;
                self.scheduler.scanout_gone();
            }
        }
    }

    /// Draws if a frame is due. Returns how long the caller may sleep before calling again when
    /// no command arrives: `None` means "until the next command".
    pub fn step(&mut self, now_us: u64) -> Option<u64> {
        self.roll_window(now_us);
        match self.scheduler.next(now_us) {
            Plan::Idle => None,
            Plan::Wait { micros } => Some(micros),
            Plan::Draw(frame) => {
                match self.draw(&frame, now_us) {
                    Ok(()) => self.consecutive_failures = 0,
                    Err(error) => {
                        self.consecutive_failures += 1;
                        if self.consecutive_failures >= MAX_CONSECUTIVE_FAILURES {
                            self.handle(Command::Detach);
                            self.consecutive_failures = 0;
                            self.fail(format!("output lost, detached: {error}"));
                        } else {
                            // Try again with a complete frame at the next slot.
                            self.scheduler.attach();
                            self.fail(error);
                        }
                    }
                }
                // A frame was just presented; nothing more is due before the next interval.
                None
            }
        }
    }

    fn draw(&mut self, frame: &crate::scheduler::Frame, now_us: u64) -> Result<(), String> {
        let mode = self.scheduler.mode();
        let Some(presenter) = self.presenter.as_mut() else { return Ok(()) };
        let rects = frame.damage.rects();
        let spent = match frame.source {
            ActiveSource::None => return Ok(()),
            ActiveSource::Windowed => {
                let Some(shared) = self.frame.as_ref() else { return Ok(()) };
                if self.staged != Some(mode) {
                    presenter.set_source_size(mode)?;
                    self.staged = Some(mode);
                }
                for rect in rects {
                    presenter.upload(*rect, shared.as_ref())?;
                    self.stats.uploaded_bytes_total += rect.area() * 4;
                }
                presenter.present_staging(shared.byte_order(), rects)?
            }
            ActiveSource::Scanout => match self.dmabuf.as_mut() {
                Some(_) if !presenter.supports_dmabuf() => {
                    // The buffer was queued while detached and this output cannot import it:
                    // give the output back to the windowed desktop instead of failing forever.
                    self.dmabuf = None;
                    self.scheduler.scanout_gone();
                    return Ok(());
                }
                Some((buffer, fence)) => {
                    let spent = presenter.present_dmabuf(buffer, fence.take(), rects)?;
                    self.stats.dmabuf_frames += 1;
                    spent
                }
                None => {
                    let Some(buffers) = self.buffers.as_ref() else { return Ok(()) };
                    presenter.present_buffer(buffers, frame.buffer, rects)?
                }
            },
        };
        self.stats.frames += 1;
        if frame.full {
            self.stats.full_frames += 1;
        }
        self.window.frames += 1;
        self.window.rects += rects.len() as u32;
        self.window.pixels += frame.damage.area();
        self.window.present_us_sum += spent as u64;
        self.window.present_us_max = self.window.present_us_max.max(spent);
        self.last_present_us = Some(now_us);
        Ok(())
    }

    fn roll_window(&mut self, now_us: u64) {
        let elapsed = now_us.saturating_sub(self.window.start_us);
        if elapsed < 1_000_000 {
            return;
        }
        let window = std::mem::take(&mut self.window);
        self.window.start_us = now_us;
        if elapsed >= 2_000_000 {
            // Nobody stepped the renderer for two seconds: the last full second had no frame.
            self.stats.fps = 0;
            self.stats.damage_rects_per_s = 0;
            self.stats.damage_pixels_per_s = 0;
            self.stats.damage_percent = 0.0;
            self.stats.present_us_avg = 0;
            self.stats.present_us_max = 0;
            return;
        }
        let mode = self.scheduler.mode();
        let screen = (mode.width as u64 * mode.height as u64).max(1);
        self.stats.fps = window.frames;
        self.stats.damage_rects_per_s = window.rects;
        self.stats.damage_pixels_per_s = window.pixels;
        self.stats.damage_percent =
            if window.frames == 0 { 0.0 } else { (window.pixels as f64 * 100.0 / (screen * window.frames as u64) as f64) as f32 };
        self.stats.present_us_avg = if window.frames == 0 { 0 } else { (window.present_us_sum / window.frames as u64) as u32 };
        self.stats.present_us_max = window.present_us_max;
    }

    pub fn record_pixel_check(&mut self, check: PixelCheck) {
        self.stats.pixel_check = Some(check);
    }

    pub fn stats(&mut self, now_us: u64) -> Stats {
        self.roll_window(now_us);
        let mode = self.scheduler.mode();
        let source = self.scheduler.active_source();
        let mut stats = self.stats.clone();
        stats.attached = self.presenter.is_some();
        stats.output_width = self.output.0;
        stats.output_height = self.output.1;
        stats.mode_width = mode.width;
        stats.mode_height = mode.height;
        stats.source = match source {
            ActiveSource::None => "none",
            ActiveSource::Windowed => "windowed",
            ActiveSource::Scanout => "scanout",
        };
        stats.transport = match source {
            ActiveSource::None => "none",
            ActiveSource::Windowed => transport_name(Transport::SharedMemory),
            ActiveSource::Scanout => transport_name(Transport::LinearDmabuf),
        };
        stats.idle_us = self.last_present_us.map(|last| now_us.saturating_sub(last));
        stats.gpu_bytes = self.gpu_bytes();
        stats.presenter_counters = self.presenter.as_ref().and_then(|presenter| presenter.counters()).and_then(|json| serde_json::from_str(&json).ok());
        stats
    }

    /// GPU memory by accounting: output swap chain and staging texture while attached, plus the
    /// scanout buffers while a guest holds them.
    pub fn gpu_bytes(&self) -> u64 {
        let pixels = |w: u32, h: u32| w as u64 * h as u64 * tier::BYTES_PER_PIXEL;
        let mode = self.scheduler.mode();
        let output = if self.presenter.is_some() { pixels(self.output.0, self.output.1) * tier::OUTPUT_BUFFERS } else { 0 };
        let staging = self.staged.map(|staged| pixels(staged.width, staged.height)).unwrap_or(0);
        // Scanout buffer count is not visible through the trait object; the engine adds it.
        let _ = mode;
        output + staging
    }

    /// CRC of the desktop as the X server holds it and as the blit reproduces it. Equal values
    /// prove the shared-memory path delivers the guest's pixels unchanged.
    pub fn verify_staging(&mut self) -> Result<StagingCheck, String> {
        let mode = self.scheduler.mode();
        let frame = self.frame.clone().ok_or("no windowed desktop")?;
        let source_crc = png::crc32_rgb(frame.pixels(), mode.width, mode.height, frame.stride_bytes(), frame.byte_order());
        let presenter = self.presenter.as_mut().ok_or("output is detached")?;
        if self.staged != Some(mode) {
            return Err("no frame has been presented in this mode yet".into());
        }
        // Bring the staging texture fully up to date first, so the comparison is not racing
        // against damage that has not been presented yet.
        presenter.upload(Rect::new(0, 0, mode.width, mode.height), frame.as_ref())?;
        let rgba = presenter.readback_staging(frame.byte_order(), mode)?;
        let presented_crc = png::crc32_rgb(&rgba, mode.width, mode.height, mode.width as usize * 4, ByteOrder::Rgba);
        // The guest may have drawn between the two reads; read the source again to tell.
        let source_after = png::crc32_rgb(frame.pixels(), mode.width, mode.height, frame.stride_bytes(), frame.byte_order());
        Ok(StagingCheck { source_crc, presented_crc, stable: source_crc == source_after, matches: source_crc == presented_crc, rgba })
    }

    pub fn readback_buffer(&mut self, index: u32) -> Result<Vec<u8>, String> {
        let mode = self.scheduler.mode();
        let buffers = self.buffers.clone().ok_or("no scanout buffers")?;
        let presenter = self.presenter.as_mut().ok_or("output is detached")?;
        presenter.readback_buffer(&buffers, index, mode)
    }

    pub fn shared_frame(&self) -> Option<Arc<dyn SharedFrame>> {
        self.frame.clone()
    }

    /// Index of the host scanout buffer the scheduler last flipped to (0 before any flip).
    pub fn current_scanout_index(&self) -> u32 {
        self.scheduler.scanout_buffer().unwrap_or(0)
    }

    /// The client-allocated buffer currently on screen, if that is what the output shows.
    pub fn current_dmabuf(&self) -> Option<Arc<DmabufBuffer>> {
        self.dmabuf.as_ref().map(|(buffer, _)| buffer.clone())
    }

    /// What the blit produces for the client buffer on screen (tight RGBA), with its size.
    pub fn readback_dmabuf(&mut self) -> Result<(Vec<u8>, u32, u32), String> {
        let buffer = self.current_dmabuf().ok_or("no client dma-buf is being presented")?;
        let presenter = self.presenter.as_mut().ok_or("output is detached")?;
        Ok((presenter.readback_dmabuf(&buffer)?, buffer.width, buffer.height))
    }

    /// What the blit produces for scanout buffer `index` of the current set, with its size.
    pub fn readback_scanout(&mut self, index: u32) -> Result<(Vec<u8>, u32, u32), String> {
        let mode = self.scheduler.mode();
        Ok((self.readback_buffer(index)?, mode.width, mode.height))
    }
}

pub struct StagingCheck {
    pub source_crc: u32,
    pub presented_crc: u32,
    /// The source did not change while it was being compared.
    pub stable: bool,
    pub matches: bool,
    /// The presenter's readback, tight RGBA.
    pub rgba: Vec<u8>,
}

fn transport_name(transport: Transport) -> &'static str {
    match transport {
        Transport::SharedMemory => "shared-memory (damage upload)",
        Transport::LinearDmabuf => "linear dma-buf (zero copy)",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Mutex;

    /// Counts live presenters, i.e. live GPU contexts.
    static LIVE: AtomicUsize = AtomicUsize::new(0);
    static SERIAL: Mutex<()> = Mutex::new(());

    #[derive(Default)]
    struct Log {
        uploads: Vec<Rect>,
        presents: usize,
        buffer_presents: Vec<u32>,
        source_sizes: Vec<Mode>,
        broken: bool,
        /// Behaves like the Vulkan presenter: client dma-bufs can be imported.
        imports_dmabuf: bool,
        /// (buffer key, a fence came with the frame) per presented client buffer.
        dmabuf_presents: Vec<(u64, bool)>,
    }

    struct Fake {
        log: Arc<Mutex<Log>>,
        staging: Vec<u8>,
        mode: Mode,
    }

    impl Presenter for Fake {
        type Window = Option<Arc<Mutex<Log>>>;
        type Buffers = Vec<Vec<u8>>;

        fn create(window: Self::Window, _width: u32, _height: u32) -> Result<Self, String> {
            let log = window.ok_or("surface was already released")?;
            LIVE.fetch_add(1, Ordering::SeqCst);
            Ok(Fake { log, staging: Vec::new(), mode: Mode::new(0, 0) })
        }

        fn info(&self) -> String {
            "fake".into()
        }

        fn set_source_size(&mut self, mode: Mode) -> Result<(), String> {
            self.mode = mode;
            self.staging = vec![0; (mode.width * mode.height * 4) as usize];
            self.log.lock().unwrap().source_sizes.push(mode);
            Ok(())
        }

        fn upload(&mut self, rect: Rect, frame: &dyn SharedFrame) -> Result<(), String> {
            let stride = frame.stride_bytes();
            for y in rect.y..rect.bottom() {
                let from = y as usize * stride + rect.x as usize * 4;
                let to = (y * self.mode.width + rect.x) as usize * 4;
                self.staging[to..to + rect.w as usize * 4].copy_from_slice(&frame.pixels()[from..from + rect.w as usize * 4]);
            }
            self.log.lock().unwrap().uploads.push(rect);
            Ok(())
        }

        fn present_staging(&mut self, _order: ByteOrder, _damage: &[Rect]) -> Result<u32, String> {
            if self.log.lock().unwrap().broken {
                return Err("EGL_BAD_SURFACE".into());
            }
            self.log.lock().unwrap().presents += 1;
            Ok(500)
        }

        fn present_buffer(&mut self, _buffers: &Self::Buffers, index: u32, _damage: &[Rect]) -> Result<u32, String> {
            self.log.lock().unwrap().buffer_presents.push(index);
            Ok(300)
        }

        fn kind(&self) -> &'static str {
            if self.log.lock().unwrap().imports_dmabuf {
                "vulkan"
            } else {
                "egl"
            }
        }

        fn supports_dmabuf(&self) -> bool {
            self.log.lock().unwrap().imports_dmabuf
        }

        fn present_dmabuf(&mut self, buffer: &DmabufBuffer, fence: Option<OwnedFd>, _damage: &[Rect]) -> Result<u32, String> {
            self.log.lock().unwrap().dmabuf_presents.push((buffer.key, fence.is_some()));
            Ok(250)
        }

        fn readback_staging(&mut self, order: ByteOrder, _mode: Mode) -> Result<Vec<u8>, String> {
            // What the blit shader does: swizzle to RGBA, force opaque alpha.
            let mut out = self.staging.clone();
            for pixel in out.chunks_exact_mut(4) {
                if order == ByteOrder::Bgra {
                    pixel.swap(0, 2);
                }
                pixel[3] = 255;
            }
            Ok(out)
        }

        fn readback_buffer(&mut self, buffers: &Self::Buffers, index: u32, _mode: Mode) -> Result<Vec<u8>, String> {
            Ok(buffers[index as usize].clone())
        }
    }

    impl Drop for Fake {
        fn drop(&mut self) {
            LIVE.fetch_sub(1, Ordering::SeqCst);
        }
    }

    /// A framebuffer with the X server's layout: BGRX, rows padded to a wider stride.
    struct Fb {
        pixels: Mutex<Vec<u8>>,
        stride: usize,
    }

    impl Fb {
        fn new(max_width: u32, height: u32) -> Arc<Fb> {
            let stride = max_width as usize * 4;
            let mut pixels = vec![0u8; stride * height as usize];
            for (index, byte) in pixels.iter_mut().enumerate() {
                *byte = (index * 31 % 251) as u8;
            }
            Arc::new(Fb { pixels: Mutex::new(pixels), stride })
        }
    }

    impl SharedFrame for Fb {
        fn pixels(&self) -> &[u8] {
            let guard = self.pixels.lock().unwrap();
            // SAFETY: test only; the vector is never resized after construction.
            unsafe { std::slice::from_raw_parts(guard.as_ptr(), guard.len()) }
        }
        fn stride_bytes(&self) -> usize {
            self.stride
        }
        fn byte_order(&self) -> ByteOrder {
            ByteOrder::Bgra
        }
    }

    const MODE: Mode = Mode::new(64, 36);

    fn desktop() -> (Renderer<Fake>, Arc<Mutex<Log>>, Arc<Fb>) {
        let mut renderer = Renderer::<Fake>::new(MODE);
        let fb = Fb::new(128, 72); // allocated for a larger maximum mode
        renderer.handle(Command::Windowed(Some((fb.clone(), MODE))));
        let log = Arc::new(Mutex::new(Log::default()));
        renderer.handle(Command::Attach { window: Some(log.clone()), width: 64, height: 36 });
        (renderer, log, fb)
    }

    #[test]
    fn a_static_desktop_costs_one_frame_then_nothing() {
        let _serial = SERIAL.lock().unwrap();
        let (mut renderer, log, _fb) = desktop();
        assert_eq!(renderer.step(0), None);
        assert_eq!(log.lock().unwrap().presents, 1);
        assert_eq!(log.lock().unwrap().uploads, vec![Rect::new(0, 0, 64, 36)]);
        for second in 1..=600u64 {
            assert_eq!(renderer.step(second * 1_000_000), None, "idle means: sleep until a command arrives");
        }
        let log = log.lock().unwrap();
        assert_eq!((log.presents, log.uploads.len()), (1, 1), "ten static minutes: no upload, no blit");
        let stats = renderer.stats(601_000_000);
        assert_eq!((stats.frames, stats.fps, stats.full_frames), (1, 0, 1));
        assert_eq!(stats.idle_us, Some(601_000_000));
    }

    #[test]
    fn only_damaged_rectangles_are_uploaded() {
        let _serial = SERIAL.lock().unwrap();
        let (mut renderer, log, _fb) = desktop();
        renderer.step(0);
        renderer.handle(Command::Damage(Rect::new(2, 3, 4, 5)));
        renderer.handle(Command::Damage(Rect::new(40, 20, 8, 8)));
        assert_eq!(renderer.step(1_000_000), None);
        let log = log.lock().unwrap();
        assert_eq!(log.presents, 2);
        assert_eq!(log.uploads[1..], [Rect::new(2, 3, 4, 5), Rect::new(40, 20, 8, 8)]);
        drop(log);
        let stats = renderer.stats(1_500_000);
        assert_eq!(stats.uploaded_bytes_total, (64 * 36 + 20 + 64) * 4);
        assert_eq!(stats.source, "windowed");
        assert_eq!(stats.transport, "shared-memory (damage upload)");
    }

    #[test]
    fn detach_releases_the_gpu_context_and_reattach_redraws_everything() {
        let _serial = SERIAL.lock().unwrap();
        let before = LIVE.load(Ordering::SeqCst);
        let (mut renderer, log, _fb) = desktop();
        renderer.step(0);
        assert_eq!(LIVE.load(Ordering::SeqCst), before + 1);
        assert!(renderer.gpu_bytes() > 0);

        renderer.handle(Command::Detach); // "Close Desktop (Keep Headless)"
        assert_eq!(LIVE.load(Ordering::SeqCst), before, "no GPU context while headless");
        assert_eq!(renderer.gpu_bytes(), 0);
        assert!(!renderer.attached());
        for ms in 0..2000u64 {
            renderer.handle(Command::Damage(Rect::new(0, 0, 64, 36))); // the desktop keeps running
            assert_eq!(renderer.step(1_000_000 + ms * 1000), None);
        }
        assert_eq!(log.lock().unwrap().presents, 1, "nothing was submitted while detached");

        let second = Arc::new(Mutex::new(Log::default()));
        renderer.handle(Command::Attach { window: Some(second.clone()), width: 64, height: 36 });
        renderer.step(10_000_000);
        let second = second.lock().unwrap();
        assert_eq!((second.presents, second.uploads.as_slice()), (1, &[Rect::new(0, 0, 64, 36)][..]));
        assert_eq!(second.source_sizes, vec![MODE], "the staging texture is recreated for the new context");
        drop(second);
        let stats = renderer.stats(10_000_001);
        assert_eq!((stats.attach_count, stats.detach_count, stats.full_frames), (2, 1, 2));
        drop(renderer);
        assert_eq!(LIVE.load(Ordering::SeqCst), before);
    }

    #[test]
    fn replacing_the_surface_never_holds_two_contexts() {
        let _serial = SERIAL.lock().unwrap();
        let before = LIVE.load(Ordering::SeqCst);
        let (mut renderer, _log, _fb) = desktop();
        let other = Arc::new(Mutex::new(Log::default()));
        renderer.handle(Command::Attach { window: Some(other), width: 128, height: 72 });
        assert_eq!(LIVE.load(Ordering::SeqCst), before + 1);
        // A Surface that is already gone leaves the renderer cleanly detached.
        renderer.handle(Command::Attach { window: None, width: 64, height: 36 });
        assert_eq!(LIVE.load(Ordering::SeqCst), before);
        assert!(!renderer.attached());
        let stats = renderer.stats(0);
        assert_eq!(stats.errors, 1);
        assert!(stats.last_error.contains("attach failed"));
        assert_eq!(renderer.step(1_000_000), None);
    }

    #[test]
    fn a_mode_switch_resizes_the_staging_texture_once() {
        let _serial = SERIAL.lock().unwrap();
        let (mut renderer, log, _fb) = desktop();
        renderer.step(0);
        let bigger = Mode::new(128, 72);
        renderer.handle(Command::Mode(bigger));
        renderer.step(1_000_000);
        renderer.handle(Command::Damage(Rect::new(100, 50, 10, 10)));
        renderer.step(2_000_000);
        let log = log.lock().unwrap();
        assert_eq!(log.source_sizes, vec![MODE, bigger]);
        assert_eq!(log.uploads, vec![Rect::new(0, 0, 64, 36), Rect::new(0, 0, 128, 72), Rect::new(100, 50, 10, 10)]);
    }

    #[test]
    fn the_presented_desktop_matches_the_x_framebuffer() {
        let _serial = SERIAL.lock().unwrap();
        let (mut renderer, _log, fb) = desktop();
        assert!(renderer.verify_staging().is_err(), "nothing presented yet");
        renderer.step(0);
        let check = renderer.verify_staging().unwrap();
        assert!(check.matches && check.stable);
        assert_eq!(check.source_crc, check.presented_crc);
        assert_eq!(check.rgba.len(), 64 * 36 * 4);
        // First pixel: framebuffer bytes B,G,R,X = 0,31,62,93 -> RGBA 62,31,0,255.
        assert_eq!(&check.rgba[..4], &[62, 31, 0, 255]);

        // The guest draws; before the damage is presented the staging texture is stale, and the
        // check brings it up to date itself.
        fb.pixels.lock().unwrap()[5] ^= 0xFF;
        let after = renderer.verify_staging().unwrap();
        assert!(after.matches);
        assert_ne!(after.source_crc, check.source_crc);
    }

    #[test]
    fn scanout_frames_are_presented_without_any_upload() {
        let _serial = SERIAL.lock().unwrap();
        let (mut renderer, log, _fb) = desktop();
        renderer.step(0);
        let buffers = Arc::new(vec![vec![1u8; 64 * 36 * 4], vec![2u8; 64 * 36 * 4]]);
        renderer.handle(Command::ScanoutBuffers(buffers, MODE));
        renderer.handle(Command::Flip { buffer: 1, damage: Rect::new(0, 0, 64, 36) });
        renderer.step(1_000_000);
        renderer.handle(Command::Flip { buffer: 0, damage: Rect::new(0, 0, 8, 8) });
        renderer.step(2_000_000);
        {
            let log = log.lock().unwrap();
            assert_eq!(log.buffer_presents, vec![1, 0]);
            assert_eq!(log.uploads.len(), 1, "only the desktop's first frame was ever uploaded");
        }
        let stats = renderer.stats(2_000_001);
        assert_eq!((stats.source, stats.transport), ("scanout", "linear dma-buf (zero copy)"));
        assert_eq!(renderer.readback_buffer(1).unwrap()[0], 2);

        renderer.handle(Command::ScanoutGone);
        renderer.step(3_000_000);
        assert_eq!(log.lock().unwrap().presents, 2, "the desktop takes the output back with a full frame");
        assert!(renderer.readback_buffer(0).is_err());
    }

    #[test]
    fn an_output_that_keeps_failing_is_detached() {
        let _serial = SERIAL.lock().unwrap();
        let before = LIVE.load(Ordering::SeqCst);
        let (mut renderer, log, _fb) = desktop();
        renderer.step(0);
        // The consumer of the Surface died: every present fails from now on.
        log.lock().unwrap().broken = true;
        let mut now = 1_000_000;
        renderer.handle(Command::Damage(Rect::new(0, 0, 4, 4)));
        for _ in 0..MAX_CONSECUTIVE_FAILURES {
            assert!(renderer.attached());
            renderer.step(now);
            now += 1_000_000;
        }
        assert!(!renderer.attached(), "the presenter is dropped instead of failing forever");
        assert_eq!(LIVE.load(Ordering::SeqCst), before);
        let stats = renderer.stats(now);
        assert_eq!(stats.errors, MAX_CONSECUTIVE_FAILURES as u64);
        assert!(stats.last_error.contains("output lost"));
        renderer.handle(Command::Damage(Rect::new(0, 0, 4, 4)));
        assert_eq!(renderer.step(now + 1_000_000), None);
    }

    #[test]
    fn flips_without_buffers_are_ignored() {
        let _serial = SERIAL.lock().unwrap();
        let (mut renderer, log, _fb) = desktop();
        renderer.step(0);
        renderer.handle(Command::Flip { buffer: 0, damage: Rect::new(0, 0, 64, 36) });
        assert_eq!(renderer.step(1_000_000), None);
        assert!(log.lock().unwrap().buffer_presents.is_empty());
        assert_eq!(renderer.stats(1_000_001).source, "windowed");
    }

    #[test]
    fn per_second_statistics_roll_over() {
        let _serial = SERIAL.lock().unwrap();
        let (mut renderer, _log, _fb) = desktop();
        renderer.step(0);
        // 50 frames in the first second, each damaging a quarter of the screen.
        for frame in 1..=50u64 {
            renderer.handle(Command::Damage(Rect::new(0, 0, 32, 18)));
            renderer.step(frame * 20_000);
        }
        let stats = renderer.stats(1_000_100);
        assert_eq!(stats.fps, 50);
        assert_eq!(stats.damage_rects_per_s, 50);
        assert_eq!(stats.present_us_avg, 500);
        assert!((stats.damage_percent - 26.5).abs() < 1.0, "{}", stats.damage_percent);
        // Three quiet seconds later the rates read zero while totals stay.
        let later = renderer.stats(4_100_000);
        assert_eq!((later.fps, later.damage_pixels_per_s), (0, 0));
        assert_eq!(later.frames, 51);
        assert_eq!(later.gpu_budget_bytes, 200 * 1024 * 1024);
    }

    fn client_buffer(width: u32, height: u32) -> Arc<DmabufBuffer> {
        use crate::dmabuf::DRM_FORMAT_XRGB8888;
        let fd: OwnedFd = std::fs::File::open("/dev/null").unwrap().into();
        Arc::new(DmabufBuffer::new(fd, width, height, width * 4, 0, DRM_FORMAT_XRGB8888, width as u64 * height as u64 * 4).unwrap())
    }

    fn fence() -> Option<OwnedFd> {
        Some(std::fs::File::open("/dev/null").unwrap().into())
    }

    #[test]
    fn a_client_dmabuf_is_presented_without_any_upload() {
        let _guard = SERIAL.lock().unwrap();
        let (mut renderer, log, _fb) = desktop();
        log.lock().unwrap().imports_dmabuf = true;
        renderer.handle(Command::Attach { window: Some(log.clone()), width: 64, height: 32 });
        renderer.step(0);
        let uploads = log.lock().unwrap().uploads.len();
        let uploaded = renderer.stats(0).uploaded_bytes_total;

        // A stock swapchain cycles through its own buffers; each flip is one draw, no upload.
        let (first, second) = (client_buffer(64, 32), client_buffer(64, 32));
        let mut now = 20_000;
        for buffer in [&first, &second, &first, &second] {
            renderer.handle(Command::Dmabuf { buffer: buffer.clone(), fence: fence(), damage: Rect::new(0, 0, 64, 32) });
            renderer.step(now);
            now += 20_000;
        }
        let stats = renderer.stats(now);
        assert_eq!(log.lock().unwrap().dmabuf_presents, vec![(first.key, true), (second.key, true), (first.key, true), (second.key, true)]);
        assert_eq!(log.lock().unwrap().uploads.len(), uploads, "no rectangle was uploaded for the client's frames");
        assert_eq!(stats.uploaded_bytes_total, uploaded, "no byte went through the CPU");
        assert_eq!(stats.dmabuf_frames, 4);
        assert_eq!(stats.presenter_kind, "vulkan");
        assert_eq!(stats.source, "scanout");
        assert_eq!(renderer.current_dmabuf().map(|buffer| buffer.key), Some(second.key));
    }

    #[test]
    fn the_fence_of_a_frame_is_handed_over_exactly_once() {
        let _guard = SERIAL.lock().unwrap();
        let (mut renderer, log, _fb) = desktop();
        log.lock().unwrap().imports_dmabuf = true;
        renderer.handle(Command::Attach { window: Some(log.clone()), width: 64, height: 32 });
        renderer.step(0);
        let buffer = client_buffer(64, 32);
        renderer.handle(Command::Dmabuf { buffer: buffer.clone(), fence: fence(), damage: Rect::new(0, 0, 64, 32) });
        renderer.step(20_000);
        // The output is re-attached: the same buffer is drawn again, its fence long consumed.
        renderer.handle(Command::Attach { window: Some(log.clone()), width: 64, height: 32 });
        renderer.step(40_000);
        assert_eq!(log.lock().unwrap().dmabuf_presents, vec![(buffer.key, true), (buffer.key, false)]);
    }

    #[test]
    fn a_presenter_without_dmabuf_import_never_receives_one() {
        let _guard = SERIAL.lock().unwrap();
        let (mut renderer, log, _fb) = desktop();
        // The EGL presenter: attached first, then a client buffer arrives.
        renderer.handle(Command::Attach { window: Some(log.clone()), width: 64, height: 32 });
        renderer.step(0);
        renderer.handle(Command::Dmabuf { buffer: client_buffer(64, 32), fence: fence(), damage: Rect::new(0, 0, 64, 32) });
        assert!(renderer.current_dmabuf().is_none(), "refused at the door");
        renderer.step(20_000);
        assert!(log.lock().unwrap().dmabuf_presents.is_empty());
        assert_eq!(renderer.stats(20_000).source, "windowed");

        // Queued while detached, then an EGL output is attached: the windowed desktop keeps
        // the output and nothing fails.
        renderer.handle(Command::Detach);
        renderer.handle(Command::Dmabuf { buffer: client_buffer(64, 32), fence: None, damage: Rect::new(0, 0, 64, 32) });
        renderer.handle(Command::Attach { window: Some(log.clone()), width: 64, height: 32 });
        for step in 0..5 {
            renderer.step(100_000 + step * 20_000);
        }
        assert!(renderer.attached(), "the output was not treated as lost");
        assert!(log.lock().unwrap().dmabuf_presents.is_empty());
        assert_eq!(renderer.stats(300_000).source, "windowed");
        assert_eq!(renderer.stats(300_000).errors, 0);
    }

    #[test]
    fn a_client_dmabuf_gives_the_output_back_when_it_goes_away() {
        let _guard = SERIAL.lock().unwrap();
        let (mut renderer, log, _fb) = desktop();
        log.lock().unwrap().imports_dmabuf = true;
        renderer.handle(Command::Attach { window: Some(log.clone()), width: 64, height: 32 });
        renderer.step(0);
        renderer.handle(Command::Dmabuf { buffer: client_buffer(64, 32), fence: None, damage: Rect::new(0, 0, 64, 32) });
        renderer.step(20_000);
        let presents = log.lock().unwrap().presents;
        renderer.handle(Command::ScanoutGone);
        renderer.step(40_000);
        assert!(renderer.current_dmabuf().is_none());
        assert_eq!(log.lock().unwrap().presents, presents + 1, "one full frame of the windowed desktop");
        assert_eq!(renderer.stats(40_000).source, "windowed");
    }
}
