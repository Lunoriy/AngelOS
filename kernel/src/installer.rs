//! ANGEL INSTALLER — install the running AngelOS payload onto another disk.
//!
//! The installer is reached from the kernel shell (`install`). It:
//!
//!   1. asks the AHCI driver for every implemented port with an ATA device and
//!      for the model and capacity that IDENTIFY DEVICE reported;
//!   2. marks every AHCI disk whose ESP carries the AngelOS boot signature and
//!      the AHCI port the machine booted from, if that is an ATA disk. Those
//!      disks are refused as targets;
//!   3. reads `EFI/BOOT/BOOTX64.EFI` and `EFI/BOOT/KERNEL.ELF` from the media
//!      the loader really booted (CD-ROM, USB stick or disk), so the copy is
//!      the running payload;
//!   4. after a typed `ERASE`, writes one GPT, one 64 MiB FAT32 ESP, one
//!      AngelData partition and formats an AngelFS volume inside AngelData;
//!   5. flushes, reads both files and the AngelFS volume back and compares
//!      their CRC-32 / geometry.
//!
//! Whole-disk only: existing partitions and other operating systems are erased.
//! Secure Boot is not supported because the loader and kernel are unsigned by
//! UEFI tools. Every write goes through `ahci::write_port`, which refuses any
//! range past the capacity IDENTIFY reported for that port.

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
use crate::serial;

use plan::{SectorReader, SectorSink};

const LINE_BYTES: usize = 96;
/// One confirmation read is cancelled after this many idle polls. No loop in
/// the installer waits without a bound.
const POLL_LIMIT: u32 = 100_000;
/// The largest single data write; the AHCI driver owns one 4 KiB DMA page.
const CHUNK_BYTES: usize = 4096;

struct PortSource {
    port: u8,
}

