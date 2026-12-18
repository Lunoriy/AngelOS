//! Host tests for the AngelFS page cache: fill on miss, LRU eviction,
//! truncate and unlink invalidation, and dirty-page write-back.

mod common;

use angelfs::ramdisk::RamDisk;
use angelfs::{BlockDevice, Error, Volume, BLOCK_SIZE, MAX_FILE_BYTES, PAGE_CACHE_PAGES};
use common::{fresh_ram_disk, TEST_BLOCKS};

struct CountingDisk {
    inner: RamDisk,
    reads: usize,
}

impl CountingDisk {
    fn new(inner: RamDisk) -> Self {
        Self { inner, reads: 0 }
    }
}

impl BlockDevice for CountingDisk {
    fn sector_count(&self) -> u64 {
        self.inner.sector_count()
    }

    fn read_sector(&mut self, lba: u64, out: &mut [u8]) -> Result<(), Error> {
        self.reads += 1;
        self.inner.read_sector(lba, out)
    }

    fn write_sector(&mut self, lba: u64, data: &[u8]) -> Result<(), Error> {
        self.inner.write_sector(lba, data)
    }

    fn flush(&mut self) -> Result<(), Error> {
        self.inner.flush()
    }
}

fn payload(blocks: usize) -> Vec<u8> {
    let mut data = vec![0u8; blocks * BLOCK_SIZE];
    for (index, byte) in data.iter_mut().enumerate() {
        *byte = ((index / BLOCK_SIZE + index % 251) % 256) as u8;
    }
    data
}

#[test]
fn cache_fills_on_miss_and_serves_the_second_read() {
    let mut disk = fresh_ram_disk();
    let mut volume = Volume::mount(&mut disk).expect("mount fresh image");
    let data = payload(2);
    volume.create_file("/data", 0, 0, 0o644).expect("create");
    volume.write_file("/data", &data).expect("write");
    volume.sync().expect("sync");
    volume.into_device();

    let mut volume = Volume::mount(CountingDisk::new(disk)).expect("remount");
    assert_eq!(volume.cache_stats().pages_used, 0);
    let before = volume.device().reads;
    assert_eq!(volume.read_file("/data").expect("first read"), data);
    let after_first = volume.device().reads;
    assert!(after_first > before, "first read must fill the cache from disk");
    let stats = volume.cache_stats();
    assert_eq!(stats.misses, 2);
    assert_eq!(stats.hits, 0);
    assert_eq!(stats.pages_used, 2);
    assert_eq!(stats.dirty_pages, 0);

    assert_eq!(volume.read_file("/data").expect("second read"), data);
    assert_eq!(
        volume.device().reads,
        after_first,
        "second read must not touch the block device"
    );
    let stats = volume.cache_stats();
    assert_eq!(stats.hits, 2);
    assert_eq!(stats.misses, 2);
}

#[test]
fn cache_evicts_least_recently_used_pages() {
    let disk = fresh_ram_disk();
    let mut volume = Volume::mount(disk).expect("mount");
    volume.create_file("/big", 0, 0, 0o644).expect("create big");
    let big = payload(MAX_FILE_BYTES / BLOCK_SIZE);
    volume.write_file("/big", &big).expect("write big");
    volume.sync().expect("sync big");
    assert_eq!(volume.cache_stats().pages_used, PAGE_CACHE_PAGES);
    assert_eq!(volume.cache_stats().dirty_pages, 0);

    // Make page 0 the most recently used page, then fill two more pages.
    let mut probe = [0u8; BLOCK_SIZE];
    let before_hits = volume.cache_stats().hits;
    assert_eq!(
        volume.read_at("/big", 0, &mut probe).expect("touch page 0"),
        BLOCK_SIZE
    );
    assert_eq!(volume.cache_stats().hits, before_hits + 1);

    volume.create_file("/small", 0, 0, 0o644).expect("create small");
    let small = payload(2);
    volume.write_file("/small", &small).expect("write small");
    let stats = volume.cache_stats();
    assert_eq!(stats.pages_used, PAGE_CACHE_PAGES);
    assert!(stats.evictions >= 2, "bound must evict old pages");
    assert_eq!(stats.dirty_pages, 2);

    // Page 0 was touched and must still be cached; the two pages written next
    // took the older slots instead.
    let hits = volume.cache_stats().hits;
    let misses = volume.cache_stats().misses;
    assert_eq!(
        volume.read_at("/big", 0, &mut probe).expect("read page 0"),
        BLOCK_SIZE
    );
    assert_eq!(&probe[..], &big[..BLOCK_SIZE]);
    assert_eq!(volume.cache_stats().hits, hits + 1);
    assert_eq!(volume.cache_stats().misses, misses);
    assert_eq!(volume.read_file("/small").expect("read small"), small);
}

