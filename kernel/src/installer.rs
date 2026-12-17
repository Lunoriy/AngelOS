//! ANGEL INSTALLER — install the running AngelOS payload onto another disk.
//!
//! The installer is reached from the kernel shell (`install`). It:
//!
//!   1. asks the AHCI driver for every implemented ATA port and the NVMe
//!      driver for its namespace, with the model and capacity each reports;
//!   2. marks every disk whose ESP carries the AngelOS boot signature and the
//!      disk the machine booted from, on either bus. Those disks are refused;
//!   3. reads `EFI/BOOT/BOOTX64.EFI` and `EFI/BOOT/KERNEL.ELF` from the media
//!      the loader really booted (CD-ROM, USB stick or disk), so the copy is
//!      the running payload;
//!   4. after a typed `ERASE`, writes one GPT, one 64 MiB FAT32 ESP, one
//!      AngelData partition and formats an AngelFS volume inside AngelData;
//!   5. flushes, reads both files and the AngelFS volume back and compares
//!      their CRC-32 / geometry.
//!
//! One list holds SATA disks first and NVMe namespaces after them, with stable
//! indices and a `sata`/`nvme` label. Whole-disk only: existing partitions and
//! other operating systems are erased. Secure Boot is not supported because
//! the loader and kernel are unsigned by UEFI tools. Every write is bounded by
//! the capacity the driver reported for that disk.

#[path = "installer_plan.rs"]
// Public so the desktop image reader opens the ESP through this one GPT and
// FAT32 path instead of growing a second one.
pub mod plan;

use alloc::vec::Vec;

use angelfs::{BlockDevice, Error as FsError};
use crate::ahci;
use crate::block;
use crate::fs_mount;
use crate::interrupts;
use crate::nvme;
use crate::serial;

use plan::{DiskKind, SectorReader, SectorSink};

const LINE_BYTES: usize = 96;
/// One confirmation read is cancelled after this many idle polls. No loop in
/// the installer waits without a bound.
const POLL_LIMIT: u32 = 100_000;
/// The largest single data write; both drivers move at most one DMA page.
const CHUNK_BYTES: usize = 4096;

fn read_device(kind: DiskKind, unit: u8, lba: u64, out: &mut [u8; plan::SECTOR_BYTES]) -> bool {
    match kind {
        DiskKind::Sata => ahci::read_port(unit, lba, out).is_ok(),
        DiskKind::Nvme => unit == 1 && nvme::read_block(lba, out).is_ok(),
    }
}

fn write_device(kind: DiskKind, unit: u8, lba: u64, data: &[u8]) -> Result<(), &'static str> {
    match kind {
        DiskKind::Sata => ahci::write_port(unit, lba, data)
            .map(|_| ())
            .map_err(|error| error.as_str()),
        DiskKind::Nvme => {
            if unit != 1 {
                return Err("NVMe namespace is not namespace 1");
            }
            let mut offset = 0usize;
            let mut sector = [0u8; plan::SECTOR_BYTES];
            while offset < data.len() {
                sector.copy_from_slice(&data[offset..offset + plan::SECTOR_BYTES]);
                nvme::write_block(lba + (offset / plan::SECTOR_BYTES) as u64, &sector)
                    .map_err(|error| error.as_str())?;
                offset += plan::SECTOR_BYTES;
            }
            Ok(())
        }
    }
}

fn flush_device(target: &plan::DiskEntry) -> Result<(), &'static str> {
    match target.kind {
        DiskKind::Sata => {
            if ahci::flush_port(target.port) {
                block::invalidate(block::Device::Ahci);
                Ok(())
            } else {
                Err("SATA cache flush failed")
            }
        }
        DiskKind::Nvme => {
            if target.port == 1 && nvme::flush().is_ok() {
                block::invalidate(block::Device::Nvme);
                Ok(())
            } else {
                Err("NVMe cache flush failed")
            }
        }
    }
}

fn invalidate_target(target: &plan::DiskEntry) {
    match target.kind {
        DiskKind::Sata => block::invalidate(block::Device::Ahci),
        DiskKind::Nvme => block::invalidate(block::Device::Nvme),
    }
}

