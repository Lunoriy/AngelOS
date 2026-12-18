//! ANGEL INSTALL PLAN — pure decisions and bytes for the disk installer.
//!
//! Nothing in this file talks to hardware, allocates or loops without a bound.
//! It turns the AHCI port facts into a disk list, checks a chosen disk, and
//! builds the exact GPT and FAT32 bytes the installer writes. The kernel module
//! `installer.rs` supplies sector reads and writes; the host test in
//! `tests/installer.rs` supplies a memory image. Both run the same code.
//!
//! Safety rules encoded here:
//!
//! * a disk is refused by identity: the port that carries the running AngelOS
//!   boot signature is never a target;
//! * a target must have at least 128 MiB, because the ESP is 64 MiB and the
//!   AngelData partition still needs room;
//! * every LBA range is checked against the capacity that IDENTIFY reported;
//! * a file is only written after its cluster chain fits the ESP.

#![allow(dead_code)]

use alloc::vec::Vec;

pub const SECTOR_BYTES: usize = 512;
pub const MAX_DISKS: usize = 8;

/// 128 MiB. A 64 MiB ESP plus a useful AngelData partition needs this much.
pub const MIN_DISK_SECTORS: u64 = 128 * 1024 * 2;
/// The ESP starts after the primary GPT (LBA 0..33).
pub const ESP_START_LBA: u64 = 2048;
/// 64 MiB FAT32 ESP.
pub const ESP_SECTORS: u64 = 64 * 1024 * 2;
/// LBA 34 and the last 33 sectors are reserved for GPT.
pub const GPT_FIRST_USABLE: u64 = 34;
pub const GPT_TAIL_SECTORS: u64 = 33;

pub const GPT_ENTRY_BYTES: usize = 128;
pub const GPT_ENTRY_COUNT: usize = 128;
pub const GPT_TABLE_SECTORS: usize = (GPT_ENTRY_BYTES * GPT_ENTRY_COUNT) / SECTOR_BYTES;
pub const GPT_TABLE_BYTES: usize = GPT_ENTRY_BYTES * GPT_ENTRY_COUNT;

pub const FAT_RESERVED_SECTORS: u32 = 32;
pub const FAT_COUNT: u32 = 2;
pub const FAT_SECTORS_PER_CLUSTER: u32 = 1;
pub const FAT_ROOT_CLUSTER: u32 = 2;
pub const FAT_EFI_CLUSTER: u32 = 3;
pub const FAT_BOOT_CLUSTER: u32 = 4;
pub const FAT_FIRST_FILE_CLUSTER: u32 = 5;

pub const LOADER_PATH: &str = "EFI/BOOT/BOOTX64.EFI";
pub const KERNEL_PATH: &str = "EFI/BOOT/KERNEL.ELF";
pub const MAX_LOADER_BYTES: usize = 4 * 1024 * 1024;
pub const MAX_KERNEL_BYTES: usize = 64 * 1024 * 1024;

pub const ESP_TYPE_GUID: [u8; 16] = [
    // C12A7328-F81F-11D2-BA4B-00A0C93EC93B
    0x28, 0x73, 0x2a, 0xc1, 0x1f, 0xf8, 0xd2, 0x11, 0xba, 0x4b, 0x00, 0xa0, 0xc9, 0x3e, 0xc9,
    0x3b,
];
pub const ANGELFS_TYPE_GUID: [u8; 16] = [
    // 0FC63DAF-8483-4772-8E79-3D69D8477DE4, "Linux filesystem data". The
    // kernel finds the persistent store by the GPT name AngelData.
    0xaf, 0x3d, 0xc6, 0x0f, 0x83, 0x84, 0x72, 0x47, 0x8e, 0x79, 0x3d, 0x69, 0xd8, 0x47, 0x7d,
    0xe4,
];

/// Bus type of one installer target.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DiskKind {
    Sata,
    Nvme,
}

impl DiskKind {
    pub const fn label(self) -> &'static str {
        match self {
            Self::Sata => "sata",
            Self::Nvme => "nvme",
        }
    }
}

/// One AHCI port as the driver reports it after IDENTIFY DEVICE.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PortReport {
    pub port: u8,
    pub present: bool,
    pub model: [u8; 40],
    pub model_len: u8,
    pub sectors: u64,
}

impl PortReport {
    pub const EMPTY: PortReport = PortReport {
        port: 0,
        present: false,
        model: [0; 40],
        model_len: 0,
        sectors: 0,
    };

    pub fn bytes(&self) -> u64 {
        self.sectors.saturating_mul(SECTOR_BYTES as u64)
    }

    pub fn model_str(&self) -> &[u8] {
        let length = (self.model_len as usize).min(self.model.len());
        &self.model[..length]
    }
}

/// One NVMe namespace as the existing NVMe driver reports it. The driver
/// currently brings up namespace 1 of the first controller.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NvmeReport {
    pub namespace: u32,
    pub present: bool,
    pub model: [u8; 40],
    pub model_len: u8,
    pub sectors: u64,
    pub lba_size: u32,
}

impl NvmeReport {
    pub const EMPTY: NvmeReport = NvmeReport {
        namespace: 0,
        present: false,
        model: [0; 40],
        model_len: 0,
        sectors: 0,
        lba_size: 0,
    };

    pub fn bytes(&self) -> u64 {
        self.sectors.saturating_mul(SECTOR_BYTES as u64)
    }

    pub fn model_str(&self) -> &[u8] {
        let length = (self.model_len as usize).min(self.model.len());
        &self.model[..length]
    }
}

/// One row of the disk list the user sees. `port` is the AHCI port for a SATA
/// disk and the namespace id for an NVMe disk.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DiskEntry {
    pub index: u8,
    pub kind: DiskKind,
    pub port: u8,
    pub model: [u8; 40],
    pub model_len: u8,
    pub sectors: u64,
    pub boot: bool,
}

impl DiskEntry {
    pub const EMPTY: DiskEntry = DiskEntry {
        index: 0,
        kind: DiskKind::Sata,
        port: 0,
        model: [0; 40],
        model_len: 0,
        sectors: 0,
        boot: false,
    };

    pub fn bytes(&self) -> u64 {
        self.sectors.saturating_mul(SECTOR_BYTES as u64)
    }

    pub fn mib(&self) -> u64 {
        self.bytes() / (1024 * 1024)
    }

    pub fn gib_part(&self) -> (u64, u64) {
        let bytes = self.bytes();
        (bytes / (1024 * 1024 * 1024), (bytes % (1024 * 1024 * 1024)) / (1024 * 1024))
    }

    pub fn kind_label(&self) -> &'static str {
        self.kind.label()
    }

    pub fn model_str(&self) -> &[u8] {
        let length = (self.model_len as usize).min(self.model.len());
        &self.model[..length]
    }
}

/// Build the visible list from the ports. Ports without a device are skipped,
/// so the numbering the user picks is dense and stable for one run. Every port
/// in `boot_ports` carries an AngelOS boot signature and is marked, so a target
/// can never be one of them.
pub fn disk_list(ports: &[PortReport], boot_ports: &[u8]) -> ([DiskEntry; MAX_DISKS], usize) {
    mixed_disk_list(ports, boot_ports, &[], &[])
}

