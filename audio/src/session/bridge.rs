//! Device-process boundary. Only stereo PCM and integer fences cross it.
//! No user code, allocator, pipe or device driver on the opposite side.
#[path = "../realtime/ring.rs"]
mod realtime;

use super::*;
use std::{
    env,
    process::Stdio,
    sync::atomic::AtomicUsize,
    thread,
    time::{Duration, Instant},
};

const CAP: usize = 16384;
const MAGIC: u64 = u64::from_be_bytes(*b"PHLPOUT3");
/// Audio kept queued while a route plays, like a DAW's playback buffer.
/// Stopped output keeps only the request margin, so Play stays prompt.
/// A start never waits for it: the device skips to the start instead.
const LEAD_MS: u64 = 40;
#[repr(C)]
struct Shared {
    version: AtomicU64,
    epoch: AtomicU64,
    ready: AtomicU64,
    read: AtomicU64,
    write: AtomicU64,
    size: AtomicU64,
    underrun: AtomicU64,
    denied: AtomicU64,
    skip: AtomicU64,
    // SAFETY: The latest start the device skipped to, stored before its read head.
    jumped: AtomicU64,
    samples: [[AtomicU64; 2]; CAP],
}
const SIZE: usize = std::mem::size_of::<Shared>();
pub(super) struct Link {
    name: String,
    ptr: *mut Shared,
    busy: AtomicBool,
    lead: AtomicUsize,
    #[cfg(feature = "device-bench")]
    render_ns: std::sync::OnceLock<Box<[AtomicU64]>>,
    #[cfg(feature = "device-bench")]
    preroll: [AtomicU64; 4],
    #[cfg(test)]
    settled: [AtomicU64; 2],
    #[cfg(test)]
    pause_refill: AtomicBool,
    #[cfg(unix)]
    owner: bool,
    #[cfg(windows)]
    handle: windows_sys::Win32::Foundation::HANDLE,
}
// SAFETY: naturally aligned shared pages contain only atomic words. All
//   bit patterns including zero are valid and the address stays mapped until
//   the final local Arc drops. Neither process ever stores a pointer there.
unsafe impl Send for Link {}
unsafe impl Sync for Link {}

#[cfg(feature = "device-bench")]
impl Stop {
    /// Number of latency-compensation steps, total and maximum step time,
    /// and wall time from the first step through the first queued PCM block.
    /// Times are in nanoseconds, including steps that produce no audio.
    pub fn device_preroll(&self) -> Option<(u64, u64, u64, u64)> {
        let link = self.0.link.get()?;
        let [steps, total, peak, first] = &link.preroll;
        Some((
            steps.load(SeqCst),
            total.load(SeqCst),
            peak.load(SeqCst),
            first.load(SeqCst),
        ))
    }

    /// Largest callback request in frames and the first 8192 active render times.
    /// Includes individual latency-compensation steps before audible PCM.
    /// These are producer measurements. The device can consume several blocks at once.
    pub fn device_timings(&self) -> Option<(u64, Vec<u64>)> {
        let link = self.0.link.get()?;
        let frames = link.data().size.load(SeqCst);
        let times = link
            .render_ns
            .get()?
            .iter()
            .map(|ns| ns.load(std::sync::atomic::Ordering::Relaxed))
            .take_while(|&ns| ns > 0)
            .collect();
        Some((frames, times))
    }
}

