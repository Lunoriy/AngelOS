//! ANGEL BLOCK — synchronized sector I/O over AHCI and NVMe.
//!
//! The layer provides one explicit request at a time, a bounded write-through
//! sector cache and typed errors. AHCI and NVMe remain polling drivers; this
//! module serializes callers and therefore has a software queue depth of one.
//! It does not claim asynchronous queueing, retry/reset recovery or a generic
//! filesystem block size: the public unit is one 512-byte sector.
//!
//! Cache coherence is software-visible: reads populate a slot, writes update
//! the slot only after the device accepted the write, and `flush` is a device
//! cache flush. A driver path that bypasses this module (for example the
//! explicit NVMe write self-test) must call [`invalidate`] before cached data
//! may be used again.

// The range rule lives in its own file so `tests/storage_range.rs` can compile
// it on the host without the rest of the kernel.
#[path = "storage_range.rs"]
mod storage_range;

use crate::sync::SpinLock;
use crate::{ahci, nvme};

pub const SECTOR_BYTES: usize = 512;
pub const CACHE_SLOTS: usize = 16;
/// No asynchronous submission: one caller owns the device request gate.
pub const SOFTWARE_QUEUE_DEPTH: usize = 1;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Device {
    Ahci,
    Nvme,
}

impl Device {
    const fn index(self) -> usize {
        match self {
            Self::Ahci => 0,
            Self::Nvme => 1,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    NoDevice,
    NotReady,
    /// A request outside the device. `lba` and `capacity` are device sectors,
    /// `count` is the number of sectors the request asked for.
    OutOfRange { lba: u64, count: u32, capacity: u64 },
    DmaUnavailable,
    Io,
    Busy,
}

impl Error {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::NoDevice => "device not found",
            Self::NotReady => "device not ready",
            Self::OutOfRange { .. } => "LBA outside the device",
            Self::DmaUnavailable => "no free DMA page",
            Self::Io => "device I/O failed",
            Self::Busy => "request gate busy",
        }
    }
}

#[derive(Clone, Copy)]
pub struct DeviceInfo {
    pub available: bool,
    pub sector_size: u32,
    pub sectors: u64,
    pub error: &'static str,
}

impl DeviceInfo {
    /// Refuse a request this device cannot hold. A device that did not report
    /// a capacity refuses every request: the rule is in `storage_range`.
    fn check(&self, lba: u64, count: u32) -> Result<(), Error> {
        storage_range::check(lba, count, self.sectors).map_err(|error| Error::OutOfRange {
            lba: error.lba,
            count: error.count,
            capacity: error.capacity,
        })
    }
}

/// Describe the block device without issuing a command.
pub fn info(device: Device) -> DeviceInfo {
    match device {
        Device::Ahci => {
            let report = ahci::info();
            let available = report.found && report.port != 0xff;
            DeviceInfo {
                available,
                sector_size: SECTOR_BYTES as u32,
                sectors: if available { report.sectors } else { 0 },
                error: if !available {
                    report.error
                } else if report.sectors == 0 {
                    "blocks; IDENTIFY DEVICE did not report a capacity"
                } else {
                    "ok"
                },
            }
        }
        Device::Nvme => {
            let report = nvme::info();
            if !report.found {
                return DeviceInfo {
                    available: false,
                    sector_size: 0,
                    sectors: 0,
                    error: report.error,
                };
            }
            if !report.initialized {
                return DeviceInfo {
                    available: false,
                    sector_size: report.lba_size,
                    sectors: report.namespace_size,
                    error: report.error,
                };
            }
            if report.lba_size != SECTOR_BYTES as u32 {
                return DeviceInfo {
                    available: false,
                    sector_size: report.lba_size,
                    sectors: report.namespace_size,
                    error: "block layer supports only 512-byte NVMe LBAs",
                };
            }
            DeviceInfo {
                available: true,
                sector_size: report.lba_size,
                sectors: report.namespace_size,
                error: "ok",
            }
        }
    }
}

#[derive(Clone, Copy, Default)]
pub struct Stats {
    pub reads: u64,
    pub writes: u64,
    pub flushes: u64,
    pub cache_hits: u64,
    pub cache_misses: u64,
    pub cache_evictions: u64,
    pub invalidations: u64,
    pub errors: u64,
}

#[derive(Clone, Copy)]
struct CacheEntry {
    valid: bool,
    device: u8,
    lba: u64,
    data: [u8; SECTOR_BYTES],
}

