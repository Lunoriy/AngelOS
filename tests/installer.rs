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

extern crate alloc;

#[path = "../kernel/src/installer_plan.rs"]
mod plan;

use std::collections::HashMap;

use plan::{
    check_range, confirmation_matches, crc32, disk_list, esp_partition, fat_plan, first_partition,
    data_volume, format_esp, gpt_entries, gpt_entries_lba, gpt_header, gpt_table_bytes,
    open_dir, pick, plan, read_dir, root_directory, write_gpt, DirEntry, GptError, PickError,
    PlanError, PortReport, RangeError, SectorReader, SectorSink, FAT16_ROOT,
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


/// Minimal FAT16 ESP builder with the same geometry as the ISO El Torito
/// image: 16 MiB, 4 sectors per cluster, 4 reserved sectors, 2 FATs, 512 root
/// entries and 32 FAT sectors per copy.
fn fat16_esp(part_lba: u64) -> (Memory, plan::FatVolume, Vec<u8>, Vec<u8>) {
    let mut memory = Memory::new();
    let reserved: u64 = 4;
    let fats: u64 = 2;
    let total: u16 = 32_768;
    let spc: u32 = 4;
    let fat_sectors: u16 = 32;
    let root_entries: u16 = 512;
    let mut boot = [0u8; SECTOR_BYTES];
    boot[0] = 0xEB;
    boot[1] = 0x3C;
    boot[2] = 0x90;
    boot[3..11].copy_from_slice(b"ANGELOS ");
    boot[11..13].copy_from_slice(&512u16.to_le_bytes());
    boot[13] = spc as u8;
    boot[14..16].copy_from_slice(&(reserved as u16).to_le_bytes());
    boot[16] = fats as u8;
    boot[17..19].copy_from_slice(&root_entries.to_le_bytes());
    boot[19..21].copy_from_slice(&total.to_le_bytes());
    boot[21] = 0xF8;
    boot[22..24].copy_from_slice(&fat_sectors.to_le_bytes());
    boot[24..26].copy_from_slice(&63u16.to_le_bytes());
    boot[26..28].copy_from_slice(&255u16.to_le_bytes());
    boot[38] = 0x29;
    boot[39..43].copy_from_slice(&0x1234_5678u32.to_le_bytes());
    boot[43..54].copy_from_slice(b"ANGELOS    ");
    boot[54..62].copy_from_slice(b"FAT16   ");
    boot[510] = 0x55;
    boot[511] = 0xAA;
    assert!(memory.write(part_lba, &boot));
    let fat_lba = part_lba + reserved;
    let set_fat = |memory: &mut Memory, fat_lba: u64, cluster: u32, value: u16| {
        let byte = cluster as u64 * 2;
        let lba = fat_lba + byte / 512;
        let mut sector = memory.sector(lba);
        let offset = (byte % 512) as usize;
        sector[offset..offset + 2].copy_from_slice(&value.to_le_bytes());
        memory.sectors.insert(lba, sector);
    };
    for copy in 0..fats {
        let base = fat_lba + copy * fat_sectors as u64;
        set_fat(&mut memory, base, 0, 0xFFF8);
        set_fat(&mut memory, base, 1, 0xFFFF);
        set_fat(&mut memory, base, 2, 0xFFFF);
        set_fat(&mut memory, base, 3, 0xFFFF);
        set_fat(&mut memory, base, 4, 5);
        set_fat(&mut memory, base, 5, 0xFFFF);
        set_fat(&mut memory, base, 6, 0xFFFF);
    }
    let root_lba = part_lba + reserved + fats * fat_sectors as u64;
    let root_sectors = (root_entries as u64 * 32 + 511) / 512;
    let data_lba = root_lba + root_sectors;
    let dir_entry = |sector: &mut [u8; SECTOR_BYTES], slot: usize, name: &[u8; 11], attr: u8, cluster: u16, size: u32| {
        let offset = slot * 32;
        sector[offset..offset + 11].copy_from_slice(name);
        sector[offset + 11] = attr;
        sector[offset + 26..offset + 28].copy_from_slice(&cluster.to_le_bytes());
        sector[offset + 28..offset + 32].copy_from_slice(&size.to_le_bytes());
    };
    let mut root = [0u8; SECTOR_BYTES];
    dir_entry(&mut root, 0, b"EFI        ", 0x10, 2, 0);
    memory.sectors.insert(root_lba, root);
    let cluster_lba = |cluster: u32| data_lba + (cluster as u64 - 2) * spc as u64;
    let mut boot_dir = [0u8; SECTOR_BYTES];
    dir_entry(&mut boot_dir, 0, b"BOOT       ", 0x10, 3, 0);
    memory.sectors.insert(cluster_lba(2), boot_dir);
    let loader: Vec<u8> = (0..2500u32).map(|index| (index % 251) as u8).collect();
    let kernel: Vec<u8> = (0..100u32).map(|index| (index % 239) as u8 ^ 0x5a).collect();
    let mut files = [0u8; SECTOR_BYTES];
    dir_entry(&mut files, 0, b"BOOTX64 EFI", 0x20, 4, loader.len() as u32);
    dir_entry(&mut files, 1, b"KERNEL  ELF", 0x20, 6, kernel.len() as u32);
    memory.sectors.insert(cluster_lba(3), files);
    // Loader spans clusters 4 and 5; kernel sits in cluster 6.
    let mut loader_sector = 0usize;
    for chunk_index in 0..2usize {
        let start = chunk_index * 2048;
        let end = (start + 2048).min(loader.len());
        for sector_index in 0..((end - start + 511) / 512) {
            let mut sector = [0u8; SECTOR_BYTES];
            let from = start + sector_index * 512;
            let to = (from + 512).min(end);
            sector[..to - from].copy_from_slice(&loader[from..to]);
            memory
                .sectors
                .insert(cluster_lba(4 + chunk_index as u32) + sector_index as u64, sector);
            loader_sector += 1;
        }
    }
    let _ = loader_sector;
    let mut sector = [0u8; SECTOR_BYTES];
    sector[..kernel.len()].copy_from_slice(&kernel);
    memory.sectors.insert(cluster_lba(6), sector);
    let _ = (data_lba, spc);
    let volume = plan::parse_fat(&boot, part_lba).expect("FAT16 BPB must parse");
    (memory, volume, loader, kernel)
}

#[test]
fn fat16_esp_reads_boot_files_and_directories() {
    let part_lba = 160u64;
    let (mut memory, volume, loader, kernel) = fat16_esp(part_lba);
    assert!(volume.fat16);
    assert_eq!(volume.clusters, 8167);
    assert_eq!(volume.data_lba, part_lba + 4 + 64 + 32);
    assert_eq!(volume.root_lba, part_lba + 4 + 64);
    assert_eq!(root_directory(&volume), FAT16_ROOT);
    assert_eq!(open_dir(&volume, &mut memory, ""), Some(FAT16_ROOT));
    let root = list_dir(&volume, &mut memory, FAT16_ROOT);
    assert_eq!(root.len(), 1);
    assert_eq!(&root[0].name, b"EFI        ");
    assert_eq!(open_dir(&volume, &mut memory, "EFI/BOOT"), Some(3));

    let loader_entry = plan::open_path(&volume, &mut memory, plan::LOADER_PATH).expect("loader");
    let kernel_entry = plan::open_path(&volume, &mut memory, plan::KERNEL_PATH).expect("kernel");
    assert_eq!(loader_entry.size as usize, loader.len());
    assert_eq!(loader_entry.cluster, 4);
    assert_eq!(kernel_entry.cluster, 6);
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
        plan::file_checksum(&volume, &mut memory, &loader_entry),
        Some((loader.len() as u32, crc32(&loader)))
    );
}