impl Link {
    fn data(&self) -> &Shared {
        unsafe { &*self.ptr }
    }
    pub(super) fn fence(&self, next: u64) {
        self.data().epoch.fetch_max(next, SeqCst);
    }
    fn target(&self, size: usize, block: usize, playing: bool) -> usize {
        let lead = if playing { self.lead.load(SeqCst) } else { 0 };
        (size + 2 * block).max(lead)
    }
    pub(super) fn burst(&self, block: usize) -> usize {
        let size = self.data().size.load(SeqCst).min(CAP as u64) as usize;
        if self.data().read.load(SeqCst) == 0 {
            CAP / block * block
        } else {
            // SAFETY: Pin the playing lead. The final block can straddle the ring
            //   boundary. Its tail stays in the producer's buffer but needs
            //   source pages now.
            self.target(size, block, true)
                .min(CAP)
                .next_multiple_of(block)
        }
    }
    #[cfg(test)]
    fn settled(&self) -> (u64, u64) {
        (self.settled[0].load(SeqCst), self.settled[1].load(SeqCst))
    }
    fn create() -> Result<Self> {
        Self::map(
            format!("pl{}", &uuid::Uuid::new_v4().simple().to_string()[..24]),
            true,
        )
    }
    #[cfg(windows)]
    fn map(name: String, create: bool) -> Result<Self> {
        use windows_sys::Win32::{Foundation::*, System::Memory::*};
        let key: Vec<u16> = name.encode_utf16().chain([0]).collect();
        // SAFETY: NUL-terminated key, paging-file backed region. Keep a
        //   named handle open so a subsequently launched child can attach.
        unsafe {
            let handle = if create {
                CreateFileMappingW(
                    INVALID_HANDLE_VALUE,
                    std::ptr::null(),
                    PAGE_READWRITE,
                    0,
                    SIZE as u32,
                    key.as_ptr(),
                )
            } else {
                OpenFileMappingW(FILE_MAP_ALL_ACCESS, 0, key.as_ptr())
            };
            if handle.is_null() {
                return Err(std::io::Error::last_os_error().into());
            }
            let _close = scopeguard::guard(handle, |h| {
                CloseHandle(h);
            });
            ensure!(
                !create || GetLastError() != ERROR_ALREADY_EXISTS,
                "device mapping collision"
            );
            let ptr = MapViewOfFile(handle, FILE_MAP_ALL_ACCESS, 0, 0, SIZE)
                .Value
                .cast::<Shared>();
            if ptr.is_null() {
                return Err(std::io::Error::last_os_error().into());
            }
            Ok(Self {
                name,
                ptr,
                busy: AtomicBool::new(false),
                lead: AtomicUsize::new(0),
                #[cfg(feature = "device-bench")]
                render_ns: Default::default(),
                #[cfg(feature = "device-bench")]
                preroll: Default::default(),
                #[cfg(test)]
                settled: Default::default(),
                #[cfg(test)]
                pause_refill: AtomicBool::new(false),
                handle: scopeguard::ScopeGuard::into_inner(_close),
            })
        }
    }
    #[cfg(unix)]
    fn map(name: String, create: bool) -> Result<Self> {
        let key = std::ffi::CString::new(format!("/{name}"))?;
        // SAFETY: the owner creates an exclusive zero-filled mapping. The
        //   child checks its length before mapping, never resizes it.
        unsafe {
            let flags = libc::O_RDWR
                | if create {
                    libc::O_CREAT | libc::O_EXCL
                } else {
                    0
                };
            let fd = libc::shm_open(key.as_ptr(), flags, 0o600);
            if fd < 0 {
                return Err(std::io::Error::last_os_error().into());
            }
            let _close = scopeguard::guard(fd, |f| {
                libc::close(f);
            });
            let unlink = scopeguard::guard((), |_| {
                if create {
                    libc::shm_unlink(key.as_ptr());
                }
            });
            // EXTERNAL: Darwin reports a POSIX shared memory object's length rounded
            //   up to the host page size. Keep the exact length check on both
            //   ends, without assuming the same page size on Intel and Arm.
            let extent = SIZE;
            #[cfg(target_os = "macos")]
            let extent = {
                let page = libc::sysconf(libc::_SC_PAGESIZE);
                ensure!(page > 0, "cannot determine audio mapping page size");
                extent.next_multiple_of(page as usize)
            };
            if create && libc::ftruncate(fd, extent as _) != 0 {
                return Err(std::io::Error::last_os_error().into());
            }
            let mut stat: libc::stat = std::mem::zeroed();
            ensure!(
                libc::fstat(fd, &mut stat) == 0 && stat.st_size == extent as libc::off_t,
                "invalid device mapping"
            );
            let ptr = libc::mmap(
                std::ptr::null_mut(),
                SIZE,
                libc::PROT_READ | libc::PROT_WRITE,
                libc::MAP_SHARED,
                fd,
                0,
            );
            if ptr == libc::MAP_FAILED {
                return Err(std::io::Error::last_os_error().into());
            }
            scopeguard::ScopeGuard::into_inner(unlink);
            Ok(Self {
                name,
                ptr: ptr.cast(),
                owner: create,
                busy: AtomicBool::new(false),
                lead: AtomicUsize::new(0),
                #[cfg(feature = "device-bench")]
                render_ns: Default::default(),
                #[cfg(feature = "device-bench")]
                preroll: Default::default(),
                #[cfg(test)]
                settled: Default::default(),
                #[cfg(test)]
                pause_refill: AtomicBool::new(false),
            })
        }
    }
}
impl Drop for Link {
    fn drop(&mut self) {
        #[cfg(windows)]
        unsafe {
            use windows_sys::Win32::System::Memory::*;
            UnmapViewOfFile(MEMORY_MAPPED_VIEW_ADDRESS {
                Value: self.ptr.cast(),
            });
            windows_sys::Win32::Foundation::CloseHandle(self.handle);
        }
        #[cfg(unix)]
        unsafe {
            libc::munmap(self.ptr.cast(), SIZE);
            if self.owner {
                libc::shm_unlink(
                    std::ffi::CString::new(format!("/{}", self.name))
                        .unwrap()
                        .as_ptr(),
                );
            }
        }
    }
}