struct DeviceReader {
    kind: DiskKind,
    port: u8,
}

impl SectorReader for DeviceReader {
    fn read(&mut self, lba: u64, out: &mut [u8; plan::SECTOR_BYTES]) -> bool {
        read_device(self.kind, self.port, lba, out)
    }
}

struct TargetReader {
    target: plan::DiskEntry,
}

impl SectorReader for TargetReader {
    fn read(&mut self, lba: u64, out: &mut [u8; plan::SECTOR_BYTES]) -> bool {
        if plan::check_range(lba, 1, self.target.sectors).is_err() {
            return false;
        }
        read_device(self.target.kind, self.target.port, lba, out)
    }
}

struct BlockSource {
    device: block::Device,
}

impl SectorReader for BlockSource {
    fn read(&mut self, lba: u64, out: &mut [u8; plan::SECTOR_BYTES]) -> bool {
        block::read_sector(self.device, lba, out)
    }
}

struct TargetSink {
    target: plan::DiskEntry,
    failure: &'static str,
}

impl TargetSink {
    fn new(target: &plan::DiskEntry) -> Self {
        Self {
            target: *target,
            failure: "",
        }
    }
}

impl SectorSink for TargetSink {
    fn write(&mut self, lba: u64, data: &[u8]) -> bool {
        if data.is_empty()
            || data.len() > CHUNK_BYTES
            || data.len() % plan::SECTOR_BYTES != 0
        {
            self.failure = "invalid sector write length";
            return false;
        }
        let count = (data.len() / plan::SECTOR_BYTES) as u64;
        if plan::check_range(lba, count, self.target.sectors).is_err() {
            self.failure = "write outside disk capacity";
            return false;
        }
        match write_device(self.target.kind, self.target.port, lba, data) {
            Ok(()) => true,
            Err(reason) => {
                self.failure = reason;
                false
            }
        }
    }
}

