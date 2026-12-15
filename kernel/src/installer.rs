//! ANGEL INSTALLER — copy the running boot loader and kernel to another disk.
//!
//! The installer is reached from the kernel shell, not from a separate boot
//! image. It:
//!
//!   1. asks the AHCI driver for every implemented port with an ATA device and
//!      for the model and capacity that IDENTIFY DEVICE reported;
//!   2. marks every disk whose ESP carries the AngelOS boot signature. Those
//!      disks are refused as targets, by content identity, whatever their
//!      number;
//!   3. reads `EFI/BOOT/BOOTX64.EFI` and `EFI/BOOT/KERNEL.ELF` from that ESP,
//!      so the copy is the payload the machine really booted;
//!   4. after a typed `ERASE`, writes one GPT, one 64 MiB FAT32 ESP and one
//!      AngelData partition to the chosen disk;
//!   5. flushes, reads both files back and compares their CRC-32.
//!
//! Every write goes through `ahci::write_port`, which refuses any range past
//! the capacity IDENTIFY reported for that port. All loops are bounded by the
//! GPT size, the ESP size or the file size.
//!
//! Status: the format and plan are host-tested in `tests/installer.rs`. The
//! hardware path (port enumeration, read, write, flush) has not run here; it
//! needs the bare-metal build and a machine with two SATA disks.

#[path = "installer_plan.rs"]
// Public so the desktop image reader opens the ESP through this one GPT and
// FAT32 path instead of growing a second one.
pub mod plan;

use alloc::vec::Vec;

use crate::ahci;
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

struct BootSource {
    port: u8,
    loader: Vec<u8>,
    kernel: Vec<u8>,
    crc: u32,
}

