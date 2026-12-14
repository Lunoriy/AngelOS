//! The offline checker entry point and the RAM device the self-test uses.

use alloc::format;
use alloc::string::String;

use super::*;

/// Offline checker. Reads both superblock slots, verifies every metadata
/// block checksum of the newest readable snapshot, walks the directory tree,
/// and compares the free-space bitmap with the blocks actually in use.
pub fn check<D: BlockDevice>(dev: &mut D) -> CheckReport {
    let mut report = CheckReport::empty();
    let block_a = match read_block(dev, 0) {
        Ok(block) => block,
        Err(_) => {
            issue(
                &mut report.issues,
                "superblock unreadable",
                0,
                0,
                String::from("block 0 could not be read"),
            );
            return report;
        }
    };
    let block_b = match read_block(dev, 1) {
        Ok(block) => block,
        Err(_) => {
            issue(
                &mut report.issues,
                "superblock unreadable",
                1,
                0,
                String::from("block 1 could not be read"),
            );
            return report;
        }
    };
    report.slot_a = parse_superblock(&block_a, 0);
    report.slot_b = parse_superblock(&block_b, 1);
    if report.slot_a.is_none() && block_a[0..8] == MAGIC {
        issue(
            &mut report.issues,
            "superblock slot A damaged",
            0,
            0,
            String::from("slot A has the magic but no valid version or checksum"),
        );
    }
    if report.slot_b.is_none() && block_b[0..8] == MAGIC {
        issue(
            &mut report.issues,
            "superblock slot B damaged",
            1,
            0,
            String::from("slot B has the magic but no valid version or checksum"),
        );
    }

    let mut candidates: [(u8, u32); 2] = [(0, 0); 2];
    let mut count = 0usize;
    if let Some(superblock) = report.slot_a {
        candidates[count] = (0, superblock.generation);
        count += 1;
    }
    if let Some(superblock) = report.slot_b {
        candidates[count] = (1, superblock.generation);
        count += 1;
    }
    if count == 2 && candidates[1].1 > candidates[0].1 {
        candidates.swap(0, 1);
    }
    if count == 0 {
        issue(
            &mut report.issues,
            "volume has no valid superblock",
            0,
            0,
            String::from("both superblock slots are damaged"),
        );
        return report;
    }
    let newest = candidates[0].1;
    report.total_blocks = report
        .slot_a
        .or(report.slot_b)
        .map(|superblock| superblock.total_blocks)
        .unwrap_or(0);

    let mut index = 0usize;
    let mut analysis: Option<Analysis> = None;
    while index < count {
        let (slot, generation) = candidates[index];
        match read_snapshot(dev, slot, generation) {
            Ok(snapshot) => {
                let result = analyze(&snapshot, report.total_blocks);
                report.active_slot = slot;
                report.generation = generation;
                report.recovered_from_previous = generation != newest
                    || (report.slot_a.is_none() && block_a[0..8] == MAGIC)
                    || (report.slot_b.is_none() && block_b[0..8] == MAGIC);
                report.inodes_used = result.inodes_used;
                report.reachable_inodes = result.reachable_inodes;
                report.files = result.files;
                report.dirs = result.dirs;
                report.max_depth = result.max_depth;
                report.blocks_used_by_metadata = result.blocks_used_by_metadata;
                report.blocks_used_by_data = result.blocks_used_by_data;
                report.blocks_free_in_bitmap = result.blocks_free_in_bitmap;
                analysis = Some(result);
                break;
            }
            Err(error) => {
                issue(
                    &mut report.issues,
                    "metadata snapshot unreadable",
                    snapshot_base(slot),
                    0,
                    format!("slot {} generation {}: {}", slot, generation, error.reason()),
                );
            }
        }
        index += 1;
    }
    if let Some(result) = analysis {
        report.blocks_free_declared = if report.active_slot == 0 {
            report.slot_a.map(|item| item.free_blocks).unwrap_or(0)
        } else {
            report.slot_b.map(|item| item.free_blocks).unwrap_or(0)
        };
        report.issues.extend(result.issues);
    }
    report
}