fn sink_error(sink: &TargetSink, fallback: &'static str) -> &'static str {
    if sink.failure.is_empty() {
        fallback
    } else {
        sink.failure
    }
}

/// AngelFS block device over one SATA port or NVMe namespace, starting at
/// `base`.
#[derive(Clone, Copy)]
struct TargetVolume {
    target: plan::DiskEntry,
    base: u64,
    sectors: u64,
}

impl BlockDevice for TargetVolume {
    fn sector_count(&self) -> u64 {
        self.sectors
    }

    fn read_sector(&mut self, lba: u64, out: &mut [u8]) -> Result<(), FsError> {
        if out.len() != plan::SECTOR_BYTES || lba >= self.sectors {
            return Err(FsError::Io);
        }
        let mut sector = [0u8; plan::SECTOR_BYTES];
        if !read_device(self.target.kind, self.target.port, self.base + lba, &mut sector) {
            return Err(FsError::Io);
        }
        out.copy_from_slice(&sector);
        Ok(())
    }

    fn write_sector(&mut self, lba: u64, data: &[u8]) -> Result<(), FsError> {
        if data.len() != plan::SECTOR_BYTES || lba >= self.sectors {
            return Err(FsError::Io);
        }
        write_device(self.target.kind, self.target.port, self.base + lba, data)
            .map_err(|_| FsError::Io)
    }

    fn flush(&mut self) -> Result<(), FsError> {
        flush_device(&self.target).map_err(|_| FsError::Io)
    }
}

struct BootSource {
    loader: Vec<u8>,
    kernel: Vec<u8>,
    crc: u32,
}

/// Small description of the source medium. The full loader and kernel are read
/// only after the user confirms the destructive step.
#[derive(Clone, Copy)]
struct SourceInfo {
    medium: &'static str,
    loader_size: usize,
    kernel_size: usize,
    fallback: Option<(DiskKind, u8)>,
}

struct Scan {
    source: Option<SourceInfo>,
    boot_ports: [u8; plan::MAX_DISKS],
    boot_port_count: usize,
    boot_nvme: [u32; plan::MAX_DISKS],
    boot_nvme_count: usize,
}

fn reports() -> ([plan::PortReport; plan::MAX_DISKS], usize) {
    let (ports, count) = ahci::ports();
    let mut list = [plan::PortReport::EMPTY; plan::MAX_DISKS];
    let mut index = 0usize;
    while index < count && index < plan::MAX_DISKS {
        let port = ports[index];
        list[index] = plan::PortReport {
            port: port.port,
            present: port.present,
            model: port.model,
            model_len: port.model_len as u8,
            sectors: port.sectors,
        };
        index += 1;
    }
    (list, index)
}

/// Ask the existing NVMe driver for its namespace. The driver brings up
/// namespace 1 of the first controller; it reports the model, capacity and
/// block size from Identify Namespace.
fn nvme_reports() -> ([plan::NvmeReport; plan::MAX_DISKS], usize) {
    let mut list = [plan::NvmeReport::EMPTY; plan::MAX_DISKS];
    let info = nvme::info();
    if !info.found {
        return (list, 0);
    }
    if !info.initialized || info.namespace_size == 0 {
        kprintln!(
            "[installer] nvme       unavailable: {}{}",
            info.error,
            if info.error.is_empty() { "not initialised" } else { "" }
        );
        return (list, 0);
    }
    if info.lba_size != plan::SECTOR_BYTES as u32 {
        kprintln!(
            "[installer] nvme       namespace 1 has {} byte blocks; only 512 byte blocks are supported",
            info.lba_size
        );
        return (list, 0);
    }
    let mut model = [0u8; 40];
    model.copy_from_slice(&info.model);
    let mut model_len = 40usize;
    while model_len > 0 && (model[model_len - 1] == 0 || model[model_len - 1] == b' ') {
        model_len -= 1;
    }
    list[0] = plan::NvmeReport {
        namespace: 1,
        present: true,
        model,
        model_len: model_len as u8,
        sectors: info.namespace_size,
        lba_size: info.lba_size,
    };
    (list, 1)
}

/// Read the primary GPT, its ESP and both boot files through any sector
/// reader. `limit` is the device capacity when known (0 skips the check).
fn probe_reader(
    reader: &mut impl SectorReader,
    limit: u64,
) -> Option<(plan::FatVolume, plan::DirEntry, plan::DirEntry)> {
    let mut header = [0u8; plan::SECTOR_BYTES];
    if !reader.read(1, &mut header) {
        return None;
    }
    let table_bytes = plan::gpt_table_bytes(&header)?;
    let table_lba = plan::gpt_entries_lba(&header)?;
    let table_sectors = (table_bytes + plan::SECTOR_BYTES - 1) / plan::SECTOR_BYTES;
    let mut table = Vec::new();
    table.resize(table_sectors * plan::SECTOR_BYTES, 0u8);
    let mut sector = 0usize;
    while sector < table_sectors {
        let mut data = [0u8; plan::SECTOR_BYTES];
        if !reader.read(table_lba + sector as u64, &mut data) {
            return None;
        }
        let offset = sector * plan::SECTOR_BYTES;
        table[offset..offset + plan::SECTOR_BYTES].copy_from_slice(&data);
        sector += 1;
    }
    let esp = plan::esp_partition(&header, &table).ok()?;
    if esp.first_lba < plan::GPT_FIRST_USABLE || (limit != 0 && esp.last_lba >= limit) {
        return None;
    }
    let mut bpb = [0u8; plan::SECTOR_BYTES];
    if !reader.read(esp.first_lba, &mut bpb) {
        return None;
    }
    let volume = plan::parse_fat(&bpb, esp.first_lba)?;
    let loader = plan::open_path(&volume, reader, plan::LOADER_PATH)?;
    let kernel = plan::open_path(&volume, reader, plan::KERNEL_PATH)?;
    if loader.size == 0
        || kernel.size == 0
        || loader.size as usize > plan::MAX_LOADER_BYTES
        || kernel.size as usize > plan::MAX_KERNEL_BYTES
    {
        return None;
    }
    Some((volume, loader, kernel))
}

fn payload_reader(
    reader: &mut impl SectorReader,
    volume: &plan::FatVolume,
    loader_entry: &plan::DirEntry,
    kernel_entry: &plan::DirEntry,
) -> Option<BootSource> {
    let mut loader = Vec::new();
    loader.resize(loader_entry.size as usize, 0u8);
    if plan::read_file(volume, reader, loader_entry, &mut loader).is_err() {
        return None;
    }
    let mut kernel = Vec::new();
    kernel.resize(kernel_entry.size as usize, 0u8);
    if plan::read_file(volume, reader, kernel_entry, &mut kernel).is_err() {
        return None;
    }
    let crc = plan::crc32(&loader).rotate_left(13) ^ plan::crc32(&kernel);
    Some(BootSource { loader, kernel, crc })
}

/// Read the GPT/ESP metadata from the media the loader reported. This is what
/// makes a CD-ROM boot work with an AHCI or NVMe target disk attached.
fn probe_boot_source() -> Option<SourceInfo> {
    let device = block::boot_device();
    let mut reader = BlockSource { device };
    let (_, loader, kernel) = probe_reader(&mut reader, 0)?;
    Some(SourceInfo {
        medium: block::media_name(),
        loader_size: loader.size as usize,
        kernel_size: kernel.size as usize,
        fallback: None,
    })
}

/// Load the full loader and kernel after confirmation.
fn load_source(info: &SourceInfo) -> Option<BootSource> {
    if let Some((kind, unit)) = info.fallback {
        let mut reader = DeviceReader { kind, port: unit };
        let (volume, loader, kernel) = probe_reader(&mut reader, 0)?;
        let mut reader = DeviceReader { kind, port: unit };
        payload_reader(&mut reader, &volume, &loader, &kernel)
    } else {
        let device = block::boot_device();
        let mut reader = BlockSource { device };
        let (volume, loader, kernel) = probe_reader(&mut reader, 0)?;
        let mut reader = BlockSource { device };
        payload_reader(&mut reader, &volume, &loader, &kernel)
    }
}

/// Check one AHCI or NVMe target for the AngelOS boot signature. Returns the
/// partition metadata too when it is readable, as a fallback source.
fn scan_target(
    kind: DiskKind,
    unit: u8,
    sectors: u64,
) -> Option<(plan::FatVolume, plan::DirEntry, plan::DirEntry)> {
    let mut reader = DeviceReader { kind, port: unit };
    probe_reader(&mut reader, sectors)
}

fn scan(ports: &[plan::PortReport], nvme: &[plan::NvmeReport]) -> Scan {
    let mut result = Scan {
        source: None,
        boot_ports: [0u8; plan::MAX_DISKS],
        boot_port_count: 0,
        boot_nvme: [0u32; plan::MAX_DISKS],
        boot_nvme_count: 0,
    };
    let boot_device = block::boot_device();
    if boot_device == block::Device::Ahci && ahci::ata_available() {
        let port = ahci::info().port;
        if port != 0xff && result.boot_port_count < plan::MAX_DISKS {
            result.boot_ports[result.boot_port_count] = port;
            result.boot_port_count += 1;
        }
    }
    if boot_device == block::Device::Nvme {
        for report in nvme {
            if report.present
                && report.namespace != 0
                && result.boot_nvme_count < plan::MAX_DISKS
                && !result.boot_nvme[..result.boot_nvme_count].contains(&report.namespace)
            {
                result.boot_nvme[result.boot_nvme_count] = report.namespace;
                result.boot_nvme_count += 1;
            }
        }
    }
    let mut fallback = None;
    for report in ports {
        if !report.present || report.sectors == 0 {
            continue;
        }
        let Some((_, loader, kernel)) = scan_target(DiskKind::Sata, report.port, report.sectors)
        else {
            continue;
        };
        if result.boot_port_count < plan::MAX_DISKS
            && !result.boot_ports[..result.boot_port_count].contains(&report.port)
        {
            result.boot_ports[result.boot_port_count] = report.port;
            result.boot_port_count += 1;
        }
        if fallback.is_none() {
            fallback = Some(SourceInfo {
                medium: "ATA disk",
                loader_size: loader.size as usize,
                kernel_size: kernel.size as usize,
                fallback: Some((DiskKind::Sata, report.port)),
            });
        }
    }
    for report in nvme {
        if !report.present || report.sectors == 0 || report.namespace == 0 || report.namespace > u8::MAX as u32 {
            continue;
        }
        let namespace = report.namespace;
        let Some((_, loader, kernel)) =
            scan_target(DiskKind::Nvme, namespace as u8, report.sectors)
        else {
            continue;
        };
        if result.boot_nvme_count < plan::MAX_DISKS
            && !result.boot_nvme[..result.boot_nvme_count].contains(&namespace)
        {
            result.boot_nvme[result.boot_nvme_count] = namespace;
            result.boot_nvme_count += 1;
        }
        if fallback.is_none() {
            fallback = Some(SourceInfo {
                medium: "NVMe disk",
                loader_size: loader.size as usize,
                kernel_size: kernel.size as usize,
                fallback: Some((DiskKind::Nvme, namespace as u8)),
            });
        }
    }
    result.source = probe_boot_source().or(fallback);
    result
}

fn print_limits() {
    kprintln!(
        "[installer] notice     whole disk only | existing partitions and other systems are erased | Secure Boot is not supported"
    );
}

fn print_disks(list: &[plan::DiskEntry], count: usize) {
    kprintln!(
        "[installer] disks      {} disk(s) on AHCI SATA ports and NVMe namespaces",
        count
    );
    let mut index = 0usize;
    while index < count {
        let disk = list[index];
        let model = core::str::from_utf8(plan::model_text(disk.model_str())).unwrap_or("?");
        let state = if disk.boot { "BOOT DISK" } else { "target candidate" };
        let small = if !disk.boot && disk.sectors < plan::MIN_DISK_SECTORS {
            " | too small"
        } else {
            ""
        };
        let bytes = disk.bytes();
        if bytes >= 1024 * 1024 * 1024 {
            let (gib, mib) = disk.gib_part();
            kprintln!(
                "[installer] disk {:<2}    {} | {} | {} GiB {} MiB ({} bytes) | {} sectors | {}{}",
                disk.index,
                disk.kind_label(),
                model,
                gib,
                mib,
                bytes,
                disk.sectors,
                state,
                small
            );
        } else {
            kprintln!(
                "[installer] disk {:<2}    {} | {} | {} MiB ({} bytes) | {} sectors | {}{}",
                disk.index,
                disk.kind_label(),
                model,
                disk.mib(),
                bytes,
                disk.sectors,
                state,
                small
            );
        }
        index += 1;
    }
}

fn print_source(source: Option<&SourceInfo>) {
    match source {
        Some(source) => kprintln!(
            "[installer] source     {} | BOOTX64.EFI {} bytes | KERNEL.ELF {} bytes",
            source.medium,
            source.loader_size,
            source.kernel_size
        ),
        None => kprintln!(
            "[installer] source     no readable AngelOS ESP on the boot medium; install is refused"
        ),
    }
}

fn parse_index(text: &[u8]) -> Option<usize> {
    if text.is_empty() || text.len() > 3 {
        return None;
    }
    let mut value = 0usize;
    for byte in text {
        if !byte.is_ascii_digit() {
            return None;
        }
        value = value * 10 + (byte - b'0') as usize;
    }
    Some(value)
}

fn read_line(line: &mut [u8]) -> usize {
    let mut len = 0usize;
    let mut polls = 0u32;
    while polls < POLL_LIMIT {
        polls += 1;
        let Some(byte) = serial::try_read() else {
            interrupts::idle();
            continue;
        };
        match byte {
            b'\r' | b'\n' => {
                serial::emit("\n", true, true);
                return len;
            }
            8 | 127 => {
                if len > 0 {
                    len -= 1;
                    serial::emit("\x08 \x08", true, true);
                }
            }
            0x20..=0x7e => {
                if len + 1 < line.len() {
                    line[len] = byte;
                    len += 1;
                    serial::write_byte(byte);
                }
            }
            _ => {}
        }
    }
    kprintln!("[installer] input      no key within the time limit");
    len
}

fn data_geometry(layout: &plan::Plan) -> Result<(u64, u64, u32), &'static str> {
    plan::data_volume(
        layout,
        fs_mount::VOLUME_OFFSET_SECTORS,
        fs_mount::VOLUME_BLOCKS,
        angelfs::MIN_BLOCKS,
    )
    .ok_or("AngelData partition is too small for an AngelFS volume")
}