impl CacheEntry {
    const EMPTY: Self = Self {
        valid: false,
        device: 0,
        lba: 0,
        data: [0; SECTOR_BYTES],
    };
}

struct State {
    cache: [CacheEntry; CACHE_SLOTS],
    next: usize,
    stats: Stats,
    last_error: Error,
}

impl State {
    const fn new() -> Self {
        Self {
            cache: [CacheEntry::EMPTY; CACHE_SLOTS],
            next: 0,
            stats: Stats {
                reads: 0,
                writes: 0,
                flushes: 0,
                cache_hits: 0,
                cache_misses: 0,
                cache_evictions: 0,
                invalidations: 0,
                errors: 0,
            },
            last_error: Error::NotReady,
        }
    }
}

/// Serializes AHCI/NVMe command submission. The drivers use shared command
/// rings and DMA pages, so only one request may be in flight.
static REQUEST: SpinLock<()> = SpinLock::new(());
static STATE: SpinLock<State> = SpinLock::new(State::new());

fn record_error(error: Error) -> Error {
    let mut state = STATE.lock();
    state.stats.errors = state.stats.errors.saturating_add(1);
    state.last_error = error;
    error
}

fn cache_lookup(device: Device, lba: u64, out: &mut [u8; SECTOR_BYTES]) -> bool {
    let mut state = STATE.lock();
    let key = device.index() as u8;
    if let Some(entry) = state
        .cache
        .iter()
        .find(|entry| entry.valid && entry.device == key && entry.lba == lba)
    {
        out.copy_from_slice(&entry.data);
        state.stats.cache_hits = state.stats.cache_hits.saturating_add(1);
        true
    } else {
        state.stats.cache_misses = state.stats.cache_misses.saturating_add(1);
        false
    }
}

fn cache_store(device: Device, lba: u64, input: &[u8; SECTOR_BYTES]) {
    let mut state = STATE.lock();
    let key = device.index() as u8;
    if let Some(entry) = state
        .cache
        .iter_mut()
        .find(|entry| entry.valid && entry.device == key && entry.lba == lba)
    {
        entry.data.copy_from_slice(input);
        return;
    }
    let slot = state.next % CACHE_SLOTS;
    state.next = (state.next + 1) % CACHE_SLOTS;
    if state.cache[slot].valid {
        state.stats.cache_evictions = state.stats.cache_evictions.saturating_add(1);
    }
    state.cache[slot] = CacheEntry {
        valid: true,
        device: key,
        lba,
        data: *input,
    };
}

/// Invalidate every cached sector for one device. Required after a driver
/// operation that bypassed this module.
pub fn invalidate(device: Device) {
    let mut state = STATE.lock();
    let key = device.index() as u8;
    for entry in &mut state.cache {
        if entry.device == key {
            entry.valid = false;
        }
    }
    state.stats.invalidations = state.stats.invalidations.saturating_add(1);
}

pub fn invalidate_all() {
    let mut state = STATE.lock();
    for entry in &mut state.cache {
        entry.valid = false;
    }
    state.stats.invalidations = state.stats.invalidations.saturating_add(1);
}

pub fn stats() -> Stats {
    STATE.lock().stats
}

pub fn last_error() -> Error {
    STATE.lock().last_error
}

/// Read one sector with a read-through cache. The returned data is only valid
/// after the function returns `Ok`.
pub fn read(device: Device, lba: u64, out: &mut [u8; SECTOR_BYTES]) -> Result<(), Error> {
    let _gate = REQUEST.lock();
    if cache_lookup(device, lba, out) {
        return Ok(());
    }
    let report = info(device);
    if !report.available {
        return Err(record_error(if report.sector_size == 0 {
            Error::NoDevice
        } else {
            Error::NotReady
        }));
    }
    if let Err(error) = report.check(lba, 1) {
        return Err(record_error(error));
    }
    let ok = match device {
        Device::Ahci => ahci::read_sector(lba, out),
        Device::Nvme => nvme::read_sector(lba, out),
    };
    if !ok {
        return Err(record_error(Error::Io));
    }
    let mut state = STATE.lock();
    state.stats.reads = state.stats.reads.saturating_add(1);
    drop(state);
    cache_store(device, lba, out);
    Ok(())
}