#[derive(Clone)]
pub struct Receiver {
    link: Arc<Link>,
    request: u64,
    priming: bool,
}
impl Receiver {
    pub fn connect() -> Result<(Self, u32)> {
        let mut args = env::args().skip(2);
        let key = args.next().context("missing device mapping")?;
        Ok((
            Self::attach(key)?,
            args.next().context("missing rate")?.parse()?,
        ))
    }
    fn attach(key: String) -> Result<Self> {
        ensure!(
            key.len() == 26
                && key.starts_with("pl")
                && key[2..].bytes().all(|x| x.is_ascii_hexdigit()),
            "invalid device mapping"
        );
        let link = Arc::new(Link::map(key, false)?);
        ensure!(
            link.data().version.load(SeqCst) == MAGIC,
            "device protocol mismatch"
        );
        Ok(Self {
            link,
            request: 0,
            priming: true,
        })
    }
    pub fn ready(&self) {
        self.link.data().ready.store(1, SeqCst);
    }
    /// Report a device thread left at normal priority. Never called from
    /// the device callback.
    pub fn realtime_denied(&self) {
        self.link.data().denied.store(1, SeqCst);
    }
}

const GROUP: u64 = 512;

/// The peaks of rendered blocks, held until the device has played their
/// frames, so the meters follow what is heard as the status does. Blocks
/// of one start share a slot until it covers `GROUP` frames, so a queue
/// allocated once covers the whole ring at any block size.
struct Heard {
    queue: std::collections::VecDeque<Slot>,
    free: Vec<Box<[Stereo]>>,
}
struct Slot {
    /// The output clock at the slot's first frame and after its last.
    span: [u64; 2],
    epoch: Option<u64>,
    used: usize,
    peaks: Box<[Stereo]>,
}
impl Heard {
    fn new() -> Self {
        let cap = CAP / GROUP as usize + 8;
        let free = (0..cap)
            .map(|_| vec![[0.; 2]; MAX_BUSES].into_boxed_slice())
            .collect();
        Self {
            queue: std::collections::VecDeque::with_capacity(cap),
            free,
        }
    }
    /// Keep the peaks of the block of `frames` that the engine just
    /// rendered. A full queue extends its newest slot instead of growing.
    /// A start begins a slot, so the device can skip what came before it.
    fn render(&mut self, e: &mut Engine, frames: usize) {
        let end = e.state.clock;
        let epoch = e.played_epoch;
        let started = e.state.started_at;
        let full = self.free.is_empty();
        if !self.queue.back().is_some_and(|s| {
            full || (s.epoch == epoch && s.span[1] - s.span[0] < GROUP && s.span[0] >= started)
        }) {
            let peaks = self.free.pop().unwrap();
            self.queue.push_back(Slot {
                span: [end - frames as u64, end],
                epoch,
                used: 0,
                peaks,
            });
        }
        let slot = self.queue.back_mut().unwrap();
        slot.span[1] = end;
        e.take_peaks(|bus, [l, r]| {
            if l > 0. || r > 0. {
                slot.used = slot.used.max(bus + 1);
                let p = &mut slot.peaks[bus];
                *p = [p[0].max(l), p[1].max(r)];
            }
        });
    }
    fn recycle(&mut self) {
        if let Some(mut slot) = self.queue.pop_front() {
            slot.peaks[..slot.used].fill([0.; 2]);
            self.free.push(slot.peaks);
        }
    }
    fn consume(&mut self, read: u64, epoch: u64, meters: &driver::Peaks) {
        while let Some(slot) = self.queue.front().filter(|s| s.span[1] <= read) {
            if slot.epoch == Some(epoch) {
                for (bus, peak) in slot.peaks[..slot.used].iter().enumerate() {
                    meters.add(bus, *peak);
                }
            }
            self.recycle();
        }
    }
    fn skip(&mut self, to: u64) {
        while self.queue.front().is_some_and(|s| s.span[1] <= to) {
            self.recycle();
        }
    }
}

