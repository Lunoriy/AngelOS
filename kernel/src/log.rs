//! ANGEL BOOT LOG — the boot log stays on the disk after the machine is gone.
//!
//! Every console line leaves the kernel twice: through `serial::emit` to the
//! UART and the screen, and into a fixed ring here. With an AngelFS volume,
//! a flush appends the ring to `/var/log/boot.log`, so a machine with no serial
//! cable still leaves evidence of a failed boot.
//!
//! The rules this module keeps:
//!
//!   * the ring and the marker are static buffers; buffering allocates nothing;
//!   * buffering never touches the disk, so an interrupt may reach `capture`.
//!     The writer runs only from `flush` and `init`, in thread context;
//!   * one write failure prints one `[ log ] cannot write ...` line on the
//!     serial port and switches the sink off for the rest of the boot: no
//!     retry, no spin;
//!   * a volume that is not there takes no write and produces no message;
//!   * the file never grows past the cap. When it would, the oldest half is
//!     dropped on a line boundary and the new content follows.
//!
//! The sink itself is plain `no_std` logic over a `Store`. `tests/boot_log.rs`
//! compiles this same file on the host with an in-memory store.

use alloc::format;
use alloc::vec::Vec;

/// Where the boot log lives inside the volume.
pub const PATH: &str = "/var/log/boot.log";
/// Ring size.
pub const RING_BYTES: usize = 4096;
/// The ring asks for a flush once half of it holds complete lines.
pub const FLUSH_AT: usize = RING_BYTES / 2;
/// Requested cap for the file: 256 KiB.
pub const CAP_BYTES: usize = 256 * 1024;
/// Longest marker line, `=== boot <n>, <ticks> ticks ===`.
const MARKER_BYTES: usize = 64;
/// Prefix of every boot marker; also the needle the boot number counts.
const MARKER_PREFIX: &str = "=== boot ";
/// Returned instead of a write fault when no volume is mounted. Not an error:
/// the sink stays silent and keeps buffering.
pub const NOT_MOUNTED: &str = "no AngelFS volume is mounted";

/// The storage the sink needs. The kernel implements it on `fs_mount`, the host
/// tests on an in-memory volume.
pub trait Store {
    /// True when a volume is mounted and can take writes.
    fn mounted(&mut self) -> bool;
    /// Current content of the log file; empty when it does not exist yet.
    fn load(&mut self) -> Result<Vec<u8>, &'static str>;
    /// Replace the log file with `data` in one commit.
    fn save(&mut self, data: &[u8]) -> Result<(), &'static str>;
}

/// Fixed ring plus the rules around it. No allocation in `capture`.
pub struct Sink<S: Store> {
    store: S,
    cap: usize,
    ring: [u8; RING_BYTES],
    /// Bytes held in `ring`, from index 0.
    len: usize,
    /// Bytes of `ring` that end on a line break; the rest is a partial line.
    lines: usize,
    /// Set while an ANSI escape sequence is skipped.
    escape: bool,
    marker: [u8; MARKER_BYTES],
    marker_len: usize,
    /// True once this boot's marker reached the file.
    marked: bool,
    ticks: u64,
    boots: u32,
    writes: u32,
    dropped: u64,
    off: bool,
    fault: Option<&'static str>,
    reported: bool,
}

impl<S: Store> Sink<S> {
    /// Build a sink that keeps at most `cap` bytes in the file. Only zeroed
    /// statics, so this is a `const fn` for the one static in the kernel.
    pub const fn new(store: S, cap: usize) -> Self {
        Self {
            store,
            cap,
            ring: [0u8; RING_BYTES],
            len: 0,
            lines: 0,
            escape: false,
            marker: [0u8; MARKER_BYTES],
            marker_len: 0,
            marked: false,
            ticks: 0,
            boots: 0,
            writes: 0,
            dropped: 0,
            off: false,
            fault: None,
            reported: false,
        }
    }