fn format_angeldata(
    target: &plan::DiskEntry,
    layout: &plan::Plan,
) -> Result<(u32, u32), &'static str> {
    let (base, sectors, blocks) = data_geometry(layout)?;
    let mut disk = TargetVolume {
        target: *target,
        base,
        sectors,
    };
    angelfs::Volume::format(&mut disk, blocks).map_err(|error| error.reason())?;
    let volume = angelfs::Volume::mount(disk).map_err(|error| error.reason())?;
    let info = volume.info();
    if info.total_blocks != blocks {
        return Err("AngelFS geometry mismatch after format");
    }
    Ok((info.total_blocks, info.generation))
}

fn copy(source: &BootSource, target: &plan::DiskEntry) -> Result<(), &'static str> {
    let layout = plan::plan(target.sectors).map_err(|_| "target has no room for both partitions")?;
    let fat = plan::fat_plan(source.loader.len(), source.kernel.len())
        .map_err(|_| "loader and kernel do not fit a 64 MiB ESP")?;
    let guid = plan::disk_guid_kind(target.kind, target.port, target.sectors, source.crc);
    let mut sink = TargetSink::new(target);
    invalidate_target(target);

    kprintln!(
        "[installer] progress   1/6 partition table | {} disk {} | protective MBR and GPT",
        target.kind_label(),
        target.index
    );
    kprintln!("[installer] write      protective MBR and primary/backup GPT");
    if plan::write_gpt(&layout, &guid, &mut sink).is_err() {
        return Err(sink_error(&sink, "GPT write failed"));
    }

    kprintln!(
        "[installer] progress   2/6 ESP filesystem | FAT32 64 MiB on {} disk {}",
        target.kind_label(),
        target.index
    );
    kprintln!(
        "[installer] write      FAT32 ESP | BOOTX64.EFI {} bytes | KERNEL.ELF {} bytes",
        source.loader.len(),
        source.kernel.len()
    );
    let kind_bits = match target.kind {
        DiskKind::Sata => 0u32,
        DiskKind::Nvme => 0x4e56_0000u32,
    };
    let volume_id = source.crc ^ ((target.port as u32) << 8) ^ kind_bits;
    if plan::format_esp_layout(&fat, &mut sink, volume_id).is_err() {
        return Err(sink_error(&sink, "FAT32 layout write failed"));
    }

    kprintln!(
        "[installer] progress   3/6 boot loader | BOOTX64.EFI {} bytes",
        source.loader.len()
    );
    if plan::format_esp_file(&fat, &mut sink, fat.loader_start(), &source.loader).is_err() {
        return Err(sink_error(&sink, "BOOTX64.EFI write failed"));
    }

    kprintln!(
        "[installer] progress   4/6 kernel payload | KERNEL.ELF {} bytes",
        source.kernel.len()
    );
    if plan::format_esp_file(&fat, &mut sink, fat.kernel_start(), &source.kernel).is_err() {
        return Err(sink_error(&sink, "KERNEL.ELF write failed"));
    }

    let (base, sectors, blocks) = data_geometry(&layout)?;
    kprintln!(
        "[installer] progress   5/6 data partition | AngelData AngelFS {} blocks at LBA {}",
        blocks,
        base
    );
    kprintln!(
        "[installer] format     AngelFS on AngelData | {} blocks at LBA {}",
        blocks,
        base
    );
    let (formatted_blocks, generation) = format_angeldata(target, &layout)?;
    if formatted_blocks != blocks {
        return Err("AngelFS format geometry mismatch");
    }
    if let Err(reason) = flush_device(target) {
        return Err(reason);
    }
    let _ = sectors;
    kprintln!("[installer] progress   6/6 verify | GPT, ESP files and AngelFS");
    verify(target, &fat, source, &layout, blocks, generation)
}