fn enqueue(d: &Shared, epoch: u64, pcm: &[Stereo]) {
    let start = d.write.load(SeqCst);
    for (i, x) in pcm.iter().enumerate() {
        let cell = &d.samples[(start as usize + i) % CAP];
        cell[0].store(epoch, SeqCst);
        cell[1].store(bytemuck::cast(*x), SeqCst);
    }
    d.write.store(start + pcm.len() as u64, SeqCst);
}

/// Request real-time scheduling for the calling thread. Without D-Bus the
/// Linux request is a successful no-op, so only Windows (MMCSS) and Apple
/// platforms (time-constraint threads) count as promoted.
pub(super) fn promote(block: usize, rate: u32) -> Option<impl Drop> {
    if cfg!(any(windows, target_vendor = "apple")) {
        let handle =
            audio_thread_priority::promote_current_thread_to_real_time(block as u32, rate).ok()?;
        Some(scopeguard::guard(handle, |h| {
            let _ = audio_thread_priority::demote_current_thread_from_real_time(h);
        }))
    } else {
        None
    }
}

/// A gap in the producer's own polling can mean the machine was asleep.
/// On wake the device callback may resume after this worker does.
struct OutputWatchdog {
    polled: Instant,
    progress: Instant,
}
impl OutputWatchdog {
    fn new(now: Instant) -> Self {
        Self {
            polled: now,
            progress: now,
        }
    }

    fn stalled(&mut self, now: Instant, advanced: bool) -> bool {
        const TIMEOUT: Duration = Duration::from_secs(3);
        if advanced || now.duration_since(self.polled) >= TIMEOUT {
            self.progress = now;
        }
        self.polled = now;
        now.duration_since(self.progress) > TIMEOUT
    }
}

pub(super) fn start(
    rate: u32,
    block: usize,
    e: Engine,
    feedback: Arc<driver::Feedback>,
    binary: Option<std::path::PathBuf>,
) -> Result<JoinHandle<()>> {
    let path = if let Some(path) = binary.or_else(|| env::var_os("PHILOOP_OUTPUT").map(Into::into))
    {
        path
    } else {
        crate::bundled("philoop-output")?
    };
    start_with(rate, block, e, feedback, |name| {
        let mut child = crate::helper(path);
        child
            .arg("philoop-output-v1")
            .arg(name)
            .arg(rate.to_string());
        child
    })
}