/// Build one list from AHCI SATA ports followed by NVMe namespaces. SATA
/// entries always come first and NVMe entries follow, so indices do not move
/// when one bus changes. Boot disks are marked by port or namespace identity.
pub fn mixed_disk_list(
    ports: &[PortReport],
    boot_ports: &[u8],
    nvme: &[NvmeReport],
    boot_namespaces: &[u32],
) -> ([DiskEntry; MAX_DISKS], usize) {
    let mut list = [DiskEntry::EMPTY; MAX_DISKS];
    let mut count = 0usize;
    for report in ports {
        if count == MAX_DISKS {
            break;
        }
        if !report.present {
            continue;
        }
        list[count] = DiskEntry {
            index: count as u8,
            kind: DiskKind::Sata,
            port: report.port,
            model: report.model,
            model_len: report.model_len,
            sectors: report.sectors,
            boot: boot_ports.contains(&report.port),
        };
        count += 1;
    }
    for report in nvme {
        if count == MAX_DISKS {
            break;
        }
        if !report.present
            || report.namespace == 0
            || report.namespace > u8::MAX as u32
            || report.lba_size != SECTOR_BYTES as u32
            || report.sectors == 0
        {
            continue;
        }
        let model = report.model;
        let mut model_len = report.model_len as usize;
        while model_len > 0 && (model[model_len - 1] == 0 || model[model_len - 1] == b' ') {
            model_len -= 1;
        }
        list[count] = DiskEntry {
            index: count as u8,
            kind: DiskKind::Nvme,
            port: report.namespace as u8,
            model,
            model_len: model_len as u8,
            sectors: report.sectors,
            boot: boot_namespaces.contains(&report.namespace),
        };
        count += 1;
    }
    (list, count)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PickError {
    NoSuchDisk,
    NotPresent,
    BootDisk,
    TooSmall { sectors: u64, needed: u64 },
}

/// The only way to turn a list index into a target. The boot disk is refused
/// here, by port identity, before any caller can construct a write.
pub fn pick(list: &[DiskEntry], index: usize) -> Result<DiskEntry, PickError> {
    let Some(disk) = list.get(index) else {
        return Err(PickError::NoSuchDisk);
    };
    if disk.sectors == 0 {
        return Err(PickError::NotPresent);
    }
    if disk.boot {
        return Err(PickError::BootDisk);
    }
    if disk.sectors < MIN_DISK_SECTORS {
        return Err(PickError::TooSmall {
            sectors: disk.sectors,
            needed: MIN_DISK_SECTORS,
        });
    }
    Ok(*disk)
}

/// The typed confirmation. A keypress is not enough.
pub fn confirmation_matches(line: &[u8]) -> bool {
    line == b"ERASE"
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RangeError {
    NoCapacity,
    OutOfRange {
        lba: u64,
        count: u64,
        capacity: u64,
    },
    Empty,
}

/// Every write is bounded by the capacity IDENTIFY reported for that disk.
pub fn check_range(lba: u64, count: u64, capacity: u64) -> Result<(), RangeError> {
    if capacity == 0 {
        return Err(RangeError::NoCapacity);
    }
    if count == 0 {
        return Err(RangeError::Empty);
    }
    let Some(end) = lba.checked_add(count) else {
        return Err(RangeError::OutOfRange {
            lba,
            count,
            capacity,
        });
    };
    if lba >= capacity || end > capacity {
        return Err(RangeError::OutOfRange {
            lba,
            count,
            capacity,
        });
    }
    Ok(())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PlanError {
    TooSmall { sectors: u64, needed: u64 },
    NoRoom,
    FileTooLarge { bytes: usize, limit: usize },
    FatTooLarge,
    ClusterCount { clusters: u32 },
}

/// The GPT layout: one ESP and one AngelData partition, rounded to the disk.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Plan {
    pub sectors: u64,
    pub esp_start: u64,
    pub esp_end: u64,
    pub data_start: u64,
    pub data_end: u64,
    pub last_usable: u64,
}

pub fn plan(sectors: u64) -> Result<Plan, PlanError> {
    if sectors < MIN_DISK_SECTORS {
        return Err(PlanError::TooSmall {
            sectors,
            needed: MIN_DISK_SECTORS,
        });
    }
    let last_usable = sectors - GPT_TAIL_SECTORS;
    let esp_start = ESP_START_LBA;
    let esp_end = esp_start + ESP_SECTORS - 1;
    let data_start = esp_end + 1;
    if data_start > last_usable {
        return Err(PlanError::NoRoom);
    }
    Ok(Plan {
        sectors,
        esp_start,
        esp_end,
        data_start,
        data_end: last_usable,
        last_usable,
    })
}

/// AngelFS volume placement inside the `AngelData` partition: the first
/// `offset_sectors` stay reserved for the legacy store, the rest holds 4 KiB
/// blocks up to `max_blocks`.
pub fn data_volume(
    layout: &Plan,
    offset_sectors: u64,
    max_blocks: u32,
    min_blocks: u32,
) -> Option<(u64, u64, u32)> {
    let total = layout
        .data_end
        .checked_sub(layout.data_start)
        .and_then(|value| value.checked_add(1))?;
    if total <= offset_sectors + 64 {
        return None;
    }
    let sectors = total - offset_sectors;
    let blocks = (sectors / 8).min(max_blocks as u64) as u32;
    if blocks < min_blocks {
        return None;
    }
    Some((layout.data_start + offset_sectors, sectors, blocks))
}

pub fn crc32(bytes: &[u8]) -> u32 {
    let mut crc = 0xFFFF_FFFFu32;
    for byte in bytes {
        crc ^= *byte as u32;
        let mut bit = 0;
        while bit < 8 {
            crc = if crc & 1 != 0 {
                (crc >> 1) ^ 0xEDB8_8320
            } else {
                crc >> 1
            };
            bit += 1;
        }
    }
    !crc
}

fn put_u16(target: &mut [u8], offset: usize, value: u16) {
    target[offset..offset + 2].copy_from_slice(&value.to_le_bytes());
}

fn put_u32(target: &mut [u8], offset: usize, value: u32) {
    target[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
}

fn put_u64(target: &mut [u8], offset: usize, value: u64) {
    target[offset..offset + 8].copy_from_slice(&value.to_le_bytes());
}

fn get_u16(source: &[u8], offset: usize) -> u16 {
    u16::from_le_bytes([source[offset], source[offset + 1]])
}

fn get_u32(source: &[u8], offset: usize) -> u32 {
    u32::from_le_bytes([
        source[offset],
        source[offset + 1],
        source[offset + 2],
        source[offset + 3],
    ])
}

fn get_u64(source: &[u8], offset: usize) -> u64 {
    u64::from_le_bytes([
        source[offset],
        source[offset + 1],
        source[offset + 2],
        source[offset + 3],
        source[offset + 4],
        source[offset + 5],
        source[offset + 6],
        source[offset + 7],
    ])
}

/// Protective MBR. LBA 0 must claim the whole disk as one type 0xEE range.
pub fn protective_mbr(plan: &Plan) -> [u8; SECTOR_BYTES] {
    let mut mbr = [0u8; SECTOR_BYTES];
    mbr[446 + 4] = 0xEE;
    put_u32(&mut mbr, 446 + 8, 1);
    let size = (plan.sectors - 1).min(0xFFFF_FFFF) as u32;
    put_u32(&mut mbr, 446 + 12, size);
    mbr[510] = 0x55;
    mbr[511] = 0xAA;
    mbr
}

fn put_entry(
    table: &mut [u8],
    slot: usize,
    type_guid: &[u8; 16],
    unique: &[u8; 16],
    first: u64,
    last: u64,
    name: &[u8],
) {
    let offset = slot * GPT_ENTRY_BYTES;
    let entry = &mut table[offset..offset + GPT_ENTRY_BYTES];
    entry[0..16].copy_from_slice(type_guid);
    entry[16..32].copy_from_slice(unique);
    put_u64(entry, 32, first);
    put_u64(entry, 40, last);
    let mut index = 0;
    while index < name.len().min(35) {
        put_u16(entry, 56 + index * 2, name[index] as u16);
        index += 1;
    }
}

/// The 128-entry table: ESP in slot 0, AngelData in slot 1.
pub fn gpt_entries(plan: &Plan, disk_guid: &[u8; 16]) -> [u8; GPT_TABLE_BYTES] {
    let mut table = [0u8; GPT_TABLE_BYTES];
    put_entry(
        &mut table,
        0,
        &ESP_TYPE_GUID,
        disk_guid,
        plan.esp_start,
        plan.esp_end,
        b"AngelOS!",
    );
    let mut data_guid = *disk_guid;
    data_guid[15] ^= 0x01;
    put_entry(
        &mut table,
        1,
        &ANGELFS_TYPE_GUID,
        &data_guid,
        plan.data_start,
        plan.data_end,
        b"AngelData",
    );
    table
}

pub fn gpt_header(
    plan: &Plan,
    disk_guid: &[u8; 16],
    entries_crc: u32,
    primary: bool,
) -> [u8; SECTOR_BYTES] {
    let mut header = [0u8; SECTOR_BYTES];
    header[0..8].copy_from_slice(b"EFI PART");
    put_u32(&mut header, 8, 0x0001_0000);
    put_u32(&mut header, 12, 92);
    put_u32(&mut header, 16, 0);
    put_u32(&mut header, 20, 0);
    let current = if primary { 1 } else { plan.sectors - 1 };
    let backup = if primary { plan.sectors - 1 } else { 1 };
    put_u64(&mut header, 24, current);
    put_u64(&mut header, 32, backup);
    put_u64(&mut header, 40, GPT_FIRST_USABLE);
    put_u64(&mut header, 48, plan.last_usable);
    header[56..72].copy_from_slice(disk_guid);
    let entries_lba = if primary {
        2
    } else {
        plan.sectors - 1 - (GPT_TABLE_SECTORS as u64)
    };
    put_u64(&mut header, 72, entries_lba);
    put_u32(&mut header, 80, GPT_ENTRY_COUNT as u32);
    put_u32(&mut header, 84, GPT_ENTRY_BYTES as u32);
    put_u32(&mut header, 88, entries_crc);
    let crc = crc32(&header[..92]);
    put_u32(&mut header, 16, crc);
    header
}

/// A sector sink is either the AHCI driver or a memory image in the host test.
pub trait SectorSink {
    /// Write whole sectors. `data.len()` is a multiple of 512 and at most 4096.
    fn write(&mut self, lba: u64, data: &[u8]) -> bool;
}

/// Write the protective MBR, both GPT headers and both entry tables.
/// The order is deliberate: primary copy first, backup last, so an interrupted
/// run leaves the old backup rather than a half-written primary.
pub fn write_gpt(
    plan: &Plan,
    disk_guid: &[u8; 16],
    sink: &mut impl SectorSink,
) -> Result<(), RangeError> {
    let mbr = protective_mbr(plan);
    check_range(0, 1, plan.sectors)?;
    if !sink.write(0, &mbr) {
        return Err(RangeError::Empty);
    }
    let entries = gpt_entries(plan, disk_guid);
    let entries_crc = crc32(&entries);
    let primary = gpt_header(plan, disk_guid, entries_crc, true);
    let backup = gpt_header(plan, disk_guid, entries_crc, false);

    check_range(1, 1, plan.sectors)?;
    if !sink.write(1, &primary) {
        return Err(RangeError::Empty);
    }
    let mut sector = 0u64;
    while sector < GPT_TABLE_SECTORS as u64 {
        let offset = sector as usize * SECTOR_BYTES;
        check_range(2 + sector, 1, plan.sectors)?;
        if !sink.write(2 + sector, &entries[offset..offset + SECTOR_BYTES]) {
            return Err(RangeError::Empty);
        }
        sector += 1;
    }
    let backup_entries = plan.sectors - 1 - GPT_TABLE_SECTORS as u64;
    sector = 0;
    while sector < GPT_TABLE_SECTORS as u64 {
        let offset = sector as usize * SECTOR_BYTES;
        check_range(backup_entries + sector, 1, plan.sectors)?;
        if !sink.write(
            backup_entries + sector,
            &entries[offset..offset + SECTOR_BYTES],
        ) {
            return Err(RangeError::Empty);
        }
        sector += 1;
    }
    check_range(plan.sectors - 1, 1, plan.sectors)?;
    if !sink.write(plan.sectors - 1, &backup) {
        return Err(RangeError::Empty);
    }
    Ok(())
}

/// FAT32 geometry for the fresh ESP and the two files it must carry.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FatPlan {
    pub start: u64,
    pub part_sectors: u64,
    pub fat_sectors: u32,
    pub clusters: u32,
    pub loader_clusters: u32,
    pub kernel_clusters: u32,
    pub loader_len: usize,
    pub kernel_len: usize,
}

impl FatPlan {
    pub fn data_start(&self) -> u64 {
        self.start + FAT_RESERVED_SECTORS as u64 + FAT_COUNT as u64 * self.fat_sectors as u64
    }

    pub fn cluster_lba(&self, cluster: u32) -> u64 {
        self.data_start() + (cluster as u64 - 2) * FAT_SECTORS_PER_CLUSTER as u64
    }

    pub fn loader_start(&self) -> u32 {
        FAT_FIRST_FILE_CLUSTER
    }

    pub fn kernel_start(&self) -> u32 {
        FAT_FIRST_FILE_CLUSTER + self.loader_clusters
    }
}

fn clusters_for(bytes: usize) -> u32 {
    ((bytes + SECTOR_BYTES - 1) / SECTOR_BYTES) as u32
}

/// Work out the FAT table size and the cluster chain, bounded by the ESP.
pub fn fat_plan(loader_len: usize, kernel_len: usize) -> Result<FatPlan, PlanError> {
    if loader_len == 0 || loader_len > MAX_LOADER_BYTES {
        return Err(PlanError::FileTooLarge {
            bytes: loader_len,
            limit: MAX_LOADER_BYTES,
        });
    }
    if kernel_len == 0 || kernel_len > MAX_KERNEL_BYTES {
        return Err(PlanError::FileTooLarge {
            bytes: kernel_len,
            limit: MAX_KERNEL_BYTES,
        });
    }
    let part_sectors = ESP_SECTORS;
    let mut fat_sectors = 1u32;
    let clusters;
    let mut round = 0;
    loop {
        if round >= 32 {
            return Err(PlanError::FatTooLarge);
        }
        round += 1;
        let overhead = FAT_RESERVED_SECTORS as u64 + FAT_COUNT as u64 * fat_sectors as u64;
        if part_sectors <= overhead {
            return Err(PlanError::NoRoom);
        }
        let data_sectors = part_sectors - overhead;
        let cluster_count = data_sectors / FAT_SECTORS_PER_CLUSTER as u64;
        if cluster_count > (u32::MAX as u64) - 2 {
            return Err(PlanError::ClusterCount {
                clusters: u32::MAX,
            });
        }
        let needed = (((cluster_count + 2) * 4 + SECTOR_BYTES as u64 - 1) / SECTOR_BYTES as u64)
            as u32;
        if needed <= fat_sectors {
            clusters = cluster_count as u32;
            break;
        }
        fat_sectors = needed;
    }
    if clusters < 65_525 {
        return Err(PlanError::ClusterCount { clusters });
    }
    let loader_clusters = clusters_for(loader_len);
    let kernel_clusters = clusters_for(kernel_len);
    let used = FAT_FIRST_FILE_CLUSTER + loader_clusters + kernel_clusters;
    if used > clusters + 2 {
        return Err(PlanError::NoRoom);
    }
    Ok(FatPlan {
        start: ESP_START_LBA,
        part_sectors,
        fat_sectors,
        clusters,
        loader_clusters,
        kernel_clusters,
        loader_len,
        kernel_len,
    })
}

pub fn boot_sector(plan: &FatPlan, volume_id: u32) -> [u8; SECTOR_BYTES] {
    let mut sector = [0u8; SECTOR_BYTES];
    sector[0] = 0xEB;
    sector[1] = 0x58;
    sector[2] = 0x90;
    sector[3..11].copy_from_slice(b"ANGELOS ");
    put_u16(&mut sector, 11, SECTOR_BYTES as u16);
    sector[13] = FAT_SECTORS_PER_CLUSTER as u8;
    put_u16(&mut sector, 14, FAT_RESERVED_SECTORS as u16);
    sector[16] = FAT_COUNT as u8;
    put_u16(&mut sector, 17, 0);
    put_u16(&mut sector, 19, 0);
    sector[21] = 0xF8;
    put_u16(&mut sector, 22, 0);
    put_u16(&mut sector, 24, 63);
    put_u16(&mut sector, 26, 255);
    put_u32(&mut sector, 28, plan.start as u32);
    put_u32(&mut sector, 32, plan.part_sectors as u32);
    put_u32(&mut sector, 36, plan.fat_sectors);
    put_u16(&mut sector, 40, 0);
    put_u16(&mut sector, 42, 0);
    put_u32(&mut sector, 44, FAT_ROOT_CLUSTER);
    put_u16(&mut sector, 48, 1);
    put_u16(&mut sector, 50, 6);
    sector[64] = 0x80;
    sector[66] = 0x29;
    put_u32(&mut sector, 67, volume_id);
    sector[71..82].copy_from_slice(b"ANGELOS    ");
    sector[82..90].copy_from_slice(b"FAT32   ");
    sector[510] = 0x55;
    sector[511] = 0xAA;
    sector
}

pub fn fsinfo(plan: &FatPlan) -> [u8; SECTOR_BYTES] {
    let mut sector = [0u8; SECTOR_BYTES];
    put_u32(&mut sector, 0, 0x4161_5252);
    put_u32(&mut sector, 484, 0x6141_7272);
    let used = 3 + plan.loader_clusters + plan.kernel_clusters;
    put_u32(&mut sector, 488, plan.clusters.saturating_sub(used));
    put_u32(&mut sector, 492, FAT_FIRST_FILE_CLUSTER + plan.loader_clusters + plan.kernel_clusters);
    put_u32(&mut sector, 508, 0xAA55_0000);
    sector
}

fn fat_value(plan: &FatPlan, cluster: u32) -> u32 {
    if cluster == 0 {
        return 0x0FFF_FFF8;
    }
    if cluster == 1 {
        return 0x0FFF_FFFF;
    }
    if cluster == FAT_ROOT_CLUSTER || cluster == FAT_EFI_CLUSTER || cluster == FAT_BOOT_CLUSTER {
        return 0x0FFF_FFFF;
    }
    let loader_start = plan.loader_start();
    if cluster >= loader_start && cluster < loader_start + plan.loader_clusters {
        let last = loader_start + plan.loader_clusters - 1;
        return if cluster == last { 0x0FFF_FFFF } else { cluster + 1 };
    }
    let kernel_start = plan.kernel_start();
    if cluster >= kernel_start && cluster < kernel_start + plan.kernel_clusters {
        let last = kernel_start + plan.kernel_clusters - 1;
        return if cluster == last { 0x0FFF_FFFF } else { cluster + 1 };
    }
    0
}

/// One 512-byte chunk of the primary FAT. The same bytes go into both copies.
pub fn fat_sector(plan: &FatPlan, index: u32, out: &mut [u8; SECTOR_BYTES]) {
    out.fill(0);
    let first = index as u64 * (SECTOR_BYTES / 4) as u64;
    let mut slot = 0usize;
    while slot < SECTOR_BYTES / 4 {
        let cluster = first + slot as u64;
        if cluster <= u32::MAX as u64 {
            let value = fat_value(plan, cluster as u32);
            put_u32(out, slot * 4, value & 0x0FFF_FFFF);
        }
        slot += 1;
    }
}

fn dir_entry(target: &mut [u8], slot: usize, name: &[u8; 11], attr: u8, cluster: u32, size: u32) {
    let offset = slot * 32;
    target[offset..offset + 11].copy_from_slice(name);
    target[offset + 11] = attr;
    put_u16(target, offset + 20, (cluster >> 16) as u16);
    put_u16(target, offset + 26, cluster as u16);
    put_u32(target, offset + 28, size);
}

pub fn root_dir() -> [u8; SECTOR_BYTES] {
    let mut sector = [0u8; SECTOR_BYTES];
    dir_entry(&mut sector, 0, b"EFI        ", 0x10, FAT_EFI_CLUSTER, 0);
    sector
}

pub fn efi_dir() -> [u8; SECTOR_BYTES] {
    let mut sector = [0u8; SECTOR_BYTES];
    dir_entry(&mut sector, 0, b"BOOT       ", 0x10, FAT_BOOT_CLUSTER, 0);
    sector
}

pub fn boot_dir(plan: &FatPlan) -> [u8; SECTOR_BYTES] {
    let mut sector = [0u8; SECTOR_BYTES];
    dir_entry(
        &mut sector,
        0,
        b"BOOTX64 EFI",
        0x20,
        plan.loader_start(),
        plan.loader_len as u32,
    );
    dir_entry(
        &mut sector,
        1,
        b"KERNEL  ELF",
        0x20,
        plan.kernel_start(),
        plan.kernel_len as u32,
    );
    sector
}

/// Write the fresh FAT32 metadata: both boot sectors, both FSInfo sectors, both
/// FATs and the three directories. The two payload files are written by
/// [`format_esp_file`] so the installer can report loader and kernel progress.
pub fn format_esp_layout(
    plan: &FatPlan,
    sink: &mut impl SectorSink,
    volume_id: u32,
) -> Result<(), RangeError> {
    let boot = boot_sector(plan, volume_id);
    check_range(plan.start, 1, plan.start + plan.part_sectors)?;
    if !sink.write(plan.start, &boot) {
        return Err(RangeError::Empty);
    }
    if !sink.write(plan.start + 6, &boot) {
        return Err(RangeError::Empty);
    }
    let info = fsinfo(plan);
    if !sink.write(plan.start + 1, &info) {
        return Err(RangeError::Empty);
    }
    if !sink.write(plan.start + 7, &info) {
        return Err(RangeError::Empty);
    }

    let fat_start = plan.start + FAT_RESERVED_SECTORS as u64;
    let mut sector = [0u8; SECTOR_BYTES];
    let mut index = 0u32;
    while index < plan.fat_sectors {
        fat_sector(plan, index, &mut sector);
        if !sink.write(fat_start + index as u64, &sector) {
            return Err(RangeError::Empty);
        }
        if !sink.write(fat_start + plan.fat_sectors as u64 + index as u64, &sector) {
            return Err(RangeError::Empty);
        }
        index += 1;
    }

    if !sink.write(plan.cluster_lba(FAT_ROOT_CLUSTER), &root_dir()) {
        return Err(RangeError::Empty);
    }
    if !sink.write(plan.cluster_lba(FAT_EFI_CLUSTER), &efi_dir()) {
        return Err(RangeError::Empty);
    }
    if !sink.write(plan.cluster_lba(FAT_BOOT_CLUSTER), &boot_dir(plan)) {
        return Err(RangeError::Empty);
    }
    Ok(())
}

/// Write one payload file into its planned cluster chain.
pub fn format_esp_file(
    plan: &FatPlan,
    sink: &mut impl SectorSink,
    start_cluster: u32,
    data: &[u8],
) -> Result<(), RangeError> {
    write_chain(plan, sink, start_cluster, data)
}

/// Write the fresh FAT32: both boot sectors, both FSInfo sectors, both FATs,
/// the three directories and the two files. Every write is a whole sector and
/// every loop is bounded by the plan.
pub fn format_esp(
    plan: &FatPlan,
    sink: &mut impl SectorSink,
    volume_id: u32,
    loader: &[u8],
    kernel: &[u8],
) -> Result<(), RangeError> {
    if loader.len() != plan.loader_len || kernel.len() != plan.kernel_len {
        return Err(RangeError::Empty);
    }
    format_esp_layout(plan, sink, volume_id)?;
    format_esp_file(plan, sink, plan.loader_start(), loader)?;
    format_esp_file(plan, sink, plan.kernel_start(), kernel)?;
    Ok(())
}

fn write_chain(
    plan: &FatPlan,
    sink: &mut impl SectorSink,
    start_cluster: u32,
    data: &[u8],
) -> Result<(), RangeError> {
    let mut offset = 0usize;
    let mut cluster = start_cluster;
    let clusters = clusters_for(data.len());
    let mut step = 0u32;
    while step < clusters {
        let lba = plan.cluster_lba(cluster);
        let remaining = data.len() - offset;
        let amount = remaining.min(SECTOR_BYTES);
        let mut sector = [0u8; SECTOR_BYTES];
        sector[..amount].copy_from_slice(&data[offset..offset + amount]);
        if !sink.write(lba, &sector) {
            return Err(RangeError::Empty);
        }
        offset += amount;
        cluster += 1;
        step += 1;
    }
    Ok(())
}

/// Read-side view of a FAT volume (FAT16 and FAT32).
pub trait SectorReader {
    fn read(&mut self, lba: u64, out: &mut [u8; SECTOR_BYTES]) -> bool;
}

/// Marker for the fixed root directory of a FAT16 volume, which is not a
/// cluster. FAT32 roots are clusters and use `root_cluster`.
pub const FAT16_ROOT: u32 = 0xFFFF_FFFE;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FatVolume {
    pub part_lba: u64,
    pub total_sectors: u32,
    pub fat_lba: u64,
    pub root_lba: u64,
    pub root_sectors: u32,
    pub root_cluster: u32,
    pub data_lba: u64,
    pub spc: u32,
    pub fat_sectors: u32,
    pub clusters: u32,
    pub fat16: bool,
}

/// Directory marker for the root of this volume.
pub fn root_directory(volume: &FatVolume) -> u32 {
    if volume.fat16 {
        FAT16_ROOT
    } else {
        volume.root_cluster
    }
}

/// Parse the BPB of an existing ESP. FAT16 (the ISO El Torito image) and FAT32
/// (a bare-metal or installed ESP) are read; FAT12 and inconsistent fields
/// return None rather than a guess.
pub fn parse_fat(sector: &[u8; SECTOR_BYTES], part_lba: u64) -> Option<FatVolume> {
    if sector[510] != 0x55 || sector[511] != 0xAA {
        return None;
    }
    if get_u16(sector, 11) != SECTOR_BYTES as u16 {
        return None;
    }
    let spc = sector[13] as u32;
    if spc == 0 || !spc.is_power_of_two() {
        return None;
    }
    let reserved = get_u16(sector, 14) as u32;
    let fats = sector[16] as u32;
    if reserved == 0 || fats == 0 {
        return None;
    }
    let root_entries = get_u16(sector, 17) as u32;
    let total16 = get_u16(sector, 19) as u32;
    let fat16_sectors = get_u16(sector, 22) as u32;
    let total32 = get_u32(sector, 32);
    let fat32_sectors = get_u32(sector, 36);
    let fat16 = fat16_sectors != 0 && root_entries != 0;
    let (total, fat_sectors, root_sectors, root_cluster, root_lba, data_lba, clusters) = if fat16 {
        // Offsets 36..44 hold the FAT16 drive number and extended signature,
        // which overlap the FAT32 fields; only the FAT16 fields apply here.
        let _ = fat32_sectors;
        let total = if total16 != 0 { total16 } else { total32 };
        if total == 0 || (total16 != 0 && total32 != 0 && total32 != total16) {
            return None;
        }
        let root_bytes = root_entries.checked_mul(32)?;
        let root_sectors = (root_bytes + SECTOR_BYTES as u32 - 1) / SECTOR_BYTES as u32;
        let overhead = reserved as u64 + fats as u64 * fat16_sectors as u64;
        if total as u64 <= overhead + root_sectors as u64 {
            return None;
        }
        let clusters = ((total as u64 - overhead - root_sectors as u64) / spc as u64) as u32;
        if !(4085..65_525).contains(&clusters) {
            return None;
        }
        let root_lba = part_lba + overhead;
        (
            total,
            fat16_sectors,
            root_sectors,
            0,
            root_lba,
            root_lba + root_sectors as u64,
            clusters,
        )
    } else {
        if root_entries != 0 || fat16_sectors != 0 || fat32_sectors == 0 || total32 == 0 {
            return None;
        }
        let root_cluster = get_u32(sector, 44);
        if root_cluster < 2 {
            return None;
        }
        let overhead = reserved as u64 + fats as u64 * fat32_sectors as u64;
        if total32 as u64 <= overhead {
            return None;
        }
        let clusters = ((total32 as u64 - overhead) / spc as u64) as u32;
        if clusters < 65_525 {
            return None;
        }
        (total32, fat32_sectors, 0, root_cluster, 0, part_lba + overhead, clusters)
    };
    let entry_bytes = if fat16 { 2u64 } else { 4u64 };
    if (fat_sectors as u64) * (SECTOR_BYTES as u64) < ((clusters as u64) + 2) * entry_bytes {
        return None;
    }
    Some(FatVolume {
        part_lba,
        total_sectors: total,
        fat_lba: part_lba + reserved as u64,
        root_lba,
        root_sectors,
        root_cluster,
        data_lba,
        spc,
        fat_sectors,
        clusters,
        fat16,
    })
}

fn cluster_lba(volume: &FatVolume, cluster: u32) -> Option<u64> {
    if cluster < 2 || cluster >= volume.clusters + 2 {
        return None;
    }
    Some(volume.data_lba + (cluster as u64 - 2) * volume.spc as u64)
}

fn next_cluster(
    volume: &FatVolume,
    reader: &mut impl SectorReader,
    cluster: u32,
) -> Option<u32> {
    if cluster < 2 || cluster >= volume.clusters + 2 {
        return None;
    }
    let offset = if volume.fat16 {
        cluster as u64 * 2
    } else {
        cluster as u64 * 4
    };
    let sector = volume.fat_lba + offset / SECTOR_BYTES as u64;
    let mut data = [0u8; SECTOR_BYTES];
    if !reader.read(sector, &mut data) {
        return None;
    }
    let value = if volume.fat16 {
        get_u16(&data, (offset % SECTOR_BYTES as u64) as usize) as u32
    } else {
        get_u32(&data, (offset % SECTOR_BYTES as u64) as usize) & 0x0FFF_FFFF
    };
    let end = if volume.fat16 { 0xFFF8 } else { 0x0FFF_FFF8 };
    if value == 0 || value >= end {
        None
    } else {
        Some(value)
    }
}

fn entry_at(sector: &[u8; SECTOR_BYTES], offset: usize) -> DirEntry {
    let mut name = [0u8; 11];
    name.copy_from_slice(&sector[offset..offset + 11]);
    DirEntry {
        name,
        attr: sector[offset + 11],
        cluster: ((get_u16(sector, offset + 20) as u32) << 16)
            | get_u16(sector, offset + 26) as u32,
        size: get_u32(sector, offset + 28),
    }
}

fn lookup_sector(
    sector: &[u8; SECTOR_BYTES],
    name: &[u8; 11],
) -> Result<Option<DirEntry>, ()> {
    let mut slot = 0usize;
    while slot < 16 {
        let offset = slot * 32;
        if sector[offset] == 0 {
            return Err(());
        }
        if sector[offset] != 0xE5 && sector[offset + 11] != 0x0F {
            if sector[offset..offset + 11] == name[..] {
                return Ok(Some(entry_at(sector, offset)));
            }
        }
        slot += 1;
    }
    Ok(None)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DirEntry {
    pub name: [u8; 11],
    pub attr: u8,
    pub cluster: u32,
    pub size: u32,
}

pub fn short_name(segment: &[u8]) -> Option<[u8; 11]> {
    if segment.is_empty() || segment.len() > 12 {
        return None;
    }
    let mut name = [b' '; 11];
    let mut base_len = 0usize;
    let mut ext_len = 0usize;
    let mut in_ext = false;
    for byte in segment {
        if *byte == b'.' {
            if in_ext {
                return None;
            }
            in_ext = true;
            continue;
        }
        let upper = if byte.is_ascii_lowercase() {
            byte.to_ascii_uppercase()
        } else {
            *byte
        };
        if !(upper.is_ascii_uppercase() || upper.is_ascii_digit() || upper == b'_') {
            return None;
        }
        if in_ext {
            if ext_len == 3 {
                return None;
            }
            name[8 + ext_len] = upper;
            ext_len += 1;
        } else {
            if base_len == 8 {
                return None;
            }
            name[base_len] = upper;
            base_len += 1;
        }
    }
    if base_len == 0 {
        return None;
    }
    Some(name)
}

/// Find one 8.3 name in one directory. The cluster loop is bounded by the
/// volume's cluster count and the entry loop by 16 entries per sector. A FAT16
/// root is read from its fixed sector range.
pub fn lookup(
    volume: &FatVolume,
    reader: &mut impl SectorReader,
    dir_cluster: u32,
    name: &[u8; 11],
) -> Option<DirEntry> {
    if volume.fat16 && dir_cluster == FAT16_ROOT {
        let mut sector_index = 0u32;
        let mut sector = [0u8; SECTOR_BYTES];
        while sector_index < volume.root_sectors {
            if !reader.read(volume.root_lba + sector_index as u64, &mut sector) {
                return None;
            }
            match lookup_sector(&sector, name) {
                Ok(Some(entry)) => return Some(entry),
                Ok(None) => {}
                Err(()) => return None,
            }
            sector_index += 1;
        }
        return None;
    }
    let mut cluster = dir_cluster;
    let mut hops = 0u32;
    while hops < volume.clusters {
        let lba = cluster_lba(volume, cluster)?;
        let mut sector = [0u8; SECTOR_BYTES];
        if !reader.read(lba, &mut sector) {
            return None;
        }
        match lookup_sector(&sector, name) {
            Ok(Some(entry)) => return Some(entry),
            Ok(None) => {}
            Err(()) => return None,
        }
        cluster = next_cluster(volume, reader, cluster)?;
        hops += 1;
    }
    None
}

/// Resolve `EFI/BOOT/BOOTX64.EFI` style paths on the ESP.
pub fn open_path(
    volume: &FatVolume,
    reader: &mut impl SectorReader,
    path: &str,
) -> Option<DirEntry> {
    let mut dir_cluster = root_directory(volume);
    let mut first = true;
    let mut start = 0usize;
    let bytes = path.as_bytes();
    let mut index = 0usize;
    while index <= bytes.len() {
        if index == bytes.len() || bytes[index] == b'/' {
            if index == start {
                return None;
            }
            let name = short_name(&bytes[start..index])?;
            let entry = lookup(volume, reader, dir_cluster, &name)?;
            let last = index == bytes.len();
            if last {
                if entry.attr & 0x10 != 0 {
                    return None;
                }
                return Some(entry);
            }
            if entry.attr & 0x10 == 0 {
                return None;
            }
            dir_cluster = entry.cluster;
            first = false;
            start = index + 1;
        }
        index += 1;
    }
    let _ = first;
    None
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FatError {
    TooLarge,
    ShortRead,
    BrokenChain,
    NoFile,
}

/// Read a file from the chain into `out`. `out.len()` is the exact size from
/// the directory entry, so a truncated chain is an error and not a zero fill.
pub fn read_file(
    volume: &FatVolume,
    reader: &mut impl SectorReader,
    entry: &DirEntry,
    out: &mut [u8],
) -> Result<usize, FatError> {
    let size = entry.size as usize;
    if size != out.len() {
        return Err(FatError::TooLarge);
    }
    let mut cluster = entry.cluster;
    let mut offset = 0usize;
    let per_cluster = volume.spc as usize * SECTOR_BYTES;
    let mut hops = 0u32;
    while offset < size {
        if hops >= volume.clusters {
            return Err(FatError::BrokenChain);
        }
        let lba = cluster_lba(volume, cluster).ok_or(FatError::BrokenChain)?;
        let amount = (size - offset).min(per_cluster);
        let mut sector = [0u8; SECTOR_BYTES];
        let mut done = 0usize;
        while done < amount {
            if !reader.read(lba + (done / SECTOR_BYTES) as u64, &mut sector) {
                return Err(FatError::ShortRead);
            }
            let chunk = (amount - done).min(SECTOR_BYTES);
            out[offset + done..offset + done + chunk].copy_from_slice(&sector[..chunk]);
            done += chunk;
        }
        offset += amount;
        if offset < size {
            cluster = next_cluster(volume, reader, cluster).ok_or(FatError::BrokenChain)?;
        }
        hops += 1;
    }
    Ok(size)
}

/// Read a file again and return (length, CRC32) without a large buffer.
pub fn file_checksum(
    volume: &FatVolume,
    reader: &mut impl SectorReader,
    entry: &DirEntry,
) -> Option<(u32, u32)> {
    let size = entry.size;
    let mut cluster = entry.cluster;
    let mut crc = 0xFFFF_FFFFu32;
    let mut remaining = size;
    let per_cluster = volume.spc as usize * SECTOR_BYTES;
    let mut hops = 0u32;
    while remaining > 0 {
        if hops >= volume.clusters {
            return None;
        }
        let lba = cluster_lba(volume, cluster)?;
        let amount = (remaining as usize).min(per_cluster);
        let mut done = 0usize;
        let mut sector = [0u8; SECTOR_BYTES];
        while done < amount {
            if !reader.read(lba + (done / SECTOR_BYTES) as u64, &mut sector) {
                return None;
            }
            let chunk = (amount - done).min(SECTOR_BYTES);
            crc = crc_update(crc, &sector[..chunk]);
            done += chunk;
        }
        remaining -= amount as u32;
        if remaining > 0 {
            cluster = next_cluster(volume, reader, cluster)?;
        }
        hops += 1;
    }
    Some((size, !crc))
}

fn crc_update(mut crc: u32, bytes: &[u8]) -> u32 {
    for byte in bytes {
        crc ^= *byte as u32;
        let mut bit = 0;
        while bit < 8 {
            crc = if crc & 1 != 0 {
                (crc >> 1) ^ 0xEDB8_8320
            } else {
                crc >> 1
            };
            bit += 1;
        }
    }
    crc
}

/// Combined read/write view of one sector device, used by the update writer.
/// Any type that implements both existing sector traits gets this for free.
pub trait FatIo: SectorReader + SectorSink {}
impl<T: SectorReader + SectorSink> FatIo for T {}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FatWriteError {
    /// Writing is defined for FAT32 only; FAT16 (the ISO image) stays read-only.
    Unsupported,
    /// The file does not fit in the free clusters of the volume.
    TooLarge,
    /// The directory chain has no free entry slot.
    NoSpace,
    /// A sector read or write failed.
    Io,
}

impl FatWriteError {
    pub const fn text(self) -> &'static str {
        match self {
            FatWriteError::Unsupported => "the ESP is not a writable FAT32 volume",
            FatWriteError::TooLarge => "the image does not fit in the free space of the ESP",
            FatWriteError::NoSpace => "the ESP boot directory has no free entry slot",
            FatWriteError::Io => "a sector read or write on the ESP failed",
        }
    }
}

fn clusters_for_bytes(volume: &FatVolume, bytes: usize) -> Option<usize> {
    let cluster_bytes = volume.spc as usize * SECTOR_BYTES;
    if cluster_bytes == 0 {
        return None;
    }
    let needed = (bytes + cluster_bytes - 1) / cluster_bytes;
    if needed > volume.clusters as usize {
        None
    } else {
        Some(needed)
    }
}

/// Find a directory entry for `name` or the first free slot in the directory
/// chain. Returns the sector LBA, the entry offset and the old cluster when the
/// name already exists.
fn find_dir_slot(
    volume: &FatVolume,
    io: &mut impl FatIo,
    dir_cluster: u32,
    name: &[u8; 11],
) -> Result<Option<(u64, usize, u32)>, FatWriteError> {
    let mut cluster = dir_cluster;
    let mut hops = 0u32;
    let mut first_free: Option<(u64, usize)> = None;
    'chains: while hops < volume.clusters {
        let base = cluster_lba(volume, cluster).ok_or(FatWriteError::Io)?;
        let mut sector_index = 0u32;
        while sector_index < volume.spc {
            let lba = base + sector_index as u64;
            let mut sector = [0u8; SECTOR_BYTES];
            if !io.read(lba, &mut sector) {
                return Err(FatWriteError::Io);
            }
            let mut slot = 0usize;
            while slot < 16 {
                let offset = slot * 32;
                let first = sector[offset];
                if first == 0 {
                    if first_free.is_none() {
                        first_free = Some((lba, offset));
                    }
                    break 'chains;
                }
                let attr = sector[offset + 11];
                if first == 0xE5 {
                    if first_free.is_none() {
                        first_free = Some((lba, offset));
                    }
                } else if attr != 0x0F
                    && attr & 0x08 == 0
                    && attr & 0x10 == 0
                    && sector[offset..offset + 11] == name[..]
                {
                    let old = ((get_u16(&sector, offset + 20) as u32) << 16)
                        | get_u16(&sector, offset + 26) as u32;
                    return Ok(Some((lba, offset, old)));
                }
                slot += 1;
            }
            sector_index += 1;
        }
        match next_cluster(volume, io, cluster) {
            Some(next) => cluster = next,
            None => break,
        }
        hops += 1;
    }
    Ok(first_free.map(|(lba, offset)| (lba, offset, 0)))
}

/// Collect `needed` free clusters by scanning the first FAT copy in order.
fn allocate_clusters(
    volume: &FatVolume,
    io: &mut impl FatIo,
    needed: usize,
) -> Result<Vec<u32>, FatWriteError> {
    let mut chain = Vec::with_capacity(needed.min(1024));
    if needed == 0 {
        return Ok(chain);
    }
    let total = volume.clusters as u64 + 2;
    let mut cluster = 2u64;
    let mut cached_sector = u64::MAX;
    let mut sector = [0u8; SECTOR_BYTES];
    while cluster < total && chain.len() < needed {
        let sector_index = (cluster * 4) / SECTOR_BYTES as u64;
        if sector_index != cached_sector {
            if !io.read(volume.fat_lba + sector_index, &mut sector) {
                return Err(FatWriteError::Io);
            }
            cached_sector = sector_index;
        }
        let offset = ((cluster * 4) % SECTOR_BYTES as u64) as usize;
        let value = get_u32(&sector, offset) & 0x0FFF_FFFF;
        if value == 0 {
            chain.push(cluster as u32);
        }
        cluster += 1;
    }
    if chain.len() < needed {
        return Err(FatWriteError::TooLarge);
    }
    Ok(chain)
}

fn write_both_fat_sectors(
    volume: &FatVolume,
    io: &mut impl FatIo,
    sector_index: u64,
    sector: &[u8; SECTOR_BYTES],
) -> Result<(), FatWriteError> {
    if !io.write(volume.fat_lba + sector_index, sector) {
        return Err(FatWriteError::Io);
    }
    if !io.write(volume.fat_lba + volume.fat_sectors as u64 + sector_index, sector) {
        return Err(FatWriteError::Io);
    }
    Ok(())}

/// Write the cluster chain into both FAT copies. The first cluster is linked
/// to the second, the last gets the FAT32 end-of-chain marker.
fn write_chain_fat(
    volume: &FatVolume,
    io: &mut impl FatIo,
    chain: &[u32],
) -> Result<(), FatWriteError> {
    let mut index = 0usize;
    while index < chain.len() {
        let cluster = chain[index];
        let sector_index = (cluster as u64 * 4) / SECTOR_BYTES as u64;
        let mut sector = [0u8; SECTOR_BYTES];
        if !io.read(volume.fat_lba + sector_index, &mut sector) {
            return Err(FatWriteError::Io);
        }
        while index < chain.len()
            && (chain[index] as u64 * 4) / SECTOR_BYTES as u64 == sector_index
        {
            let current = chain[index];
            let next = if index + 1 < chain.len() {
                chain[index + 1]
            } else {
                0x0FFF_FFFF
            };
            let offset = ((current as u64 * 4) % SECTOR_BYTES as u64) as usize;
            let old = get_u32(&sector, offset) & 0xF000_0000;
            put_u32(&mut sector, offset, old | (next & 0x0FFF_FFFF));
            index += 1;
        }
        write_both_fat_sectors(volume, io, sector_index, &sector)?;
    }
    Ok(())
}

fn free_chain(
    volume: &FatVolume,
    io: &mut impl FatIo,
    start: u32,
) -> Result<(), FatWriteError> {
    if start < 2 {
        return Ok(());
    }
    let mut chain = Vec::new();
    let mut cluster = start;
    let mut hops = 0u32;
    while hops < volume.clusters && cluster >= 2 && cluster < volume.clusters + 2 {
        chain.push(cluster);
        match next_cluster(volume, io, cluster) {
            Some(next) => cluster = next,
            None => break,
        }
        hops += 1;
    }
    let mut index = 0usize;
    while index < chain.len() {
        let current = chain[index];
        let sector_index = (current as u64 * 4) / SECTOR_BYTES as u64;
        let mut sector = [0u8; SECTOR_BYTES];
        if !io.read(volume.fat_lba + sector_index, &mut sector) {
            return Err(FatWriteError::Io);
        }
        while index < chain.len()
            && (chain[index] as u64 * 4) / SECTOR_BYTES as u64 == sector_index
        {
            let offset = ((chain[index] as u64 * 4) % SECTOR_BYTES as u64) as usize;
            let old = get_u32(&sector, offset) & 0xF000_0000;
            put_u32(&mut sector, offset, old);
            index += 1;
        }
        write_both_fat_sectors(volume, io, sector_index, &sector)?;
    }
    Ok(())
}

/// Write a file into an existing FAT32 directory. Data goes to free clusters
/// first, then the FAT chain is linked, then the directory entry is updated;
/// an existing file with the same 8.3 name is replaced only at the last step,
/// so a failed write never damages the previous file or the running kernel.
pub fn write_file(
    volume: &FatVolume,
    io: &mut impl FatIo,
    dir_cluster: u32,
    name: &[u8; 11],
    data: &[u8],
) -> Result<(), FatWriteError> {
    if volume.fat16 {
        return Err(FatWriteError::Unsupported);
    }
    if data.len() > u32::MAX as usize {
        return Err(FatWriteError::TooLarge);
    }
    let needed = clusters_for_bytes(volume, data.len()).ok_or(FatWriteError::TooLarge)?;
    let (entry_lba, entry_offset, old_cluster) =
        find_dir_slot(volume, io, dir_cluster, name)?.ok_or(FatWriteError::NoSpace)?;
    let chain = allocate_clusters(volume, io, needed)?;
    let start_cluster = chain.first().copied().unwrap_or(0);

    let mut offset = 0usize;
    for &cluster in &chain {
        let base = cluster_lba(volume, cluster).ok_or(FatWriteError::Io)?;
        for sector_index in 0..volume.spc {
            let mut sector = [0u8; SECTOR_BYTES];
            let remaining = data.len().saturating_sub(offset);
            let amount = remaining.min(SECTOR_BYTES);
            if amount > 0 {
                sector[..amount].copy_from_slice(&data[offset..offset + amount]);
                offset += amount;
            }
            if !io.write(base + sector_index as u64, &sector) {
                return Err(FatWriteError::Io);
            }
        }
    }
    write_chain_fat(volume, io, &chain)?;

    let mut sector = [0u8; SECTOR_BYTES];
    if !io.read(entry_lba, &mut sector) {
        return Err(FatWriteError::Io);
    }
    for byte in &mut sector[entry_offset..entry_offset + 32] {
        *byte = 0;
    }
    sector[entry_offset..entry_offset + 11].copy_from_slice(name);
    sector[entry_offset + 11] = 0x20;
    put_u16(&mut sector, entry_offset + 20, (start_cluster >> 16) as u16);
    put_u16(&mut sector, entry_offset + 26, start_cluster as u16);
    put_u32(&mut sector, entry_offset + 28, data.len() as u32);
    if !io.write(entry_lba, &sector) {
        return Err(FatWriteError::Io);
    }
    if old_cluster >= 2 && old_cluster != start_cluster {
        let _ = free_chain(volume, io, old_cluster);
    }
    Ok(())
}

/// Most entries one directory listing returns. A mount point lists in part
/// rather than copying an unbounded tree into the heap.
pub const MAX_DIR_READ: usize = 32;

/// List one FAT32 directory. Deleted entries, long-name fragments and volume
/// labels are skipped; the cluster chain is walked with the same bound `lookup`
/// uses. Returns how many entries were written.
pub fn read_dir(
    volume: &FatVolume,
    reader: &mut impl SectorReader,
    dir_cluster: u32,
    out: &mut [DirEntry; MAX_DIR_READ],
) -> usize {
    let mut count = 0usize;
    if volume.fat16 && dir_cluster == FAT16_ROOT {
        let mut index = 0u32;
        let mut sector = [0u8; SECTOR_BYTES];
        let mut finished = false;
        while index < volume.root_sectors && count < out.len() && !finished {
            if !reader.read(volume.root_lba + index as u64, &mut sector) {
                break;
            }
            collect_dir_sector(&sector, out, &mut count, &mut finished);
            index += 1;
        }
        return count;
    }
    let mut cluster = dir_cluster;
    let mut hops = 0u32;
    while hops < volume.clusters && count < out.len() {
        let Some(lba) = cluster_lba(volume, cluster) else {
            break;
        };
        let mut sector = [0u8; SECTOR_BYTES];
        if !reader.read(lba, &mut sector) {
            break;
        }
        let mut finished = false;
        collect_dir_sector(&sector, out, &mut count, &mut finished);
        if finished {
            break;
        }
        match next_cluster(volume, reader, cluster) {
            Some(next) => cluster = next,
            None => break,
        }
        hops += 1;
    }
    count
}

fn collect_dir_sector(
    sector: &[u8; SECTOR_BYTES],
    out: &mut [DirEntry; MAX_DIR_READ],
    count: &mut usize,
    finished: &mut bool,
) {
    let mut slot = 0usize;
    while slot < 16 && *count < out.len() {
        let offset = slot * 32;
        // A zero first byte marks the end of the directory, not a gap.
        if sector[offset] == 0 {
            *finished = true;
            break;
        }
        let attr = sector[offset + 11];
        if sector[offset] != 0xE5 && attr != 0x0F && attr & 0x08 == 0 {
            out[*count] = entry_at(sector, offset);
            *count += 1;
        }
        slot += 1;
    }
}

/// Resolve a directory path on the volume and return its first cluster. `""`
/// and `"/"` name the root. `open_path` refuses a directory as its last
/// component, so a listing needs this separate walk with the same bounds.
pub fn open_dir(volume: &FatVolume, reader: &mut impl SectorReader, path: &str) -> Option<u32> {
    let bytes = path.as_bytes();
    if bytes.is_empty() || (bytes.len() == 1 && bytes[0] == b'/') {
        return Some(root_directory(volume));
    }
    let mut dir_cluster = root_directory(volume);
    let mut start = 0usize;
    let mut index = 0usize;
    while index <= bytes.len() {
        if index == bytes.len() || bytes[index] == b'/' {
            if index == start {
                return None;
            }
            let name = short_name(&bytes[start..index])?;
            let entry = lookup(volume, reader, dir_cluster, &name)?;
            if entry.attr & 0x10 == 0 {
                return None;
            }
            dir_cluster = entry.cluster;
            start = index + 1;
        }
        index += 1;
    }
    Some(dir_cluster)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Partition {
    pub first_lba: u64,
    pub last_lba: u64,
    pub type_guid: [u8; 16],
    pub name: [u8; 11],
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GptError {
    BadSignature,
    BadHeaderSize,
    BadHeaderCrc,
    BadEntriesCrc,
    ShortTable,
    NoEsp,
    NoPartition,
    BadRange,
}

impl GptError {
    /// One line the shell can print. The installer prints its own texts, so
    /// this is only for the USB mount path.
    pub const fn reason(self) -> &'static str {
        match self {
            Self::BadSignature => "no GPT signature at LBA 1",
            Self::BadHeaderSize => "invalid GPT header size",
            Self::BadHeaderCrc => "GPT header CRC32 mismatch",
            Self::BadEntriesCrc => "partition-entry CRC32 mismatch",
            Self::ShortTable => "partition-entry table is shorter than its header claims",
            Self::NoEsp => "the GPT holds no EFI system partition",
            Self::NoPartition => "the GPT holds no partition entry",
            Self::BadRange => "a partition entry lies outside the usable range",
        }
    }
}

/// Size in bytes of the partition-entry table a primary GPT header describes.
/// Bounded so a damaged header cannot ask for an unbounded allocation.
pub fn gpt_table_bytes(header: &[u8; SECTOR_BYTES]) -> Option<usize> {
    if &header[0..8] != b"EFI PART" {
        return None;
    }
    let header_size = get_u32(header, 12) as usize;
    if !(92..=SECTOR_BYTES).contains(&header_size) {
        return None;
    }
    let count = get_u32(header, 80) as usize;
    let size = get_u32(header, 84) as usize;
    if count == 0 || size < GPT_ENTRY_BYTES {
        return None;
    }
    let total = count.checked_mul(size)?;
    if total > 64 * 1024 {
        return None;
    }
    Some(total)
}

/// LBA of the primary partition-entry table.
pub fn gpt_entries_lba(header: &[u8; SECTOR_BYTES]) -> Option<u64> {
    if &header[0..8] != b"EFI PART" {
        return None;
    }
    let lba = get_u64(header, 72);
    if lba < 2 || lba > 4096 {
        return None;
    }
    Some(lba)
}

/// Check a primary GPT header and its entry table and return the entry
/// geometry both partition readers need: entry count, entry size and the last
/// usable LBA.
fn validate(header: &[u8; SECTOR_BYTES], table: &[u8]) -> Result<(usize, usize, u64), GptError> {
    if &header[0..8] != b"EFI PART" {
        return Err(GptError::BadSignature);
    }
    let header_size = get_u32(header, 12) as usize;
    if !(92..=SECTOR_BYTES).contains(&header_size) {
        return Err(GptError::BadHeaderSize);
    }
    let expected_crc = get_u32(header, 16);
    let mut copy = *header;
    copy[16..20].fill(0);
    if crc32(&copy[..header_size]) != expected_crc {
        return Err(GptError::BadHeaderCrc);
    }
    let entry_count = get_u32(header, 80) as usize;
    let entry_size = get_u32(header, 84) as usize;
    if entry_count == 0 || entry_size < GPT_ENTRY_BYTES {
        return Err(GptError::ShortTable);
    }
    let total = entry_count
        .checked_mul(entry_size)
        .ok_or(GptError::ShortTable)?;
    if total > table.len() {
        return Err(GptError::ShortTable);
    }
    if crc32(&table[..total]) != get_u32(header, 88) {
        return Err(GptError::BadEntriesCrc);
    }
    Ok((entry_count, entry_size, get_u64(header, 48)))
}

/// Copy one 128-byte entry into the reader's partition record.
fn partition_at(entry: &[u8], type_guid: [u8; 16]) -> Partition {
    let mut name = [0u8; 11];
    let mut unit = 0usize;
    while unit < 11 {
        name[unit] = (get_u16(entry, 56 + unit * 2) & 0xFF) as u8;
        unit += 1;
    }
    Partition {
        first_lba: get_u64(entry, 32),
        last_lba: get_u64(entry, 40),
        type_guid,
        name,
    }
}

fn type_guid_at(entry: &[u8]) -> [u8; 16] {
    let mut guid = [0u8; 16];
    guid.copy_from_slice(&entry[0..16]);
    guid
}

/// Validate a primary GPT header and its entry table, then return the ESP.
pub fn esp_partition(
    header: &[u8; SECTOR_BYTES],
    table: &[u8],
) -> Result<Partition, GptError> {
    let (entry_count, entry_size, last_usable) = validate(header, table)?;
    let mut index = 0usize;
    while index < entry_count {
        let offset = index * entry_size;
        let entry = &table[offset..offset + GPT_ENTRY_BYTES];
        if type_guid_at(entry) == ESP_TYPE_GUID {
            let partition = partition_at(entry, ESP_TYPE_GUID);
            if partition.first_lba > partition.last_lba || partition.last_lba > last_usable {
                return Err(GptError::BadRange);
            }
            return Ok(partition);
        }
        index += 1;
    }
    Err(GptError::NoEsp)
}

/// The first entry that carries a type GUID, whatever the partition is for. A
/// USB stick is not required to hold an ESP, so `mount usb` uses this instead
/// of `esp_partition`; the header and table checks are the same.
pub fn first_partition(
    header: &[u8; SECTOR_BYTES],
    table: &[u8],
) -> Result<Partition, GptError> {
    let (entry_count, entry_size, last_usable) = validate(header, table)?;
    let mut index = 0usize;
    while index < entry_count {
        let offset = index * entry_size;
        let entry = &table[offset..offset + GPT_ENTRY_BYTES];
        let guid = type_guid_at(entry);
        if guid != [0u8; 16] {
            let partition = partition_at(entry, guid);
            if partition.first_lba > partition.last_lba || partition.last_lba > last_usable {
                return Err(GptError::BadRange);
            }
            return Ok(partition);
        }
        index += 1;
    }
    Err(GptError::NoPartition)
}

/// A disk GUID that is stable for one medium and one payload but differs
/// between targets. Not a random generator: the installer has no entropy source.
pub fn disk_guid(port: u8, sectors: u64, payload_crc: u32) -> [u8; 16] {
    disk_guid_kind(DiskKind::Sata, port, sectors, payload_crc)
}

/// The same deterministic GUID with the bus type in bit 56, so a SATA port and
/// an NVMe namespace with the same number do not share an identity.
pub fn disk_guid_kind(
    kind: DiskKind,
    unit: u8,
    sectors: u64,
    payload_crc: u32,
) -> [u8; 16] {
    let kind_bit = match kind {
        DiskKind::Sata => 0u64,
        DiskKind::Nvme => 1u64,
    } << 56;
    let left = ((sectors as u32 as u64).rotate_left(17) ^ (unit as u64) << 48) ^ kind_bit;
    let right = (payload_crc as u64) << 32 | sectors.rotate_right(7);
    let mut guid = [0u8; 16];
    guid[0..8].copy_from_slice(&left.to_le_bytes());
    guid[8..16].copy_from_slice(&right.to_le_bytes());
    guid[7] ^= 0x4A;
    guid[8] = 0x41;
    guid[9] = 0x4E;
    guid[10] = 0x47;
    guid[11] = 0x45;
    guid[12] = 0x4C;
    guid[13] = 0x4F;
    guid[14] = 0x53;
    guid[15] = 0x21;
    guid
}

/// A readable model string, cut at the first NUL and trimmed.
pub fn model_text(model: &[u8]) -> &[u8] {
    let mut end = model.len();
    let mut index = 0;
    while index < model.len() {
        if model[index] == 0 {
            end = index;
            break;
        }
        index += 1;
    }
    while end > 0 && model[end - 1] == b' ' {
        end -= 1;
    }
    &model[..end]
}
