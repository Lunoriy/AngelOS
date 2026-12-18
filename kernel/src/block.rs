//! ANGEL BLOCK — synchronized sector I/O over AHCI, NVMe, CD-ROM and USB sticks.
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
//!
//! A CD-ROM is read only; `write` and `flush` refuse it with [`Error::ReadOnly`].
//! A USB stick uses xHCI or EHCI for sector reads, writes and flushes.

use crate::sync::SpinLock;
use crate::{ahci, ehci, nvme, xhci::usb_storage};

pub const SECTOR_BYTES: usize = 512;
pub const CACHE_SLOTS: usize = 16;
/// No asynchronous submission: one caller owns the device request gate.
pub const SOFTWARE_QUEUE_DEPTH: usize = 1;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Device {
    Ahci,
    Nvme,
    /// An ATAPI CD-ROM. Reads only.
    Cd,
    /// A USB stick through xHCI or EHCI.
    Usb,
}

impl Device {
    const fn index(self) -> usize {
        match self {
            Self::Ahci => 0,
            Self::Nvme => 1,
            Self::Cd => 2,
            Self::Usb => 3,
        }
    }
}

/// The device the boot volume is on. A SATA disk wins when present, then a
/// USB stick on EHCI, then an ATAPI CD-ROM (read-only). The order keeps the
/// existing bare-metal disk path first and makes the two ISO boot paths work
/// on a machine without another disk.
pub fn boot_device() -> Device {
    match crate::bootinfo::info().boot_medium {
        crate::bootinfo::MEDIUM_CD if ahci::atapi_available() => return Device::Cd,
        crate::bootinfo::MEDIUM_USB if ehci::available() || usb_ready() => return Device::Usb,
        _ => {}
    }
    if ahci::ata_available() {
        Device::Ahci
    } else if info(Device::Nvme).available {
        Device::Nvme
    } else if ehci::available() || usb_ready() {
        Device::Usb
    } else if ahci::atapi_available() {
        Device::Cd
    } else {
        Device::Ahci
    }
}

fn usb_ready() -> bool {
    let report = usb_storage::info();
    report.present && report.ready
}

/// True when the media cannot take writes.
pub fn read_only(device: Device) -> bool {
    match device {
        Device::Cd => true,
        Device::Usb => !ehci::available() && !usb_storage::present(),
        _ => false,
    }
}

pub fn boot_read_only() -> bool {
    read_only(boot_device())
}

pub fn media_name() -> &'static str {
    match boot_device() {
        Device::Ahci => "ATA disk",
        Device::Nvme => "NVMe disk",
        Device::Cd => "CD-ROM",
        Device::Usb => "USB stick",
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    NoDevice,
    NotReady,
    OutOfRange,
    DmaUnavailable,
    Io,
    Busy,
    ReadOnly,
    /// The NVMe poll loop expired before the command completed.
    Timeout,
    /// The NVMe controller returned a non-zero completion status field.
    ControllerError { status: u16 },
    /// The NVMe controller reports no usable namespace 1.
    NamespaceMissing,
}

impl Error {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::NoDevice => "device not found",
            Self::NotReady => "device not ready",
            Self::OutOfRange => "LBA outside the device",
            Self::DmaUnavailable => "no free DMA page",
            Self::Io => "device I/O failed",
            Self::Busy => "request gate busy",
            Self::ReadOnly => "media is read-only",
            Self::Timeout => "device command timed out",
            Self::ControllerError { .. } => "controller returned an error status",
            Self::NamespaceMissing => "namespace missing",
        }
    }
}