fn verify(
    target: &plan::DiskEntry,
    fat: &plan::FatPlan,
    source: &BootSource,
    layout: &plan::Plan,
    blocks: u32,
    generation: u32,
) -> Result<(), &'static str> {
    let mut reader = TargetReader { target: *target };
    let mut header = [0u8; plan::SECTOR_BYTES];
    if !reader.read(1, &mut header) || &header[..8] != b"EFI PART" {
        return Err("primary GPT header readback failed");
    }
    let mut bpb = [0u8; plan::SECTOR_BYTES];
    if !reader.read(fat.start, &mut bpb) {
        return Err("FAT32 boot sector readback failed");
    }
    let volume = plan::parse_fat(&bpb, fat.start).ok_or("FAT32 geometry readback failed")?;
    let loader = plan::open_path(&volume, &mut reader, plan::LOADER_PATH)
        .ok_or("BOOTX64.EFI missing after write")?;
    let kernel = plan::open_path(&volume, &mut reader, plan::KERNEL_PATH)
        .ok_or("KERNEL.ELF missing after write")?;
    let (loader_len, loader_crc) =
        plan::file_checksum(&volume, &mut reader, &loader).ok_or("BOOTX64.EFI readback failed")?;
    if loader_len as usize != source.loader.len() || loader_crc != plan::crc32(&source.loader) {
        return Err("BOOTX64.EFI checksum mismatch");
    }
    let (kernel_len, kernel_crc) =
        plan::file_checksum(&volume, &mut reader, &kernel).ok_or("KERNEL.ELF readback failed")?;
    if kernel_len as usize != source.kernel.len() || kernel_crc != plan::crc32(&source.kernel) {
        return Err("KERNEL.ELF checksum mismatch");
    }
    kprintln!(
        "[installer] verify     GPT, FAT32, BOOTX64.EFI {} bytes crc {:08x}, KERNEL.ELF {} bytes crc {:08x}: PASS",
        loader_len,
        loader_crc,
        kernel_len,
        kernel_crc
    );
    let (base, sectors, expected) = data_geometry(layout)?;
    let disk = TargetVolume {
        target: *target,
        base,
        sectors,
    };
    let angel = angelfs::Volume::mount(disk).map_err(|_| "AngelFS mount after format failed")?;
    let info = angel.info();
    if info.total_blocks != expected || info.total_blocks != blocks || info.files != 0 {
        return Err("AngelFS readback geometry mismatch");
    }
    kprintln!(
        "[installer] verify     AngelFS v{} {} blocks, generation {}, empty root: PASS",
        info.version,
        info.total_blocks,
        generation
    );
    Ok(())
}