#[test]
fn fat16_rejects_fat12_geometry_and_damaged_bpb() {
    let (_, volume, _, _) = fat16_esp(160);
    let mut boot = [0u8; SECTOR_BYTES];
    boot[510] = 0x55;
    boot[511] = 0xAA;
    boot[11..13].copy_from_slice(&512u16.to_le_bytes());
    boot[13] = 1;
    boot[14..16].copy_from_slice(&1u16.to_le_bytes());
    boot[16] = 2;
    boot[17..19].copy_from_slice(&224u16.to_le_bytes());
    boot[19..21].copy_from_slice(&2880u16.to_le_bytes());
    boot[22..24].copy_from_slice(&9u16.to_le_bytes());
    assert_eq!(plan::parse_fat(&boot, 0), None, "FAT12 must be refused");
    let mut good = [0u8; SECTOR_BYTES];
    good[510] = 0x55;
    good[511] = 0xAA;
    good[11..13].copy_from_slice(&512u16.to_le_bytes());
    good[13] = 4;
    good[14..16].copy_from_slice(&4u16.to_le_bytes());
    good[16] = 2;
    good[17..19].copy_from_slice(&512u16.to_le_bytes());
    good[19..21].copy_from_slice(&32768u16.to_le_bytes());
    good[22..24].copy_from_slice(&32u16.to_le_bytes());
    assert!(plan::parse_fat(&good, 160).is_some());
    assert!(volume.fat16);
}