fn nvme_error(error: nvme::Error) -> Error {
    match error {
        nvme::Error::OutOfRange => Error::OutOfRange,
        nvme::Error::DmaUnavailable => Error::DmaUnavailable,
        nvme::Error::Timeout => Error::Timeout,
        nvme::Error::ControllerError { status } => Error::ControllerError { status },
        nvme::Error::NamespaceMissing => Error::NamespaceMissing,
        _ => Error::Io,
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
    fn contains(self, lba: u64) -> bool {
        self.sectors == 0 || lba < self.sectors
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
                sectors: 0,
                error: if available {
                    "blocks; capacity not queried"
                } else {
                    report.error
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
        Device::Cd => {
            let available = ahci::atapi_available();
            DeviceInfo {
                available,
                sector_size: SECTOR_BYTES as u32,
                sectors: 0,
                error: if available { "ok" } else { "no ATAPI CD-ROM" },
            }
        }
        Device::Usb => {
            let ehci_report = ehci::info();
            if ehci_report.ready {
                return DeviceInfo {
                    available: true,
                    sector_size: SECTOR_BYTES as u32,
                    sectors: ehci_report.sectors,
                    error: "ok",
                };
            }
            let report = usb_storage::info();
            if report.present && report.ready {
                if report.block_bytes != SECTOR_BYTES as u32 {
                    return DeviceInfo {
                        available: false,
                        sector_size: report.block_bytes,
                        sectors: report.sectors,
                        error: "block layer supports only 512-byte USB blocks",
                    };
                }
                return DeviceInfo {
                    available: true,
                    sector_size: report.block_bytes,
                    sectors: report.sectors,
                    error: "ok",
                };
            }
            if ehci_report.found {
                return DeviceInfo {
                    available: false,
                    sector_size: SECTOR_BYTES as u32,
                    sectors: ehci_report.sectors,
                    error: ehci_report.error,
                };
            }
            DeviceInfo {
                available: false,
                sector_size: report.block_bytes,
                sectors: report.sectors,
                error: report.error,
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
    if !report.contains(lba) {
        return Err(record_error(Error::OutOfRange));
    }
    let result = match device {
        Device::Ahci => bool_result(ahci::read_sector(lba, out)),
        Device::Nvme => nvme::read_block(lba, out).map_err(nvme_error),
        Device::Cd => bool_result(ahci::cd_read_sector(lba, out)),
        Device::Usb => bool_result(if ehci::available() {
            ehci::read_sector(lba, out)
        } else {
            usb_storage::read_sector(lba, out)
        }),
    };
    if let Err(error) = result {
        return Err(record_error(error));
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
    if read_only(device) {
        return Err(record_error(Error::ReadOnly));
    }
    let _gate = REQUEST.lock();
    let report = info(device);
    if !report.available {
        return Err(record_error(if report.sector_size == 0 {
            Error::NoDevice
        } else {
            Error::NotReady
        }));
    }
    if !report.contains(lba) {
        return Err(record_error(Error::OutOfRange));
    }
    let result = match device {
        Device::Ahci => bool_result(ahci::write_sector(lba, input)),
        Device::Nvme => nvme::write_block(lba, input).map_err(nvme_error),
        Device::Cd => Err(Error::Io),
        Device::Usb => bool_result(if ehci::available() {
            ehci::write_sector(lba, input)
        } else {
            usb_storage::write_sector(lba, input)
        }),
    };
    if let Err(error) = result {
        // A failed device write must never make stale cache data authoritative.
        invalidate(device);
        return Err(record_error(error));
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
    if read_only(device) {
        return Err(record_error(Error::ReadOnly));
    }
    let _gate = REQUEST.lock();
    let report = info(device);
    if !report.available {
        return Err(record_error(if report.sector_size == 0 {
            Error::NoDevice
        } else {
            Error::NotReady
        }));
    }
    let result = match device {
        Device::Ahci => bool_result(ahci::flush_cache()),
        Device::Nvme => nvme::flush().map_err(nvme_error),
        Device::Cd => Err(Error::Io),
        Device::Usb => bool_result(if ehci::available() {
            ehci::flush_cache()
        } else {
            usb_storage::flush_cache()
        }),
    };
    if let Err(error) = result {
        invalidate(device);
        return Err(record_error(error));
    }
    let mut state = STATE.lock();
    state.stats.flushes = state.stats.flushes.saturating_add(1);
    drop(state);
    invalidate(device);
    Ok(())
}

fn bool_result(ok: bool) -> Result<(), Error> {
    if ok {
        Ok(())
    } else {
        Err(Error::Io)
    }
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

/// Checks for the cache, error and AHCI/NVMe DMA path. The cache part never
/// writes to a device; the AHCI part rewrites the sectors it just read with
/// identical bytes, so the medium keeps its content while the write path is
/// exercised.
pub fn self_test() -> (usize, usize) {
    let mut checks = 0usize;
    let mut failures = 0usize;

    let ahci = info(Device::Ahci);
    let nvme = info(Device::Nvme);
    if !ahci.available && !nvme.available {
        return (1, 1);
    }

    // Descriptor and length checks that only the real controller can prove: one
    // sector, then a whole DMA page through the fixed PRDT path, then the same
    // page written back and read again. No byte on the medium changes. The AHCI
    // test prints its own result line with its own counters, so its failures
    // count here and the block-layer check total below stays its own number.
    if ahci.available {
        let transfer = ahci::transfer_test();
        failures += transfer.failures;
    }

    let mut check = |condition: bool| {
        checks += 1;
        if !condition {
            failures += 1;
        }
    };

    let primary = if ahci.available {
        Device::Ahci
    } else {
        Device::Nvme
    };
    invalidate(primary);
    let mut first = [0u8; SECTOR_BYTES];
    check(read(primary, 0, &mut first).is_ok());
    let after_first = stats();
    let mut second = [0u8; SECTOR_BYTES];
    check(read(primary, 0, &mut second).is_ok());
    check(first == second);
    check(stats().cache_hits > after_first.cache_hits);

    invalidate(primary);
    let misses_before = stats().cache_misses;
    check(read(primary, 0, &mut second).is_ok());
    check(stats().cache_misses > misses_before);

    if nvme.available && nvme.sectors > 0 {
        let mut beyond = [0u8; SECTOR_BYTES];
        check(read(Device::Nvme, nvme.sectors, &mut beyond) == Err(Error::OutOfRange));
        check(last_error() == Error::OutOfRange);
    }

    let (dma_checks, dma_failures) = crate::dma::self_test();
    checks += dma_checks;
    failures += dma_failures;
    (checks, failures)
}