/// Minimal in-memory block device. Used by the kernel self-test and by the
/// host tests; it can simulate a power loss after a fixed number of sector
/// writes, which is how the crash matrix is exercised.
pub mod ramdisk {
    use super::{BlockDevice, Error, SECTOR_SIZE};
    use alloc::vec;
    use alloc::vec::Vec;

    /// RAM-backed device with optional write-count crash injection.
    pub struct RamDisk {
        data: Vec<u8>,
        writes: usize,
        crash_at: Option<usize>,
        flushes: usize,
    }

    impl RamDisk {
        /// Blank device of `sectors` 512-byte sectors.
        pub fn new(sectors: u64) -> Self {
            Self {
                data: vec![0u8; sectors as usize * SECTOR_SIZE],
                writes: 0,
                crash_at: None,
                flushes: 0,
            }
        }

        /// Copy the media, including the write counter and crash setting.
        pub fn snapshot(&self) -> Self {
            Self {
                data: self.data.clone(),
                writes: self.writes,
                crash_at: self.crash_at,
                flushes: self.flushes,
            }
        }

        /// Accept `count` sector writes, then drop every later write. Reads see
        /// the media as it was at the moment of the simulated power loss.
        pub fn crash_after(&mut self, count: usize) {
            self.crash_at = Some(count);
            self.writes = 0;
        }

        pub fn clear_crash(&mut self) {
            self.crash_at = None;
            self.writes = 0;
        }

        /// Sector writes accepted so far.
        pub fn writes(&self) -> usize {
            self.writes
        }

        pub fn flushes(&self) -> usize {
            self.flushes
        }

        /// Flip one byte, for the malformed-input tests.
        pub fn corrupt(&mut self, lba: u64, offset: usize) {
            let index = lba as usize * SECTOR_SIZE + offset;
            if index < self.data.len() {
                self.data[index] ^= 0x5A;
            }
        }

        /// Overwrite one byte, for the malformed-input tests.
        pub fn poke(&mut self, lba: u64, offset: usize, value: u8) {
            let index = lba as usize * SECTOR_SIZE + offset;
            if index < self.data.len() {
                self.data[index] = value;
            }
        }

        pub fn byte(&self, lba: u64, offset: usize) -> u8 {
            let index = lba as usize * SECTOR_SIZE + offset;
            self.data.get(index).copied().unwrap_or(0)
        }

        pub fn raw(&self) -> &[u8] {
            &self.data
        }
    }

    impl BlockDevice for RamDisk {
        fn sector_count(&self) -> u64 {
            (self.data.len() / SECTOR_SIZE) as u64
        }

        fn read_sector(&mut self, lba: u64, out: &mut [u8]) -> Result<(), Error> {
            if out.len() != SECTOR_SIZE {
                return Err(Error::Io);
            }
            let start = lba as usize * SECTOR_SIZE;
            if start + SECTOR_SIZE > self.data.len() {
                return Err(Error::Io);
            }
            out.copy_from_slice(&self.data[start..start + SECTOR_SIZE]);
            Ok(())
        }

        fn write_sector(&mut self, lba: u64, data: &[u8]) -> Result<(), Error> {
            if data.len() != SECTOR_SIZE {
                return Err(Error::Io);
            }
            let start = lba as usize * SECTOR_SIZE;
            if start + SECTOR_SIZE > self.data.len() {
                return Err(Error::Io);
            }
            if let Some(limit) = self.crash_at {
                if self.writes >= limit {
                    // Power loss: the write never reaches the media.
                    self.writes += 1;
                    return Ok(());
                }
            }
            self.data[start..start + SECTOR_SIZE].copy_from_slice(data);
            self.writes += 1;
            Ok(())
        }

        fn flush(&mut self) -> Result<(), Error> {
            if let Some(limit) = self.crash_at {
                if self.writes >= limit {
                    return Ok(());
                }
            }
            self.flushes += 1;
            Ok(())
        }
    }
}