#[test]
fn gpt_table_geometry_handles_large_iso_tables() {
    let layout = plan(256 * 1024 * 2).expect("256 MiB must plan");
    let entries = gpt_entries(&layout, &GUID);
    let header = gpt_header(&layout, &GUID, crc32(&entries), true);
    assert_eq!(gpt_table_bytes(&header), Some(plan::GPT_TABLE_BYTES));
    assert_eq!(gpt_entries_lba(&header), Some(2));
    let mut iso = header;
    iso[80..84].copy_from_slice(&248u32.to_le_bytes());
    iso[84..88].copy_from_slice(&128u32.to_le_bytes());
    assert_eq!(gpt_table_bytes(&iso), Some(248 * 128));
    let mut huge = header;
    huge[80..84].copy_from_slice(&100_000u32.to_le_bytes());
    assert_eq!(gpt_table_bytes(&huge), None);
    let mut zero = header;
    zero[80..84].copy_from_slice(&0u32.to_le_bytes());
    assert_eq!(gpt_table_bytes(&zero), None);
    let mut bad_lba = header;
    bad_lba[72..80].copy_from_slice(&1u64.to_le_bytes());
    assert_eq!(gpt_entries_lba(&bad_lba), None);
}

#[test]
fn angeldata_partition_geometry_and_bounds() {
    let layout = plan(128 * 1024 * 2).expect("128 MiB must plan");
    let (base, sectors, blocks) = data_volume(&layout, 2048, 4096, 100).expect("volume fits");
    assert_eq!(layout.esp_start, 2048);
    assert_eq!(layout.esp_end, 133_119);
    assert_eq!(layout.data_start, 133_120);
    assert_eq!(base, layout.data_start + 2048);
    assert_eq!(sectors, layout.data_end - layout.data_start + 1 - 2048);
    assert_eq!(blocks, 4096, "capped at the kernel's 16 MiB volume");
    assert_eq!(data_volume(&layout, 2048, 4096, 5000), None, "too few blocks refused");
    let big = plan(1024 * 1024 * 2).expect("1 GiB must plan");
    let (_, _, big_blocks) = data_volume(&big, 2048, 4096, 100).expect("1 GiB volume fits");
    assert_eq!(big_blocks, 4096);
    let entries = gpt_entries(&big, &GUID);
    let named = &entries[128..256];
    let expected_name: Vec<u8> = "AngelData"
        .encode_utf16()
        .flat_map(|unit| unit.to_le_bytes())
        .collect();
    assert_eq!(&named[56..56 + expected_name.len()], expected_name.as_slice());
}

fn nvme_report(namespace: u32, sectors: u64) -> plan::NvmeReport {
    let mut report = plan::NvmeReport::EMPTY;
    report.namespace = namespace;
    report.present = true;
    report.model[..14].copy_from_slice(b"QEMU NVMe Ctrl");
    report.model_len = 14;
    report.sectors = sectors;
    report.lba_size = 512;
    report
}

#[test]
fn mixed_list_keeps_sata_then_nvme_indices_and_labels() {
    let ports = Ports::boot_and_target();
    let nvme = nvme_report(1, 1024 * 1024 * 2);
    let (list, count) = plan::mixed_disk_list(&ports, &[0], &[nvme], &[]);
    assert_eq!(count, 3);
    assert_eq!(list[0].kind, plan::DiskKind::Sata);
    assert_eq!(list[0].kind_label(), "sata");
    assert_eq!(list[0].index, 0);
    assert!(list[0].boot);
    assert_eq!(list[1].kind, plan::DiskKind::Sata);
    assert_eq!(list[1].index, 1);
    assert_eq!(list[1].port, 1);
    assert_eq!(list[2].kind, plan::DiskKind::Nvme);
    assert_eq!(list[2].kind_label(), "nvme");
    assert_eq!(list[2].index, 2);
    assert_eq!(list[2].port, 1);
    assert_eq!(list[2].model_str(), b"QEMU NVMe Ctrl");
    assert!(!list[2].boot);

    let target = pick(&list[..count], 2).expect("non-boot NVMe namespace is a target");
    assert_eq!(target.kind, plan::DiskKind::Nvme);
    assert_eq!(target.mib(), 1024);
    assert_eq!(target.gib_part(), (1, 0));
    assert_eq!(pick(&list[..count], 0), Err(PickError::BootDisk));
}