    /// Buffer one console fragment. Returns true when the ring holds at least
    /// `FLUSH_AT` bytes of complete lines and a flush is worth doing now.
    pub fn capture(&mut self, text: &str) -> bool {
        if self.off {
            return false;
        }
        for byte in text.bytes() {
            if self.escape {
                // A CSI sequence ends at the first byte in 0x40..=0x7E; the log
                // file is text, so the colour codes of the banner stay out.
                if (0x40..=0x7e).contains(&byte) {
                    self.escape = false;
                }
                continue;
            }
            if byte == 0x1b {
                self.escape = true;
                continue;
            }
            if byte == b'\r' {
                continue;
            }
            self.push(byte);
        }
        self.lines >= FLUSH_AT
    }

    fn push(&mut self, byte: u8) {
        if self.len == RING_BYTES {
            self.drop_oldest();
        }
        self.ring[self.len] = byte;
        self.len += 1;
        if byte == b'\n' {
            self.lines = self.len;
        }
    }

    /// Make room by dropping the oldest half of the ring, on a line boundary.
    fn drop_oldest(&mut self) {
        let keep = RING_BYTES / 2;
        let mut from = self.len - keep;
        while from < self.len && self.ring[from] != b'\n' {
            from += 1;
        }
        if from == self.len {
            // One line longer than the whole ring: cut it and keep the tail.
            from = self.len - keep;
        } else {
            from += 1;
        }
        self.ring.copy_within(from..self.len, 0);
        self.len -= from;
        self.lines = self.lines.saturating_sub(from);
        self.dropped += from as u64;
    }

    /// Append the complete lines to the file. A missing volume is silent; a
    /// failed write is reported once through `take_error` and ends the sink.
    pub fn flush(&mut self, ticks: u64) -> Result<(), &'static str> {
        if self.off {
            return self.fault.map_or(Ok(()), Err);
        }
        if self.len == 0 && self.marked {
            return Ok(());
        }
        if !self.store.mounted() {
            return Err(NOT_MOUNTED);
        }
        self.ticks = ticks;
        let old = match self.store.load() {
            Ok(data) => data,
            Err(reason) => return self.fail(reason),
        };
        if !self.marked {
            self.boots = count_boots(&old) + 1;
            self.build_marker();
        }
        let new = &self.ring[..self.lines];
        if new.is_empty() && self.marked {
            return Ok(());
        }
        // The marker belongs to the first write of this boot only.
        let marker: &[u8] = if self.marked { &[] } else { &self.marker[..self.marker_len] };
        let data = compose(&old, marker, new, self.cap);
        match self.store.save(&data) {
            Ok(()) => {
                self.marked = true;
                self.writes += 1;
                let written = self.lines;
                self.ring.copy_within(written..self.len, 0);
                self.len -= written;
                self.lines = 0;
                Ok(())
            }
            Err(reason) => self.fail(reason),
        }
    }

    fn build_marker(&mut self) {
        let text = format!("{}{}, {} ticks ===\n", MARKER_PREFIX, self.boots, self.ticks);
        let bytes = text.as_bytes();
        self.marker_len = bytes.len().min(MARKER_BYTES);
        self.marker[..self.marker_len].copy_from_slice(&bytes[..self.marker_len]);
    }

    fn fail(&mut self, reason: &'static str) -> Result<(), &'static str> {
        // The sink stays off for the rest of the boot, so the buffered lines are
        // released instead of growing behind a dead writer.
        self.off = true;
        self.fault = Some(reason);
        self.len = 0;
        self.lines = 0;
        Err(reason)
    }

    /// Reason of a write fault, exactly once. The caller prints it on the serial
    /// port; every later call returns `None`.
    pub fn take_error(&mut self) -> Option<&'static str> {
        if self.reported {
            return None;
        }
        self.reported = true;
        self.fault
    }

    /// True once a write failed; the sink stays off for the rest of the boot.
    pub fn off(&self) -> bool {
        self.off
    }

    /// Complete lines waiting in the ring.
    pub fn pending(&self) -> usize {
        self.lines
    }

    /// Successful writes since boot.
    pub fn writes(&self) -> u32 {
        self.writes
    }

    /// Bytes the ring dropped to make room.
    pub fn dropped(&self) -> u64 {
        self.dropped
    }

    /// Boot number the sink uses for the marker.
    pub fn boots(&self) -> u32 {
        self.boots
    }

    /// Cap in bytes this sink enforces.
    pub fn cap(&self) -> usize {
        self.cap
    }
}