fn install(info: &SourceInfo, target: &plan::DiskEntry, confirmed: bool) {
    if !confirmed {
        kprintln!(
            "[installer] warning    whole disk only: all partitions and other systems on disk {} are erased | Secure Boot is not supported",
            target.index
        );
        let model = core::str::from_utf8(plan::model_text(target.model_str())).unwrap_or("?");
        kprintln!(
            "[installer] target     disk {} | {} | {} | {} MiB ({} bytes)",
            target.index,
            target.kind_label(),
            model,
            target.mib(),
            target.bytes()
        );
        serial::emit("Type ERASE to destroy this disk: ", true, true);
        let mut line = [0u8; LINE_BYTES];
        let len = read_line(&mut line);
        if !plan::confirmation_matches(&line[..len]) {
            kprintln!("[installer] aborted    confirmation was not ERASE");
            return;
        }
    } else {
        kprintln!(
            "[installer] confirm    ERASE supplied on the command line | whole disk {} will be erased",
            target.index
        );
    }
    let Some(source) = load_source(info) else {
        kprintln!(
            "[installer] install    disk {}: FAIL (no readable boot payload)",
            target.index
        );
        return;
    };
    match copy(&source, target) {
        Ok(()) => kprintln!(
            "[installer] install    disk {}: PASS | remove the ISO or source medium and boot the target disk",
            target.index
        ),
        Err(error) => kprintln!("[installer] install    disk {}: FAIL ({})", target.index, error),
    }
}