#[test]
fn nvme_boot_and_small_namespaces_are_refused() {
    let ports: [PortReport; 0] = [];
    let boot = nvme_report(1, 256 * 1024 * 2);
    let (list, count) = plan::mixed_disk_list(&ports, &[], &[boot], &[1]);
    assert_eq!(count, 1);
    assert!(list[0].boot);
    assert_eq!(pick(&list[..count], 0), Err(PickError::BootDisk));

    let small = nvme_report(1, 64 * 1024 * 2);
    let (list, count) = plan::mixed_disk_list(&ports, &[], &[small], &[]);
    assert_eq!(count, 1);
    assert_eq!(
        pick(&list[..count], 0),
        Err(PickError::TooSmall {
            sectors: 64 * 1024 * 2,
            needed: 128 * 1024 * 2,
        })
    );

    let mut bad_lba = nvme_report(1, 256 * 1024 * 2);
    bad_lba.lba_size = 4096;
    let (_, count) = plan::mixed_disk_list(&ports, &[], &[bad_lba], &[]);
    assert_eq!(count, 0, "a non-512-byte namespace is not writable");
}

#[test]
fn nvme_guid_differs_from_sata_for_the_same_unit() {
    let sata = plan::disk_guid(1, 256 * 1024 * 2, 0x1234_5678);
    let sata_kind = plan::disk_guid_kind(plan::DiskKind::Sata, 1, 256 * 1024 * 2, 0x1234_5678);
    let nvme = plan::disk_guid_kind(plan::DiskKind::Nvme, 1, 256 * 1024 * 2, 0x1234_5678);
    assert_eq!(sata, sata_kind);
    assert_ne!(sata, nvme);
}

#[test]
fn nvme_esp_written_in_steps_reads_back_both_files() {
    let layout = plan(256 * 1024 * 2).expect("256 MiB NVMe namespace must plan");
    let loader: Vec<u8> = (0..900u32).map(|index| (index % 241) as u8).collect();
    let kernel: Vec<u8> = (0..6000u32)
        .map(|index| (index % 229) as u8 ^ 0x3c)
        .collect();
    let fat = fat_plan(loader.len(), kernel.len()).expect("files must fit");
    let mut memory = Memory::new();
    write_gpt(&layout, &GUID, &mut memory).expect("GPT must be written");
    plan::format_esp_layout(&fat, &mut memory, 0x1234_5678).expect("ESP layout must write");
    plan::format_esp_file(&fat, &mut memory, fat.loader_start(), &loader)
        .expect("loader must write");
    plan::format_esp_file(&fat, &mut memory, fat.kernel_start(), &kernel)
        .expect("kernel must write");

    let volume = plan::parse_fat(&memory.sector(plan::ESP_START_LBA), plan::ESP_START_LBA)
        .expect("the BPB must parse");
    let loader_entry = plan::open_path(&volume, &mut memory, plan::LOADER_PATH).expect("loader");
    let kernel_entry = plan::open_path(&volume, &mut memory, plan::KERNEL_PATH).expect("kernel");
    let mut loader_back = vec![0u8; loader.len()];
    assert_eq!(
        plan::read_file(&volume, &mut memory, &loader_entry, &mut loader_back),
        Ok(loader.len())
    );
    assert_eq!(loader_back, loader);
    let mut kernel_back = vec![0u8; kernel.len()];
    assert_eq!(
        plan::read_file(&volume, &mut memory, &kernel_entry, &mut kernel_back),
        Ok(kernel.len())
    );
    assert_eq!(kernel_back, kernel);
}