/// Write one sector through the device. The cache is updated only after a
/// successful write. Call [`flush`] before treating the write as durable.
pub fn write(device: Device, lba: u64, input: &[u8; SECTOR_BYTES]) -> Result<(), Error> {
    let _gate = REQUEST.lock();
    let report = info(device);
    if !report.available {
        return Err(record_error(if report.sector_size == 0 {
            Error::NoDevice
        } else {
            Error::NotReady
        }));
    }
    if let Err(error) = report.check(lba, 1) {
        return Err(record_error(error));
    }
    let ok = match device {
        Device::Ahci => ahci::write_sector(lba, input),
        Device::Nvme => nvme::write_sector(lba, input),
    };
    if !ok {
        // A failed device write must never make stale cache data authoritative.
        invalidate(device);
        return Err(record_error(Error::Io));
    }
    {
        let mut state = STATE.lock();
        state.stats.writes = state.stats.writes.saturating_add(1);
    }
    cache_store(device, lba, input);
    Ok(())
}

/// Flush the device's volatile cache and invalidate this device's software
/// cache, so the next read observes media rather than a potentially stale slot.
pub fn flush(device: Device) -> Result<(), Error> {
    let _gate = REQUEST.lock();
    let report = info(device);
    if !report.available {
        return Err(record_error(if report.sector_size == 0 {
            Error::NoDevice
        } else {
            Error::NotReady
        }));
    }
    let ok = match device {
        Device::Ahci => ahci::flush_cache(),
        Device::Nvme => nvme::flush_cache(),
    };
    if !ok {
        invalidate(device);
        return Err(record_error(Error::Io));
    }
    let mut state = STATE.lock();
    state.stats.flushes = state.stats.flushes.saturating_add(1);
    drop(state);
    invalidate(device);
    Ok(())
}

// Compatibility wrappers for the metadata store and GPT parser. New code
// should use the typed `read`/`write`/`flush` functions so errors are visible.
pub fn read_sector(device: Device, lba: u64, out: &mut [u8; SECTOR_BYTES]) -> bool {
    read(device, lba, out).is_ok()
}

pub fn write_sector(device: Device, lba: u64, input: &[u8; SECTOR_BYTES]) -> bool {
    write(device, lba, input).is_ok()
}

#[derive(Clone, Copy)]
pub struct QueueInfo {
    pub software_depth: usize,
    pub nvme_io_depth: u32,
    pub asynchronous: bool,
}

pub fn queue_info() -> QueueInfo {
    QueueInfo {
        software_depth: SOFTWARE_QUEUE_DEPTH,
        nvme_io_depth: nvme::queue_depths().1,
        asynchronous: false,
    }
}

/// Checks for the cache, error and AHCI DMA path. The cache part never writes to
/// a device; the AHCI part rewrites the sectors it just read with identical
/// bytes, so the medium keeps its content while the write path is exercised.
pub fn self_test() -> (usize, usize) {
    let mut checks = 0usize;
    let mut failures = 0usize;

    let ahci = info(Device::Ahci);
    if !ahci.available {
        return (1, 1);
    }

    // Descriptor and length checks that only the real controller can prove: one
    // sector, then a whole DMA page through the fixed PRDT path, then the same
    // page written back and read again. No byte on the medium changes. The AHCI
    // test prints its own result line with its own counters, so its failures
    // count here and the block-layer check total below stays its own number.
    let transfer = ahci::transfer_test();
    failures += transfer.failures;

    let mut check = |condition: bool| {
        checks += 1;
        if !condition {
            failures += 1;
        }
    };

    invalidate(Device::Ahci);
    let mut first = [0u8; SECTOR_BYTES];
    check(read(Device::Ahci, 0, &mut first).is_ok());
    let after_first = stats();
    let mut second = [0u8; SECTOR_BYTES];
    check(read(Device::Ahci, 0, &mut second).is_ok());
    check(first == second);
    check(stats().cache_hits > after_first.cache_hits);

    invalidate(Device::Ahci);
    let misses_before = stats().cache_misses;
    check(read(Device::Ahci, 0, &mut second).is_ok());
    check(stats().cache_misses > misses_before);

    let nvme = info(Device::Nvme);
    if nvme.available && nvme.sectors > 0 {
        let mut beyond = [0u8; SECTOR_BYTES];
        let past = Error::OutOfRange {
            lba: nvme.sectors,
            count: 1,
            capacity: nvme.sectors,
        };
        check(read(Device::Nvme, nvme.sectors, &mut beyond) == Err(past));
        check(last_error() == past);
    }

    let (dma_checks, dma_failures) = crate::dma::self_test();
    checks += dma_checks;
    failures += dma_failures;
    (checks, failures)
}