#[test]
fn dirty_eviction_writes_back_pages() {
    let disk = fresh_ram_disk();
    let mut volume = Volume::mount(disk).expect("mount");
    volume.create_file("/a", 0, 0, 0o644).expect("create a");
    let a = payload(MAX_FILE_BYTES / BLOCK_SIZE);
    volume.write_file("/a", &a).expect("write a");
    assert_eq!(volume.cache_stats().dirty_pages, PAGE_CACHE_PAGES);
    assert_eq!(volume.cache_stats().writebacks, 0);

    volume.create_file("/b", 0, 0, 0o644).expect("create b");
    let b = payload(1);
    volume.write_file("/b", &b).expect("write b");
    let stats = volume.cache_stats();
    assert!(stats.evictions >= 1);
    assert!(stats.writebacks >= 1, "dirty victim must be written back");
    assert_eq!(stats.pages_used, PAGE_CACHE_PAGES);

    volume.sync().expect("sync");
    let disk = volume.into_device();
    let mut reopened = Volume::mount(disk).expect("remount");
    assert_eq!(reopened.read_file("/a").expect("read a"), a);
    assert_eq!(reopened.read_file("/b").expect("read b"), b);
    assert!(reopened.check().clean());
}

#[test]
fn dirty_page_flush_survives_a_fresh_mount() {
    let disk = fresh_ram_disk();
    let mut volume = Volume::mount(disk).expect("mount");
    volume.create_file("/dirty", 0, 0, 0o644).expect("create");
    let data = payload(2);
    volume.write_file("/dirty", &data).expect("write");
    let stats = volume.cache_stats();
    assert_eq!(stats.pages_used, 2);
    assert_eq!(stats.dirty_pages, 2);
    assert_eq!(stats.writebacks, 0);

    volume.sync().expect("sync");
    let stats = volume.cache_stats();
    assert_eq!(stats.dirty_pages, 0);
    assert!(stats.writebacks >= 2);
    let disk = volume.into_device();

    let mut reopened = Volume::mount(disk).expect("fresh mount");
    assert_eq!(reopened.read_file("/dirty").expect("read"), data);
    assert!(reopened.check().clean());
}