fn resolve<'a>(session: &'a Session, index: usize) -> Result<&'a plan::DiskEntry, ()> {
    match plan::pick(&session.list[..session.count], index) {
        Ok(target) => Ok(&session.list[target.index as usize]),
        Err(plan::PickError::BootDisk) => {
            kprintln!(
                "[installer] error      disk {} carries the running AngelOS boot signature",
                index
            );
            Err(())
        }
        Err(plan::PickError::TooSmall { sectors, needed }) => {
            let bytes = sectors.saturating_mul(plan::SECTOR_BYTES as u64);
            let needed_bytes = needed.saturating_mul(plan::SECTOR_BYTES as u64);
            kprintln!(
                "[installer] error      disk {} is too small: {} MiB ({} bytes); need at least {} MiB ({} bytes)",
                index,
                bytes / (1024 * 1024),
                bytes,
                needed_bytes / (1024 * 1024),
                needed_bytes
            );
            Err(())
        }
        Err(plan::PickError::NoSuchDisk) | Err(plan::PickError::NotPresent) => {
            kprintln!("[installer] error      disk {} is not in the list", index);
            Err(())
        }
    }
}

struct Session {
    list: [plan::DiskEntry; plan::MAX_DISKS],
    count: usize,
    source: Option<SourceInfo>,
}