struct Scan {
    source: Option<BootSource>,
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

/// Read the primary GPT, the ESP and both boot files from one port. Returns
/// None at the first field that is missing or out of bounds.
fn probe(report: &plan::PortReport) -> Option<(plan::FatVolume, plan::DirEntry, plan::DirEntry)> {
    if report.sectors <= plan::ESP_START_LBA + plan::ESP_SECTORS {
        return None;
    }
    let mut reader = PortSource { port: report.port };
    let mut header = [0u8; plan::SECTOR_BYTES];
    if !reader.read(1, &mut header) {
        return None;
    }
    let mut table = Vec::new();
    table.resize(plan::GPT_TABLE_BYTES, 0u8);
    let mut sector = 0usize;
    while sector < plan::GPT_TABLE_SECTORS {
        let mut data = [0u8; plan::SECTOR_BYTES];
        if !reader.read(2 + sector as u64, &mut data) {
            return None;
        }
        let offset = sector * plan::SECTOR_BYTES;
        table[offset..offset + plan::SECTOR_BYTES].copy_from_slice(&data);
        sector += 1;
    }
    let esp = plan::esp_partition(&header, &table).ok()?;
    if esp.first_lba < plan::GPT_FIRST_USABLE || esp.last_lba >= report.sectors {
        return None;
    }
    let mut bpb = [0u8; plan::SECTOR_BYTES];
    if !reader.read(esp.first_lba, &mut bpb) {
        return None;
    }
    let volume = plan::parse_fat(&bpb, esp.first_lba)?;
    let loader = plan::open_path(&volume, &mut reader, plan::LOADER_PATH)?;
    let kernel = plan::open_path(&volume, &mut reader, plan::KERNEL_PATH)?;
    if loader.size == 0
        || kernel.size == 0
        || loader.size as usize > plan::MAX_LOADER_BYTES
        || kernel.size as usize > plan::MAX_KERNEL_BYTES
    {
        return None;
    }
    Some((volume, loader, kernel))
}

fn payload(
    report: &plan::PortReport,
    volume: &plan::FatVolume,
    loader_entry: &plan::DirEntry,
    kernel_entry: &plan::DirEntry,
) -> Option<BootSource> {
    let mut reader = PortSource { port: report.port };
    let mut loader = Vec::new();
    loader.resize(loader_entry.size as usize, 0u8);
    if plan::read_file(volume, &mut reader, loader_entry, &mut loader).is_err() {
        return None;
    }
    let mut kernel = Vec::new();
    kernel.resize(kernel_entry.size as usize, 0u8);
    if plan::read_file(volume, &mut reader, kernel_entry, &mut kernel).is_err() {
        return None;
    }
    let crc = plan::crc32(&loader).rotate_left(13) ^ plan::crc32(&kernel);
    Some(BootSource {
        port: report.port,
        loader,
        kernel,
        crc,
    })
}

fn scan(reports: &[plan::PortReport]) -> Scan {
    let mut result = Scan {
        source: None,
        boot_ports: [0u8; plan::MAX_DISKS],
        boot_count: 0,
    };
    let mut index = 0usize;
    while index < reports.len() {
        let report = reports[index];
        index += 1;
        if !report.present || report.sectors == 0 {
            continue;
        }
        let Some((volume, loader, kernel)) = probe(&report) else {
            continue;
        };
        if result.boot_count < plan::MAX_DISKS {
            result.boot_ports[result.boot_count] = report.port;
            result.boot_count += 1;
        }
        if result.source.is_none() {
            result.source = payload(&report, &volume, &loader, &kernel);
        }
    }
    result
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
    if !ahci::flush_port(target.port) {
        return Err("flush after write failed");
    }
    verify(target, &fat, source)
}

fn verify(
    target: &plan::DiskEntry,
    fat: &plan::FatPlan,
    source: &BootSource,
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
    Ok(())
}

fn install(source: &BootSource, target: &plan::DiskEntry) {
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
    match copy(source, target) {
        Ok(()) => kprintln!(
            "[installer] install    disk {}: PASS | remove the source medium and boot the target",
            target.index
        ),
        Err(error) => kprintln!("[installer] install    disk {}: FAIL ({})", target.index, error),
    }
}

/// Entry point for a shell command. It never writes before the typed word and
/// never writes to a disk that carries the running boot signature.
pub fn run() {
    kprintln!("[installer] run        one disk, one typed confirmation, no undo");
    let (reports, count) = reports();
    let scanned = scan(&reports[..count]);
    let (list, list_count) = plan::disk_list(&reports[..count], &scanned.boot_ports[..scanned.boot_count]);
    print_disks(&list, list_count);
    match &scanned.source {
        Some(source) => kprintln!(
            "[installer] source     port {} | BOOTX64.EFI {} bytes | KERNEL.ELF {} bytes",
            source.port,
            source.loader.len(),
            source.kernel.len()
        ),
        None => kprintln!(
            "[installer] source     no readable AngelOS ESP on an AHCI port; install is refused"
        ),
    }
    kprintln!("[installer] command    list | install <n>");

    let mut line = [0u8; LINE_BYTES];
    loop {
        serial::emit("installer> ", true, true);
        let len = read_line(&mut line);
        let text = &line[..len];
        if text.is_empty() || text == b"list" {
            print_disks(&list, list_count);
            continue;
        }
        if let Some(rest) = text.strip_prefix(b"install ") {
            let Some(index) = parse_index(rest) else {
                kprintln!("[installer] error      install expects a disk number");
                continue;
            };
            let target = match plan::pick(&list[..list_count], index) {
                Ok(target) => target,
                Err(plan::PickError::BootDisk) => {
                    kprintln!(
                        "[installer] error      disk {} carries the running AngelOS boot signature",
                        index
                    );
                    continue;
                }
                Err(plan::PickError::TooSmall { sectors, needed }) => {
                    kprintln!(
                        "[installer] error      disk {} has {} sectors; {} are needed",
                        index,
                        sectors,
                        needed
                    );
                    continue;
                }
                Err(plan::PickError::NoSuchDisk) | Err(plan::PickError::NotPresent) => {
                    kprintln!("[installer] error      disk {} is not in the list", index);
                    continue;
                }
            };
            let Some(source) = scanned.source.as_ref() else {
                kprintln!("[installer] error      no boot payload to copy");
                continue;
            };
            install(source, &target);
            continue;
        }
        kprintln!("[installer] error      unknown command");
    }
}