fn start_with(
    rate: u32,
    block: usize,
    mut e: Engine,
    feedback: Arc<driver::Feedback>,
    launch: impl FnOnce(&str) -> std::process::Command,
) -> Result<JoinHandle<()>> {
    let slot = &e.stop.0.link;
    if slot.get().is_none() {
        let _ = slot.set(Arc::new(Link::create()?));
    }
    let link = slot.get().unwrap().clone();
    ensure!(
        !link.busy.swap(true, SeqCst),
        "device output already attached to this Stop handle"
    );
    let lease = scopeguard::guard(link, |l| l.busy.store(false, SeqCst));
    lease.fence(e.stop.epoch());
    let lead = (rate as u64 * LEAD_MS).div_ceil(1000) as usize;
    lease.lead.store(lead.next_multiple_of(block), SeqCst);
    let d = lease.data();
    d.version.store(MAGIC, SeqCst);
    for f in [
        &d.read,
        &d.write,
        &d.ready,
        &d.underrun,
        &d.size,
        &d.denied,
        &d.skip,
        &d.jumped,
    ] {
        f.store(0, SeqCst);
    }
    e.preroll = preroll::Pool::new(rate, block);
    let mut buf = vec![[0.; 2]; block];
    let mut replies = std::collections::VecDeque::with_capacity(CAP / block + 2);
    let mut heard = Heard::new();
    while d.write.load(SeqCst) < 2048 {
        e.process(&mut buf);
        enqueue(d, e.state.epoch, &buf);
        replies.push_back((e.state, e.started, e.played_epoch));
        heard.render(&mut e, block);
    }
    let child = launch(&lease.name)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .spawn()
        .context("start matching philoop-output (set PHILOOP_OUTPUT)")?;
    let mut child = scopeguard::guard(child, |mut c| {
        let _ = c.kill();
        let _ = c.wait();
    });
    let begin = Instant::now();
    while d.ready.load(SeqCst) == 0 {
        ensure!(
            child.try_wait()?.is_none(),
            "audio output process exited at startup"
        );
        ensure!(
            begin.elapsed() < Duration::from_secs(10),
            "audio device startup timeout"
        );
        thread::sleep(Duration::from_millis(1));
    }
    Ok(thread::Builder::new()
        .name("philoop-output".into())
        .spawn(move || {
            let _guard = scopeguard::guard((), |_| feedback.failed.store(true, SeqCst));
            #[cfg(feature = "device-bench")]
            let mut first_render = None;
            #[cfg(feature = "device-bench")]
            let mut samples = {
                for value in &lease.preroll {
                    value.store(0, SeqCst);
                }
                let times = lease.render_ns.get_or_init(|| {
                    std::iter::repeat_with(AtomicU64::default)
                        .take(8192)
                        .collect()
                });
                for ns in times {
                    ns.store(0, std::sync::atomic::Ordering::Relaxed);
                }
                times.iter()
            };
            let promoted = promote(block, rate);
            let d = lease.data();
            let mut last = 0;
            let mut watchdog = OutputWatchdog::new(Instant::now());
            let mut applied = feedback.read();
            let mut tail = block;
            let (mut silent, mut dropouts) = (0, 0);
            let mut realtime = None;
            let (mut cut, mut skipped) = (None, None);
            let publish = |applied: &(Status, u64), silent: u64, dropouts: u64, realtime: bool| {
                let mut s = applied.0;
                s.gaps += silent;
                s.misses += dropouts;
                s.realtime = realtime;
                feedback.write(s, applied.1);
            };
            while !feedback.quit.load(SeqCst) {
                let read = d.read.load(SeqCst);
                let mut advanced = read != last;
                if advanced {
                    last = read;
                    let current = d.epoch.load(SeqCst);
                    while replies.front().is_some_and(|(s, _, _)| s.clock <= read) {
                        let (mut state, started, played_epoch) = replies.pop_front().unwrap();
                        if played_epoch != Some(current) {
                            state.playing = false;
                            state.position = applied.0.position;
                            state.visit = applied.0.visit;
                            state.iteration = applied.0.iteration;
                            state.started_at = applied.0.started_at;
                            state.repeat = applied.0.repeat;
                        }
                        applied = (state, started);
                    }
                    if applied.0.epoch != current {
                        applied.0.epoch = current;
                        applied.0.playing = false;
                    }
                    if let Some(at) = skipped.filter(|&at| read >= at) {
                        if d.jumped.load(SeqCst) == at {
                            heard.skip(at);
                        }
                        skipped = None;
                    }
                    // SAFETY: Before the status, so a reader that sees this clock
                    //   finds its peaks.
                    heard.consume(read, current, &feedback.peaks);
                }
                // SAFETY: Load the shortage total before the request size. The
                //   receiver stores them in the opposite order.
                let underrun = d.underrun.load(SeqCst);
                let size = d.size.load(SeqCst);
                let now = promoted.is_some() && d.denied.load(SeqCst) == 0;
                let limit = if read == 0 { CAP / block * block } else { CAP };
                if size > limit as u64 {
                    applied.0.gaps += size;
                    applied.0.failed = true;
                    applied.0.fault = Some(Fault::Underrun);
                    applied.0.fault_at = read;
                    applied.0.misses += 1;
                    publish(&applied, silent, dropouts, now);
                    break;
                }
                if underrun != silent {
                    silent = underrun;
                    dropouts += 1;
                    advanced = true;
                }
                if advanced || realtime != Some(now) {
                    realtime = Some(now);
                    publish(&applied, silent, dropouts, now);
                }
                if !matches!(child.try_wait(), Ok(None))
                    || watchdog.stalled(Instant::now(), advanced)
                {
                    break;
                }
                if e.horizon.pending() {
                    e.accept();
                }
                if let Some(at) = e.cut.take() {
                    cut = Some(at);
                }
                let write = d.write.load(SeqCst);
                let queued = write - read;
                let available = CAP - queued as usize;
                if let Some(at) = cut {
                    let ready = write >= at + size
                        && (write >= at + size + 2 * block as u64 || available < block);
                    if read >= at {
                        cut = None;
                    } else if ready {
                        d.skip.store(at, SeqCst);
                        (cut, skipped) = (None, Some(at));
                    }
                }
                let head = cut.or(skipped).map_or(read, |at: u64| at.max(read));
                let ahead = write.saturating_sub(head);
                let target = lease.target(size as usize, block, e.state.playing) as u64;
                #[cfg(test)]
                if lease.pause_refill.load(SeqCst) {
                    thread::sleep(Duration::from_micros(250));
                    continue;
                }
                if tail < block && available > 0 {
                    let end = (tail + available).min(block);
                    enqueue(d, e.state.epoch, &buf[tail..end]);
                    tail = end;
                } else if (ahead < target && available >= block) || (queued < size && available > 0)
                {
                    let begin = Instant::now();
                    let step = e.device_block(&mut buf, lease.burst(block));
                    if e.state.fault == Some(Fault::WorkerLost) {
                        break;
                    }
                    if step == DeviceStep::Waiting {
                        thread::sleep(Duration::from_micros(250));
                        continue;
                    }
                    if step == DeviceStep::Output {
                        tail = available.min(block);
                        enqueue(d, e.state.epoch, &buf[..tail]);
                    }
                    let elapsed = begin.elapsed().as_nanos() as u64;
                    e.state.max_process_ns = e.state.max_process_ns.max(elapsed);
                    #[cfg(feature = "device-bench")]
                    if e.state.playing {
                        if let Some(ns) = samples.next() {
                            ns.store(elapsed.max(1), std::sync::atomic::Ordering::Relaxed);
                        }
                        let [steps, total, peak, first] = &lease.preroll;
                        let started = first_render.get_or_insert(begin);
                        if step == DeviceStep::Preroll {
                            steps.fetch_add(1, SeqCst);
                            total.fetch_add(elapsed, SeqCst);
                            peak.fetch_max(elapsed, SeqCst);
                        } else if first.load(SeqCst) == 0 {
                            first.store(started.elapsed().as_nanos() as u64, SeqCst);
                        }
                    }
                    // SAFETY: A latency-compensation step advances only the input
                    //   clock. Check the device, stop fence and pending commands
                    //   again before more DSP. Never enqueue its scratch output.
                    if step == DeviceStep::Preroll {
                        continue;
                    }
                    replies.push_back((e.state, e.started, e.played_epoch));
                    heard.render(&mut e, block);
                } else {
                    #[cfg(test)]
                    {
                        lease.settled[0].store(read, SeqCst);
                        lease.settled[1].store(write, SeqCst);
                    }
                    thread::sleep(Duration::from_micros(250));
                }
            }
            drop(promoted);
            drop(child);
            drop(lease);
        })?)
}

