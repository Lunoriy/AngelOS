//! Host unit tests for the installer plan in `kernel/src/installer_plan.rs`.
//!
//! The kernel is `no_std`, so the plan is compiled into this host binary
//! instead:
//!
//!   rustc --edition 2021 --test tests/installer.rs -o build/installer_test
//!   ./build/installer_test
//!
//! The tests use a sector map in memory, not a disk. `scripts/test-storage.sh`
//! runs them next to the AHCI descriptor test.

#![allow(dead_code)]

#[path = "../kernel/src/installer_plan.rs"]
mod plan;

use std::collections::HashMap;

use plan::{
    check_range, confirmation_matches, crc32, disk_list, esp_partition, fat_plan, first_partition,
    format_esp, gpt_entries, gpt_header, open_dir, pick, plan, read_dir, write_gpt, DirEntry,
    GptError, PickError, PlanError, PortReport, RangeError, SectorReader, SectorSink,
    FAT_BOOT_CLUSTER, FAT_EFI_CLUSTER, FAT_ROOT_CLUSTER, MAX_DIR_READ, SECTOR_BYTES,
};

/// Hand-written primary GPT header for a 128 MiB disk, disk GUID 00..0f, with
/// the ESP in slot 0 and AngelData in slot 1. The entry CRC is 0xab54d286 and
/// the header CRC over the first 92 bytes is 0xed56b9dd.
const GPT_HEADER_REF: [u8; 92] = [
    0x45, 0x46, 0x49, 0x20, 0x50, 0x41, 0x52, 0x54, 0x00, 0x00, 0x01, 0x00, 0x5c, 0x00, 0x00, 0x00,
    0x43, 0x3c, 0x21, 0xf7, 0x00, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
    0xff, 0xff, 0x03, 0x00, 0x00, 0x00, 0x00, 0x00, 0x22, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
    0xdf, 0xff, 0x03, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x01, 0x02, 0x03, 0x04, 0x05, 0x06, 0x07,
    0x08, 0x09, 0x0a, 0x0b, 0x0c, 0x0d, 0x0e, 0x0f, 0x02, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
    0x80, 0x00, 0x00, 0x00, 0x80, 0x00, 0x00, 0x00, 0x54, 0x80, 0x7b, 0x6e,
];

/// Hand-written FAT32 boot sector for the 64 MiB ESP, volume ID 0x12345678.
const FAT_BOOT_REF: [u8; 90] = [
    0xeb, 0x58, 0x90, 0x41, 0x4e, 0x47, 0x45, 0x4c, 0x4f, 0x53, 0x20, 0x00, 0x02, 0x01, 0x20, 0x00,
    0x02, 0x00, 0x00, 0x00, 0x00, 0xf8, 0x00, 0x00, 0x3f, 0x00, 0xff, 0x00, 0x00, 0x08, 0x00, 0x00,
    0x00, 0x00, 0x02, 0x00, 0x00, 0x04, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x02, 0x00, 0x00, 0x00,
    0x01, 0x00, 0x06, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
    0x80, 0x00, 0x29, 0x78, 0x56, 0x34, 0x12, 0x41, 0x4e, 0x47, 0x45, 0x4c, 0x4f, 0x53, 0x20, 0x20,
    0x20, 0x20, 0x46, 0x41, 0x54, 0x33, 0x32, 0x20, 0x20, 0x20,
];

const GUID: [u8; 16] = [
    0x00, 0x01, 0x02, 0x03, 0x04, 0x05, 0x06, 0x07, 0x08, 0x09, 0x0a, 0x0b, 0x0c, 0x0d, 0x0e, 0x0f,
];

struct Ports;

impl Ports {
    fn boot_and_target() -> [PortReport; 2] {
        let mut boot = PortReport::EMPTY;
        boot.port = 0;
        boot.present = true;
        boot.model[..8].copy_from_slice(b"BOOTDISK");
        boot.model_len = 8;
        boot.sectors = 96 * 1024 * 2;
        let mut target = PortReport::EMPTY;
        target.port = 1;
        target.present = true;
        target.model[..10].copy_from_slice(b"SPARE DISK");
        target.model_len = 10;
        target.sectors = 256 * 1024 * 2;
        [boot, target]
    }
}