/// Count the boot markers in an existing file.
pub fn count_boots(file: &[u8]) -> u32 {
    let mut boots = 0;
    let mut line_start = true;
    let prefix = MARKER_PREFIX.as_bytes();
    let mut index = 0;
    while index < file.len() {
        if line_start && file[index..].starts_with(prefix) {
            boots += 1;
        }
        line_start = file[index] == b'\n';
        index += 1;
    }
    boots
}

/// Build the next file content: old bytes, the marker of this boot, then the new
/// lines. Past the cap the oldest half of the old content is dropped first and,
/// if the new lines alone still overflow, the oldest lines of the result go too.
/// The result always starts on a line boundary.
pub fn compose(old: &[u8], marker: &[u8], new: &[u8], cap: usize) -> Vec<u8> {
    let mut out = Vec::with_capacity(old.len() + marker.len() + new.len());
    out.extend_from_slice(old);
    out.extend_from_slice(marker);
    out.extend_from_slice(new);
    if out.len() <= cap {
        return out;
    }
    // Drop the oldest half of the file, then let the marker and the new lines
    // follow. Starting at the next line keeps the file readable.
    let keep = (cap / 2).min(old.len());
    let mut start = line_start(&out, old.len() - keep);
    if out.len() - start > cap {
        // The new lines alone overflow the cap; keep their newest tail.
        start = line_start(&out, out.len() - cap);
    }
    out[start..].to_vec()
}

/// First line boundary at or after `from`; `from` itself when the byte before it
/// already ends a line.
fn line_start(bytes: &[u8], from: usize) -> usize {
    let mut index = from.min(bytes.len());
    while index > 0 && index < bytes.len() && bytes[index - 1] != b'\n' {
        index += 1;
    }
    index.min(bytes.len())
}

// ---------------------------------------------------------------------------
// Kernel side: the AngelFS volume and the console hook.
// ---------------------------------------------------------------------------

#[cfg(not(test))]
mod volume {
    use super::{Store, PATH};
    use alloc::vec::Vec;
    use crate::fs_mount;

    /// The mounted AngelFS volume. This adapter never mounts and never formats;
    /// `init` is the one caller that attaches the volume, for its single write.
    /// A volume that is not there gets no write and no complaint.
    pub struct Volume;

    impl Store for Volume {
        fn mounted(&mut self) -> bool {
            fs_mount::mounted()
        }

        fn load(&mut self) -> Result<Vec<u8>, &'static str> {
            match fs_mount::read_file(PATH) {
                Ok(data) => Ok(data),
                // The first flush creates the file; a missing one is empty.
                Err(MISSING) => Ok(Vec::new()),
                Err(reason) => Err(reason),
            }
        }

        fn save(&mut self, data: &[u8]) -> Result<(), &'static str> {
            ensure_dir("/var")?;
            ensure_dir("/var/log")?;
            if fs_mount::read_file(PATH).is_err() {
                match fs_mount::create_file(PATH, 0, 0, 0o644) {
                    Ok(()) | Err(EXISTS) => {}
                    Err(reason) => return Err(reason),
                }
            }
            fs_mount::write_file(PATH, data)
        }
    }

    /// Reason text of `Error::NotFound`; a missing log file is not a fault.
    const MISSING: &str = "no such file or directory";
    /// Reason text of `Error::Exists`; the directory or the file is there.
    const EXISTS: &str = "name already exists";

    fn ensure_dir(path: &str) -> Result<(), &'static str> {
        match fs_mount::mkdir(path, 0, 0, 0o755) {
            Ok(()) | Err(EXISTS) => Ok(()),
            Err(reason) => Err(reason),
        }
    }
}