#[test]
fn output_watchdog_allows_a_late_first_callback_after_sleep() {
    let start = Instant::now();
    let mut watchdog = OutputWatchdog::new(start);
    let wake = start + Duration::from_secs(3600);
    assert!(!watchdog.stalled(start + Duration::from_secs(1), false));
    assert!(!watchdog.stalled(wake, false));
    assert!(!watchdog.stalled(wake + Duration::from_secs(2), false));
    assert!(!watchdog.stalled(wake + Duration::from_millis(2900), true));
    assert!(!watchdog.stalled(wake + Duration::from_secs(4), false));
}

#[test]
fn output_watchdog_still_detects_a_stall_when_polling_continues() {
    let start = Instant::now();
    for delay in [0, 3, 3600] {
        let mut watchdog = OutputWatchdog::new(start);
        let resumed = start + Duration::from_secs(delay);
        assert!(!watchdog.stalled(resumed, false));
        assert!(!watchdog.stalled(resumed + Duration::from_secs(2), false));
        assert!(watchdog.stalled(resumed + Duration::from_millis(3001), false));
    }
}

#[test]
fn isolation_ring_fences_pcm_already_queued() {
    let parent = Link::create().unwrap();
    let mut child = Receiver {
        link: Arc::new(Link::map(parent.name.clone(), false).unwrap()),
        request: 0,
        priming: false,
    };
    enqueue(parent.data(), 0, &[[1., -1.]; 3]);
    let mut frame = [0.; 2];
    crate::callback_tests::assert_no_alloc(|| child.consume(&mut frame, true));
    assert_eq!(frame, [1., -1.]);
    parent.fence(1);
    enqueue(parent.data(), 1, &[[0.25; 2]]);
    let mut block = [1.; 6];
    crate::callback_tests::assert_no_alloc(|| child.consume(&mut block, false));
    assert_eq!(parent.data().size.load(SeqCst), 4);
    assert_eq!(block, [0., 0., 0., 0., 0.25, 0.25]);
    crate::callback_tests::assert_no_alloc(|| child.consume(&mut block, true));
    assert_eq!(block, [0.; 6]);
    assert_eq!(parent.data().underrun.load(SeqCst), 3);
}