/// Sparse sector map: unwritten sectors read as zero.
struct Memory {
    sectors: HashMap<u64, [u8; SECTOR_BYTES]>,
}

impl Memory {
    fn new() -> Self {
        Memory {
            sectors: HashMap::new(),
        }
    }

    fn sector(&self, lba: u64) -> [u8; SECTOR_BYTES] {
        self.sectors
            .get(&lba)
            .copied()
            .unwrap_or([0u8; SECTOR_BYTES])
    }
}

impl SectorSink for Memory {
    fn write(&mut self, lba: u64, data: &[u8]) -> bool {
        if data.is_empty() || data.len() % SECTOR_BYTES != 0 {
            return false;
        }
        let mut offset = 0usize;
        while offset < data.len() {
            let mut sector = [0u8; SECTOR_BYTES];
            sector.copy_from_slice(&data[offset..offset + SECTOR_BYTES]);
            self.sectors
                .insert(lba + (offset / SECTOR_BYTES) as u64, sector);
            offset += SECTOR_BYTES;
        }
        true
    }
}

impl SectorReader for Memory {
    fn read(&mut self, lba: u64, out: &mut [u8; SECTOR_BYTES]) -> bool {
        *out = self.sector(lba);
        true
    }
}

#[test]
fn disk_picker_refuses_the_boot_disk() {
    let ports = Ports::boot_and_target();
    let (list, count) = disk_list(&ports, &[0]);
    assert_eq!(count, 2);
    assert_eq!(list[0].model_str(), b"BOOTDISK");
    assert!(list[0].boot);
    assert_eq!(pick(&list[..count], 0), Err(PickError::BootDisk));
    assert_eq!(pick(&list[..count], 9), Err(PickError::NoSuchDisk));
}

#[test]
fn disk_picker_accepts_another_disk() {
    let ports = Ports::boot_and_target();
    let (list, count) = disk_list(&ports, &[0]);
    let target = pick(&list[..count], 1).expect("a second, larger disk must be accepted");
    assert_eq!(target.port, 1);
    assert!(!target.boot);
    assert_eq!(target.mib(), 256);
}

#[test]
fn short_plan_is_refused() {
    assert_eq!(
        plan(64 * 1024 * 2),
        Err(PlanError::TooSmall {
            sectors: 64 * 1024 * 2,
            needed: 128 * 1024 * 2
        })
    );
    assert!(plan(128 * 1024 * 2).is_ok());
}

#[test]
fn gpt_header_matches_the_reference() {
    let plan = plan(128 * 1024 * 2).expect("128 MiB must plan");
    let entries = gpt_entries(&plan, &GUID);
    let header = gpt_header(&plan, &GUID, crc32(&entries), true);
    assert_eq!(&header[..92], &GPT_HEADER_REF[..]);
    assert_eq!(&header[..8], b"EFI PART");
    assert_eq!(crc32(&entries), 0x6e7b_8054);
}

#[test]
fn fat_boot_sector_matches_the_reference() {
    let fat = fat_plan(512, 1536).expect("two small files must fit");
    let boot = plan::boot_sector(&fat, 0x1234_5678);
    assert_eq!(&boot[..90], &FAT_BOOT_REF[..]);
    assert_eq!(&boot[510..512], &[0x55, 0xaa]);
    assert_eq!(fat.fat_sectors, 1024);
    assert_eq!(fat.clusters, 128_992);
}

#[test]
fn checksum_catches_one_flipped_byte() {
    let data = b"the loader and the kernel are copied byte for byte";
    let before = crc32(data);
    let mut damaged = *data;
    damaged[7] ^= 0x01;
    assert_ne!(before, crc32(&damaged));
}

#[test]
fn size_bound_rejects_an_lba_past_capacity() {
    assert_eq!(check_range(0, 1, 0), Err(RangeError::NoCapacity));
    assert_eq!(check_range(0, 0, 100), Err(RangeError::Empty));
    assert!(check_range(99, 1, 100).is_ok());
    assert_eq!(
        check_range(100, 1, 100),
        Err(RangeError::OutOfRange {
            lba: 100,
            count: 1,
            capacity: 100
        })
    );
    assert!(check_range(90, 11, 100).is_err());
    assert!(check_range(u64::MAX, 2, u64::MAX).is_err());
}