#[test]
fn existing_esp_file_can_be_staged_and_replaced_without_touching_kernel() {
    let loader = vec![0x11u8; 700];
    let kernel: Vec<u8> = (0..5000u32).map(|index| (index % 251) as u8).collect();
    let fat = fat_plan(loader.len(), kernel.len()).expect("files must fit");
    let mut memory = Memory::new();
    plan::format_esp_layout(&fat, &mut memory, 0x1234_5678).expect("layout");
    plan::format_esp_file(&fat, &mut memory, fat.loader_start(), &loader).expect("loader");
    plan::format_esp_file(&fat, &mut memory, fat.kernel_start(), &kernel).expect("kernel");

    let volume = plan::parse_fat(&memory.sector(plan::ESP_START_LBA), plan::ESP_START_LBA)
        .expect("BPB");
    let boot = plan::open_dir(&volume, &mut memory, "EFI/BOOT").expect("EFI/BOOT");
    let new_name = plan::short_name(b"KERNEL.NEW").unwrap();
    let marker_name = plan::short_name(b"UPDATE.STA").unwrap();
    let image: Vec<u8> = (0..9000u32).map(|index| (index % 239) as u8 ^ 0x5a).collect();
    let marker = b"version=1\nstate=pending\nattempts=0\nsize=9000\nsha256=0000000000000000000000000000000000000000000000000000000000000000\n";

    plan::write_file(&volume, &mut memory, boot, &new_name, &image).expect("stage new");
    plan::write_file(&volume, &mut memory, boot, &marker_name, marker).expect("write marker");

    let entry = plan::open_path(&volume, &mut memory, "EFI/BOOT/KERNEL.NEW").expect("new file");
    assert_eq!(entry.size as usize, image.len());
    let mut read_back = vec![0u8; image.len()];
    assert_eq!(plan::read_file(&volume, &mut memory, &entry, &mut read_back), Ok(image.len()));
    assert_eq!(read_back, image);
    let marker_entry = plan::open_path(&volume, &mut memory, "EFI/BOOT/UPDATE.STA").expect("marker");
    let mut marker_back = vec![0u8; marker.len()];
    assert_eq!(
        plan::read_file(&volume, &mut memory, &marker_entry, &mut marker_back),
        Ok(marker.len())
    );
    assert_eq!(marker_back, marker);

    // The running kernel stays byte for byte intact.
    let old_entry = plan::open_path(&volume, &mut memory, plan::KERNEL_PATH).expect("old kernel");
    let mut old_back = vec![0u8; kernel.len()];
    assert_eq!(plan::read_file(&volume, &mut memory, &old_entry, &mut old_back), Ok(kernel.len()));
    assert_eq!(old_back, kernel);

    // Replacing the staged file with a shorter one updates the entry and frees
    // the previous chain: a repeated update does not leak space.
    let shorter = b"second staged image";
    let free_before = {
        let mut free = 0usize;
        for cluster in 2..(volume.clusters + 2) {
            let offset = cluster as usize * 4;
            let sector = memory.sector(volume.fat_lba + (offset / 512) as u64);
            let slot = offset % 512;
            let value = u32::from_le_bytes([sector[slot], sector[slot + 1], sector[slot + 2], sector[slot + 3]]) & 0x0FFF_FFFF;
            if value == 0 {
                free += 1;
            }
        }
        free
    };
    plan::write_file(&volume, &mut memory, boot, &new_name, shorter).expect("replace new");
    let entry = plan::open_path(&volume, &mut memory, "EFI/BOOT/KERNEL.NEW").expect("new file");
    assert_eq!(entry.size as usize, shorter.len());
    let mut short_back = vec![0u8; shorter.len()];
    assert_eq!(plan::read_file(&volume, &mut memory, &entry, &mut short_back), Ok(shorter.len()));
    assert_eq!(short_back, shorter);
    let free_after = {
        let mut free = 0usize;
        for cluster in 2..(volume.clusters + 2) {
            let offset = cluster as usize * 4;
            let sector = memory.sector(volume.fat_lba + (offset / 512) as u64);
            let slot = offset % 512;
            let value = u32::from_le_bytes([sector[slot], sector[slot + 1], sector[slot + 2], sector[slot + 3]]) & 0x0FFF_FFFF;
            if value == 0 {
                free += 1;
            }
        }
        free
    };
    let clusters_used = (image.len() + 511) / 512;
    assert!(free_after >= free_before + clusters_used - 2, "old KERNEL.NEW chain must be freed");
}