#[test]
fn shortage_inserts_silence_and_resumes_with_the_queued_audio() {
    let parent = Link::create().unwrap();
    let mut child = Receiver {
        link: Arc::new(Link::map(parent.name.clone(), false).unwrap()),
        request: 0,
        priming: false,
    };
    enqueue(parent.data(), 0, &[[0.5; 2], [0.75; 2]]);
    let mut block = [1.; 6];
    crate::callback_tests::assert_no_alloc(|| child.consume(&mut block, true));
    assert_eq!(block, [0.; 6]);
    assert_eq!(parent.data().read.load(SeqCst), 0);
    assert_eq!(parent.data().underrun.load(SeqCst), 3);
    enqueue(parent.data(), 0, &[[0.25; 2]]);
    crate::callback_tests::assert_no_alloc(|| child.consume(&mut block, true));
    assert_eq!(block, [0.5, 0.5, 0.75, 0.75, 0.25, 0.25]);
    assert_eq!(parent.data().read.load(SeqCst), 3);
    assert_eq!(parent.data().underrun.load(SeqCst), 3);
}

#[test]
fn held_peaks_cover_the_ring_at_any_block_size_without_growing() -> Result<()> {
    for block in [1, 128, 257, 300, 511, 512, 513, 4096] {
        let mut s = Session::new(48000, block, Output::Manual)?;
        s.pcm(1, vec![[0.5; 2]; 30000])?;
        s.submit(
            0,
            1,
            vec![
                Edit::Bus {
                    id: 1,
                    parent: None,
                    level: [1.; 2],
                },
                Edit::Meter { id: 1 },
                Edit::Put(Hit {
                    id: 2,
                    bus: 1,
                    start: 0,
                    stop: 30000,
                    offset: 0,
                    fade_in: 0,
                    fade_out: 0,
                    release: 0,
                    level: [1.; 2],
                    source: Source::Media(1),
                }),
            ],
        )?;
        s.play(0, vec![[0, 30000]], false)?;
        let mut e = s.manual.take().unwrap();
        let mut heard = Heard::new();
        let capacity = heard.queue.capacity();
        let mut buf = vec![[0.; 2]; block];
        while e.state.clock < (CAP + block) as u64 {
            e.process(&mut buf);
            heard.render(&mut e, block);
            assert!(heard.queue.len() < capacity, "block {block}");
        }
        let meters = driver::Peaks::default();
        heard.consume(0, 0, &meters);
        assert_eq!(meters.take(0), [0.; 2]);
        heard.consume(e.state.clock, 0, &meters);
        assert_eq!(meters.take(0), [0.5; 2]);
        assert!(heard.queue.is_empty());
        e.buses[0].peak = [0.75; 2];
        e.state.clock += block as u64;
        heard.render(&mut e, block);
        heard.skip(e.state.clock);
        e.buses[0].peak = [0.25; 2];
        e.state.clock += block as u64;
        heard.render(&mut e, block);
        heard.consume(e.state.clock, 0, &meters);
        assert_eq!(meters.take(0), [0.25; 2]);
    }
    Ok(())
}