#[test]
fn confirmation_requires_the_typed_word() {
    assert!(confirmation_matches(b"ERASE"));
    assert!(!confirmation_matches(b"erase"));
    assert!(!confirmation_matches(b"ERASE "));
    assert!(!confirmation_matches(b""));
}

#[test]
fn formatted_esp_reads_both_files_back() {
    let target = plan(128 * 1024 * 2).expect("128 MiB must plan");
    let loader: Vec<u8> = (0..700u32).map(|index| (index % 251) as u8).collect();
    let kernel: Vec<u8> = (0..5000u32)
        .map(|index| (index % 239) as u8 ^ 0x5a)
        .collect();
    let fat = fat_plan(loader.len(), kernel.len()).expect("files must fit");
    let mut memory = Memory::new();
    write_gpt(&target, &GUID, &mut memory).expect("GPT must be written");
    format_esp(&fat, &mut memory, 0x1234_5678, &loader, &kernel).expect("ESP must be written");

    let header = memory.sector(1);
    let mut table = Vec::new();
    for index in 0..plan::GPT_TABLE_SECTORS as u64 {
        table.extend_from_slice(&memory.sector(2 + index));
    }
    let esp = esp_partition(&header, &table).expect("the GPT must parse back");
    assert_eq!(esp.first_lba, 2048);
    let volume = plan::parse_fat(&memory.sector(2048), 2048).expect("the BPB must parse");
    assert_eq!(volume.clusters, fat.clusters);

    let loader_entry = plan::open_path(&volume, &mut memory, plan::LOADER_PATH).expect("loader");
    let kernel_entry = plan::open_path(&volume, &mut memory, plan::KERNEL_PATH).expect("kernel");
    assert_eq!(loader_entry.size as usize, loader.len());
    assert_eq!(kernel_entry.size as usize, kernel.len());

    let mut read_back = vec![0u8; loader.len()];
    assert_eq!(
        plan::read_file(&volume, &mut memory, &loader_entry, &mut read_back),
        Ok(loader.len())
    );
    assert_eq!(read_back, loader);
    let mut kernel_back = vec![0u8; kernel.len()];
    assert_eq!(
        plan::read_file(&volume, &mut memory, &kernel_entry, &mut kernel_back),
        Ok(kernel.len())
    );
    assert_eq!(kernel_back, kernel);
    assert_eq!(
        plan::file_checksum(&volume, &mut memory, &kernel_entry),
        Some((kernel.len() as u32, crc32(&kernel)))
    );
}

#[test]
fn gpt_entries_parse_back_to_the_esp() {
    let plan = plan(256 * 1024 * 2).expect("256 MiB must plan");
    let entries = gpt_entries(&plan, &GUID);
    let header = gpt_header(&plan, &GUID, crc32(&entries), true);
    let esp = esp_partition(&header, &entries).expect("ESP entry must parse");
    assert_eq!(esp.first_lba, plan.esp_start);
    assert_eq!(esp.last_lba, plan.esp_end);
    assert_eq!(esp.type_guid, plan::ESP_TYPE_GUID);

    let mut damaged = header;
    damaged[40] ^= 0x01;
    assert_eq!(
        esp_partition(&damaged, &entries),
        Err(plan::GptError::BadHeaderCrc)
    );
    let mut broken = entries;
    broken[0] = 0;
    assert!(esp_partition(&header, &broken).is_err());
}