#[test]
fn truncate_drops_inode_pages_and_grows_with_zeros() {
    let mut disk = RamDisk::new(TEST_BLOCKS as u64 * 8);
    Volume::format(&mut disk, TEST_BLOCKS).expect("format");
    let mut volume = Volume::mount(disk).expect("mount");
    let initial_free = volume.info().free_blocks;
    volume.create_file("/trim", 0, 0, 0o644).expect("create");
    let original = payload(12);
    volume.write_file("/trim", &original).expect("write 12 blocks");
    assert_eq!(volume.cache_stats().pages_used, 12);
    assert_eq!(volume.info().free_blocks, initial_free - 13);

    volume.truncate("/trim", 500).expect("shrink");
    assert_eq!(volume.cache_stats().pages_used, 0);
    assert_eq!(volume.cache_stats().dirty_pages, 0);
    assert_eq!(volume.info().free_blocks, initial_free - 1);
    assert_eq!(volume.read_file("/trim").expect("read prefix"), original[..500]);

    let grown = 10 * BLOCK_SIZE + 123;
    volume.truncate("/trim", grown).expect("grow");
    assert_eq!(volume.cache_stats().pages_used, 0);
    assert_eq!(volume.info().free_blocks, initial_free - 12);
    let data = volume.read_file("/trim").expect("read grown");
    assert_eq!(data.len(), grown);
    assert_eq!(&data[..500], &original[..500]);
    assert!(data[500..].iter().all(|byte| *byte == 0));

    let extended = 10 * BLOCK_SIZE + 3000;
    volume
        .truncate("/trim", extended)
        .expect("grow within the last indirect block");
    assert_eq!(volume.cache_stats().pages_used, 0);
    let data = volume.read_file("/trim").expect("read extended");
    assert_eq!(data.len(), extended);
    assert_eq!(&data[..500], &original[..500]);
    assert!(data[500..].iter().all(|byte| *byte == 0));
    volume.sync().expect("sync truncate");
    assert!(volume.check().clean());

    let disk = volume.into_device();
    let mut reopened = Volume::mount(disk).expect("remount after truncate");
    let data = reopened.read_file("/trim").expect("read after remount");
    assert_eq!(data.len(), extended);
    assert_eq!(&data[..500], &original[..500]);
    assert!(data[500..].iter().all(|byte| *byte == 0));
    assert!(reopened.check().clean());
}

#[test]
fn unlink_drops_inode_pages_and_discards_pending_writes() {
    let mut disk = RamDisk::new(TEST_BLOCKS as u64 * 8);
    Volume::format(&mut disk, TEST_BLOCKS).expect("format");
    let mut volume = Volume::mount(disk).expect("mount");
    let initial_free = volume.info().free_blocks;
    volume.create_file("/gone", 0, 0, 0o644).expect("create");
    volume
        .write_file("/gone", &payload(3))
        .expect("write pending pages");
    volume.read_file("/gone").expect("touch pages");
    let stats = volume.cache_stats();
    assert_eq!(stats.pages_used, 3);
    assert_eq!(stats.dirty_pages, 3);

    volume.unlink("/gone").expect("unlink");
    let stats = volume.cache_stats();
    assert_eq!(stats.pages_used, 0);
    assert_eq!(stats.dirty_pages, 0);
    assert_eq!(volume.info().free_blocks, initial_free);
    assert!(volume.check().clean());

    let disk = volume.into_device();
    let mut reopened = Volume::mount(disk).expect("remount after unlink");
    assert!(reopened.read_file("/gone").is_err());
    assert!(reopened.check().clean());
}

#[test]
fn two_writes_to_one_page_merge_and_growth_zeroes_the_gap() {
    let disk = fresh_ram_disk();
    let mut volume = Volume::mount(disk).expect("mount");
    volume.create_file("/merge", 0, 0, 0o644).expect("create");
    volume.write_at("/merge", 0, b"AAAA").expect("first write");
    volume.write_at("/merge", 1000, b"BBBB").expect("second write");
    let mut data = volume.read_file("/merge").expect("read merged page");
    assert_eq!(data.len(), 1004);
    assert_eq!(&data[..4], b"AAAA");
    assert_eq!(&data[1000..], b"BBBB");
    assert!(data[4..1000].iter().all(|byte| *byte == 0));

    let offset = 3 * BLOCK_SIZE + 7;
    volume.write_at("/merge", offset, b"tail").expect("write far");
    data = volume.read_file("/merge").expect("read gap");
    assert_eq!(data.len(), offset + 4);
    assert_eq!(&data[offset..], b"tail");
    assert!(data[1004..offset].iter().all(|byte| *byte == 0));
    volume.sync().expect("sync");
    let disk = volume.into_device();
    let mut reopened = Volume::mount(disk).expect("remount");
    assert_eq!(reopened.read_file("/merge").expect("read"), data);
    assert!(reopened.check().clean());
}