#[test]
fn cross_process_cutoff() -> Result<()> {
    const KEY: &str = "PHILOOP_TEST_OUTPUT_LINK";
    if let Ok(name) = env::var(KEY) {
        let mut receiver = Receiver {
            link: Arc::new(Link::map(name, false)?),
            request: 0,
            priming: false,
        };
        let mut frame = [0.; 2];
        receiver.consume(&mut frame, true);
        assert_eq!(frame, [0.25, 0.5]);
        receiver.ready();
        let start = Instant::now();
        while receiver.link.data().epoch.load(SeqCst) == 0 {
            ensure!(start.elapsed() < Duration::from_secs(5), "no cutoff");
            thread::sleep(Duration::from_millis(1));
        }
        receiver.consume(&mut frame, true);
        assert_eq!(frame, [0.; 2]);
        return Ok(());
    }
    let parent = Link::create()?;
    enqueue(parent.data(), 0, &[[0.25, 0.5]; 2]);
    let mut child = crate::helper(env::current_exe()?)
        .args(["--exact", "session::bridge::cross_process_cutoff"])
        .env(KEY, &parent.name)
        .stdout(Stdio::piped())
        .spawn()?;
    let start = Instant::now();
    while parent.data().ready.load(SeqCst) == 0 {
        ensure!(
            child.try_wait()?.is_none() && start.elapsed() < Duration::from_secs(5),
            "child unavailable"
        );
        thread::sleep(Duration::from_millis(1));
    }
    parent.fence(1);
    assert!(child.wait_with_output()?.status.success());
    assert_eq!(parent.data().read.load(SeqCst), 2);
    Ok(())
}

#[cfg(test)]
#[path = "horizon_tests.rs"]
mod horizon;

#[cfg(test)]
#[path = "receiver_tests.rs"]
mod receiver;