#[test]
fn first_partition_accepts_a_stick_without_an_esp() {
    // A stick carries whatever the person formatting it chose. The installer
    // insists on an ESP; `mount usb` takes the first entry that has a type.
    let layout = plan(256 * 1024 * 2).expect("256 MiB must plan");
    let mut entries = gpt_entries(&layout, &GUID);
    // Slot 0 is the ESP. Clear its type GUID and keep both CRCs consistent.
    for byte in entries[0..16].iter_mut() {
        *byte = 0;
    }
    let header = gpt_header(&layout, &GUID, crc32(&entries), true);

    assert_eq!(esp_partition(&header, &entries), Err(GptError::NoEsp));
    let partition = first_partition(&header, &entries).expect("AngelData must parse");
    assert_eq!(partition.first_lba, layout.data_start);
    assert_eq!(partition.type_guid, plan::ANGELFS_TYPE_GUID);

    // Every entry empty: nothing to mount, and the reason names that.
    let mut empty = entries;
    for byte in empty.iter_mut() {
        *byte = 0;
    }
    let header = gpt_header(&layout, &GUID, crc32(&empty), true);
    assert_eq!(first_partition(&header, &empty), Err(GptError::NoPartition));
    assert_eq!(
        GptError::NoPartition.reason(),
        "the GPT holds no partition entry"
    );

    // The same header checks apply here: a damaged table is still refused.
    let mut damaged = entries;
    damaged[0] = 1;
    assert_eq!(
        first_partition(&header, &damaged),
        Err(GptError::BadEntriesCrc)
    );
}

#[test]
fn directory_listing_walks_a_formatted_volume() {
    let layout = plan(128 * 1024 * 2).expect("128 MiB must plan");
    let fat = fat_plan(64, 64).expect("two small files must fit");
    let mut memory = Memory::new();
    write_gpt(&layout, &GUID, &mut memory).expect("GPT must be written");
    format_esp(&fat, &mut memory, 0x1234_5678, &[0u8; 64], &[1u8; 64])
        .expect("ESP must be written");
    let volume = plan::parse_fat(&memory.sector(plan::ESP_START_LBA), plan::ESP_START_LBA)
        .expect("the BPB must parse");

    // The empty path names the root, and the root holds only EFI.
    assert_eq!(open_dir(&volume, &mut memory, ""), Some(FAT_ROOT_CLUSTER));
    assert_eq!(open_dir(&volume, &mut memory, "/"), Some(FAT_ROOT_CLUSTER));
    let root = list_dir(&volume, &mut memory, FAT_ROOT_CLUSTER);
    assert_eq!(root.len(), 1);
    assert_eq!(&root[0].name, b"EFI        ");
    assert_eq!(root[0].attr & 0x10, 0x10, "EFI is a directory");

    // A path resolves through the tree, and a file is not a directory.
    assert_eq!(open_dir(&volume, &mut memory, "EFI"), Some(FAT_EFI_CLUSTER));
    assert_eq!(
        open_dir(&volume, &mut memory, "EFI/BOOT"),
        Some(FAT_BOOT_CLUSTER)
    );
    assert_eq!(open_dir(&volume, &mut memory, "EFI/BOOTX64.EFI"), None);
    assert_eq!(open_dir(&volume, &mut memory, "EFI/MISSING"), None);
    assert_eq!(open_dir(&volume, &mut memory, "EFI//BOOT"), None);

    let boot = list_dir(&volume, &mut memory, FAT_BOOT_CLUSTER);
    assert_eq!(boot.len(), 2);
    assert_eq!(&boot[0].name, b"BOOTX64 EFI");
    assert_eq!(boot[0].size, 64);
    assert_eq!(&boot[1].name, b"KERNEL  ELF");
}

/// Fill a listing buffer and return the entries that were written.
fn list_dir(
    volume: &plan::FatVolume,
    reader: &mut impl SectorReader,
    cluster: u32,
) -> Vec<DirEntry> {
    let mut entries = [DirEntry {
        name: [0; 11],
        attr: 0,
        cluster: 0,
        size: 0,
    }; MAX_DIR_READ];
    let count = read_dir(volume, reader, cluster, &mut entries);
    entries[..count].to_vec()
}

#[test]
fn disk_list_skips_ports_without_a_device() {
    let mut empty = PortReport::EMPTY;
    empty.port = 3;
    let ports = [empty, Ports::boot_and_target()[1]];
    let (list, count) = disk_list(&ports, &[]);
    assert_eq!(count, 1);
    assert_eq!(list[0].port, 1);
    assert_eq!(list[0].index, 0);
}

#[test]
fn model_text_stops_at_nul() {
    let mut model = [b' '; 40];
    model[..6].copy_from_slice(b"MODEL ");
    assert_eq!(plan::model_text(&model), b"MODEL");
}