fn prepare() -> Session {
    let (ports, port_count) = reports();
    let (nvme, nvme_count) = nvme_reports();
    let scanned = scan(&ports[..port_count], &nvme[..nvme_count]);
    let (list, list_count) = plan::mixed_disk_list(
        &ports[..port_count],
        &scanned.boot_ports[..scanned.boot_port_count],
        &nvme[..nvme_count],
        &scanned.boot_nvme[..scanned.boot_nvme_count],
    );
    Session {
        list,
        count: list_count,
        source: scanned.source,
    }
}

fn run_install(session: &Session, index: usize, confirmed: bool) {
    let Ok(target) = resolve(session, index) else {
        return;
    };
    let Some(source) = session.source.as_ref() else {
        kprintln!("[installer] error      no boot payload to copy");
        return;
    };
    install(source, target, confirmed);
}

fn interactive(session: &Session) {
    print_source(session.source.as_ref());
    print_disks(&session.list[..session.count], session.count);
    kprintln!("[installer] command    install <n> | install <n> ERASE (unattended) | list | quit");
    let mut line = [0u8; LINE_BYTES];
    loop {
        serial::emit("installer> ", true, true);
        let len = read_line(&mut line);
        let text = &line[..len];
        if text.is_empty() || text == b"list" {
            print_disks(&session.list[..session.count], session.count);
            continue;
        }
        if text == b"quit" || text == b"exit" {
            kprintln!("[installer] exit");
            return;
        }
        if let Some(rest) = text.strip_prefix(b"install ") {
            let rest = core::str::from_utf8(rest).unwrap_or("");
            let mut words = rest.split_whitespace();
            let Some(number) = words.next() else {
                kprintln!("[installer] error      install expects a disk number");
                continue;
            };
            let Some(index) = parse_index(number.as_bytes()) else {
                kprintln!("[installer] error      install expects a disk number");
                continue;
            };
            let confirmed = match (words.next(), words.next()) {
                (None, _) => false,
                (Some("ERASE"), None) => true,
                _ => {
                    kprintln!("[installer] error      usage: install <n> [ERASE]");
                    continue;
                }
            };
            run_install(session, index, confirmed);
            continue;
        }
        kprintln!("[installer] error      unknown command");
    }
}

/// Entry point for the shell `install` command.
///
/// `install` starts the interactive prompt, `install list` shows the disks,
/// `install <n>` asks for the typed confirmation, and `install <n> ERASE` runs
/// unattended because the confirmation word is part of the typed command line.
pub fn command(args: &[&str]) {
    print_limits();
    let session = prepare();
    match args {
        [] => interactive(&session),
        ["list"] => {
            print_source(session.source.as_ref());
            print_disks(&session.list[..session.count], session.count);
        }
        [number] => match parse_index(number.as_bytes()) {
            Some(index) => run_install(&session, index, false),
            None => kprintln!("[installer] error      usage: install [list | <n> [ERASE]]"),
        },
        [number, "ERASE"] => match parse_index(number.as_bytes()) {
            Some(index) => run_install(&session, index, true),
            None => kprintln!("[installer] error      usage: install [list | <n> [ERASE]]"),
        },
        _ => kprintln!("[installer] error      usage: install [list | <n> [ERASE]]"),
    }
}

/// Compatibility entry point for callers that expect the old interactive loop.
pub fn run() {
    command(&[]);
}