#[cfg(not(test))]
mod kernel_side {
    use super::{volume::Volume, Sink, CAP_BYTES};
    use core::sync::atomic::{AtomicBool, AtomicU64, Ordering};

    const fn smallest(left: usize, right: usize) -> usize {
        if left < right {
            left
        } else {
            right
        }
    }

    /// The policy cap, clamped to what the volume can hold. AngelFS stores at
    /// most `MAX_FILE_BYTES` per file, and the VFS mirror imports at most
    /// `FILE_CONTENT_MAX`; a larger file would make the volume unreadable from
    /// the shell. The rules below are the 256 KiB rules either way.
    pub const EFFECTIVE_CAP: usize =
        smallest(smallest(CAP_BYTES, angelfs::MAX_FILE_BYTES), crate::vfs::FILE_CONTENT_MAX);

    /// One static sink. `BUSY` serializes every access, including one taken from
    /// an interrupt, without ever spinning: the loser drops its text.
    static BUSY: AtomicBool = AtomicBool::new(false);
    static ARMED: AtomicBool = AtomicBool::new(false);
    static TICKS: AtomicU64 = AtomicU64::new(0);
    static mut SINK: Sink<Volume> = Sink::new(Volume, EFFECTIVE_CAP);

    fn with_sink<T>(body: impl FnOnce(&mut Sink<Volume>) -> T) -> Option<T> {
        if BUSY
            .compare_exchange(false, true, Ordering::Acquire, Ordering::Relaxed)
            .is_err()
        {
            return None;
        }
        let sink = unsafe { &mut *core::ptr::addr_of_mut!(SINK) };
        let out = body(sink);
        BUSY.store(false, Ordering::Release);
        Some(out)
    }

    /// True once the boot path armed the sink, and with it the heap.
    pub fn armed() -> bool {
        ARMED.load(Ordering::Relaxed)
    }

    /// Buffer one console fragment and ask for a flush when the ring is half
    /// full. Called from `serial::emit`, so it may run in an interrupt: it never
    /// touches the disk there and never spins.
    pub fn capture(text: &str) {
        let half_full = with_sink(|sink| sink.capture(text)).unwrap_or(false);
        if half_full && armed() && interrupts_enabled() {
            let _ = flush();
        }
    }

    /// Write the buffered lines to the mounted volume. Thread context only.
    pub fn flush() -> Result<(), &'static str> {
        let result = with_sink(|sink| sink.flush(TICKS.load(Ordering::Relaxed))).unwrap_or(Ok(()));
        let fault = with_sink(|sink| sink.take_error()).flatten();
        if let Some(reason) = fault {
            // One line, once: the sink is off now, so this is the only report.
            crate::serial::print_fmt(format_args!(
                "[ log ] cannot write {}: {}\n",
                super::PATH,
                reason
            ));
        }
        result
    }

    /// Arm the sink and write what the boot path buffered, once, before the
    /// shell takes over.
    ///
    /// Nothing else mounts the volume during the boot path, so the sink mounts
    /// it for this one write and detaches it again: the shell still finds the
    /// volume unmounted, `angelfs format` still works, and a machine with no
    /// formed volume stays silent.
    pub fn init(ticks: u64) {
        TICKS.store(ticks, Ordering::Relaxed);
        ARMED.store(true, Ordering::Relaxed);
        let attached = if crate::fs_mount::mounted() {
            false
        } else {
            crate::fs_mount::mount().is_ok()
        };
        let _ = flush();
        if attached {
            let _ = crate::fs_mount::unmount();
        }
    }

    /// Where the log lives, for a shell command that wants to print it.
    pub fn path() -> &'static str {
        super::PATH
    }

    /// Interrupt flag. A handler runs with IF clear, so a flush is never started
    /// from one; it waits for the next call in thread context.
    fn interrupts_enabled() -> bool {
        let flags: u64;
        unsafe {
            core::arch::asm!("pushfq", "pop {}", out(reg) flags, options(nomem));
        }
        flags & (1 << 9) != 0
    }
}

#[cfg(not(test))]
pub use kernel_side::{capture, flush, init, path, EFFECTIVE_CAP};