impl SectorReader for PortSource {
    fn read(&mut self, lba: u64, out: &mut [u8; plan::SECTOR_BYTES]) -> bool {
        ahci::read_port(self.port, lba, out).is_ok()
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

struct PortSink {
    port: u8,
    capacity: u64,
}

impl SectorSink for PortSink {
    fn write(&mut self, lba: u64, data: &[u8]) -> bool {
        if data.is_empty() || data.len() > CHUNK_BYTES || data.len() % plan::SECTOR_BYTES != 0 {
            return false;
        }
        let count = (data.len() / plan::SECTOR_BYTES) as u64;
        if plan::check_range(lba, count, self.capacity).is_err() {
            return false;
        }
        ahci::write_port(self.port, lba, data).is_ok()
    }
}

/// AngelFS block device over one AHCI port, starting at `base`.
#[derive(Clone, Copy)]
struct PortVolume {
    port: u8,
    base: u64,
    sectors: u64,
}

impl BlockDevice for PortVolume {
    fn sector_count(&self) -> u64 {
        self.sectors
    }

    fn read_sector(&mut self, lba: u64, out: &mut [u8]) -> Result<(), FsError> {
        if out.len() != plan::SECTOR_BYTES || lba >= self.sectors {
            return Err(FsError::Io);
        }
        let mut sector = [0u8; plan::SECTOR_BYTES];
        ahci::read_port(self.port, self.base + lba, &mut sector).map_err(|_| FsError::Io)?;
        out.copy_from_slice(&sector);
        Ok(())
    }

    fn write_sector(&mut self, lba: u64, data: &[u8]) -> Result<(), FsError> {
        if data.len() != plan::SECTOR_BYTES || lba >= self.sectors {
            return Err(FsError::Io);
        }
        let mut sector = [0u8; plan::SECTOR_BYTES];
        sector.copy_from_slice(data);
        ahci::write_port(self.port, self.base + lba, &sector).map_err(|_| FsError::Io)?;
        Ok(())
    }

    fn flush(&mut self) -> Result<(), FsError> {
        if ahci::flush_port(self.port) {
            Ok(())
        } else {
            Err(FsError::Io)
        }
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
    port: Option<u8>,
}

struct Scan {
    source: Option<SourceInfo>,
    boot_ports: [u8; plan::MAX_DISKS],
    boot_count: usize,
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
/// makes a CD-ROM boot work with an AHCI target disk attached.
fn probe_boot_source() -> Option<SourceInfo> {
    let device = block::boot_device();
    let mut reader = BlockSource { device };
    let (_, loader, kernel) = probe_reader(&mut reader, 0)?;
    Some(SourceInfo {
        medium: block::media_name(),
        loader_size: loader.size as usize,
        kernel_size: kernel.size as usize,
        port: None,
    })
}

/// Load the full loader and kernel after confirmation.
fn load_source(info: &SourceInfo) -> Option<BootSource> {
    if let Some(port) = info.port {
        let mut reader = PortSource { port };
        let (volume, loader, kernel) = probe_reader(&mut reader, 0)?;
        let mut reader = PortSource { port };
        payload_reader(&mut reader, &volume, &loader, &kernel)
    } else {
        let device = block::boot_device();
        let mut reader = BlockSource { device };
        let (volume, loader, kernel) = probe_reader(&mut reader, 0)?;
        let mut reader = BlockSource { device };
        payload_reader(&mut reader, &volume, &loader, &kernel)
    }
}

/// Check one AHCI ATA port for the AngelOS boot signature. Returns the
/// payload too when it is readable, as a fallback source for older boots.
fn scan_port(
    report: &plan::PortReport,
) -> Option<(plan::FatVolume, plan::DirEntry, plan::DirEntry)> {
    let mut reader = PortSource { port: report.port };
    probe_reader(&mut reader, report.sectors)
}

fn scan(reports: &[plan::PortReport]) -> Scan {
    let mut result = Scan {
        source: None,
        boot_ports: [0u8; plan::MAX_DISKS],
        boot_count: 0,
    };
    let boot_device = block::boot_device();
    if boot_device == block::Device::Ahci && ahci::ata_available() {
        let port = ahci::info().port;
        if port != 0xff && result.boot_count < plan::MAX_DISKS {
            result.boot_ports[result.boot_count] = port;
            result.boot_count += 1;
        }
    }
    let mut fallback = None;
    let mut index = 0usize;
    while index < reports.len() {
        let report = reports[index];
        index += 1;
        if !report.present || report.sectors == 0 {
            continue;
        }
        let Some((_, loader, kernel)) = scan_port(&report) else {
            continue;
        };
        if result.boot_count < plan::MAX_DISKS
            && !result.boot_ports[..result.boot_count].contains(&report.port)
        {
            result.boot_ports[result.boot_count] = report.port;
            result.boot_count += 1;
        }
        if fallback.is_none() {
            fallback = Some(SourceInfo {
                medium: "ATA disk",
                loader_size: loader.size as usize,
                kernel_size: kernel.size as usize,
                port: Some(report.port),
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
        "[installer] disks      {} disk(s) on AHCI ports with an ATA device",
        count
    );
    let mut index = 0usize;
    while index < count {
        let disk = list[index];
        let model = core::str::from_utf8(plan::model_text(disk.model_str())).unwrap_or("?");
        kprintln!(
            "[installer] disk {:<2}    {} | {} MiB | {} sectors | {}{}",
            disk.index,
            model,
            disk.mib(),
            disk.sectors,
            if disk.boot { "BOOT DISK" } else { "target candidate" },
            if !disk.boot && disk.sectors < plan::MIN_DISK_SECTORS {
                " | too small"
            } else {
                ""
            }
        );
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
    let mut disk = PortVolume {
        port: target.port,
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
    let guid = plan::disk_guid(target.port, target.sectors, source.crc);
    let mut sink = PortSink {
        port: target.port,
        capacity: target.sectors,
    };

    kprintln!("[installer] write      protective MBR and primary/backup GPT");
    plan::write_gpt(&layout, &guid, &mut sink).map_err(|_| "GPT write failed")?;
    kprintln!(
        "[installer] write      FAT32 ESP | BOOTX64.EFI {} bytes | KERNEL.ELF {} bytes",
        source.loader.len(),
        source.kernel.len()
    );
    let volume_id = source.crc ^ ((target.port as u32) << 8);
    plan::format_esp(
        &fat,
        &mut sink,
        volume_id,
        &source.loader,
        &source.kernel,
    )
    .map_err(|_| "FAT32 write failed")?;
    let (base, sectors, blocks) = data_geometry(&layout)?;
    kprintln!(
        "[installer] format     AngelFS on AngelData | {} blocks at LBA {}",
        blocks,
        base
    );
    let (formatted_blocks, generation) = format_angeldata(target, &layout)?;
    if formatted_blocks != blocks {
        return Err("AngelFS format geometry mismatch");
    }
    if !ahci::flush_port(target.port) {
        return Err("flush after write failed");
    }
    let _ = sectors;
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
    let mut reader = PortSource { port: target.port };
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
    let disk = PortVolume {
        port: target.port,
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
            "[installer] target     disk {} | {} | {} MiB | {} bytes",
            target.index,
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
            kprintln!(
                "[installer] error      disk {} has {} sectors; {} are needed",
                index,
                sectors,
                needed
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
    let (reports, count) = reports();
    let scanned = scan(&reports[..count]);
    let (list, list_count) =
        plan::disk_list(&reports[..count], &scanned.boot_ports[..scanned.boot_count]);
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
