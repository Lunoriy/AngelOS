//! Parser fuzzing with a deterministic generator.
//!
//! Two phases: random images, and mutations of a valid image. Every case is fed
//! to `Volume::mount` and to the offline `check`. The test asserts that neither
//! panics and that the memory the parser allocates stays bounded, whatever the
//! image claims about itself.
//!
//! The generator is a fixed-seed xorshift: no network, no corpus, no
//! `cargo-fuzz`, and every run reproduces the same cases.
//!
//! The counting allocator at the top of this file is test instrumentation. The
//! library itself contains no `unsafe`.

use angelfs::ramdisk::RamDisk;
use angelfs::{check, BlockDevice, Volume, BLOCK_SIZE, MIN_BLOCKS, SECTOR_SIZE};
use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::atomic::{AtomicUsize, Ordering};

struct Counting;

static LIVE: AtomicUsize = AtomicUsize::new(0);
static PEAK: AtomicUsize = AtomicUsize::new(0);
static LARGEST: AtomicUsize = AtomicUsize::new(0);

unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let pointer = System.alloc(layout);
        if !pointer.is_null() {
            let live = LIVE.fetch_add(layout.size(), Ordering::Relaxed) + layout.size();
            PEAK.fetch_max(live, Ordering::Relaxed);
            LARGEST.fetch_max(layout.size(), Ordering::Relaxed);
        }
        pointer
    }

    unsafe fn dealloc(&self, pointer: *mut u8, layout: Layout) {
        LIVE.fetch_sub(layout.size(), Ordering::Relaxed);
        System.dealloc(pointer, layout);
    }
}

#[global_allocator]
static ALLOCATOR: Counting = Counting;

/// Fixed-seed xorshift64*, so a failure can be reproduced exactly.
struct Rng(u64);

impl Rng {
    fn new(seed: u64) -> Self {
        Self(seed | 1)
    }

    fn next(&mut self) -> u64 {
        let mut state = self.0;
        state ^= state >> 12;
        state ^= state << 25;
        state ^= state >> 27;
        self.0 = state;
        state.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }

    fn below(&mut self, limit: usize) -> usize {
        if limit == 0 {
            0
        } else {
            (self.next() % limit as u64) as usize
        }
    }

    fn byte(&mut self) -> u8 {
        (self.next() >> 33) as u8
    }
}

const RANDOM_CASES: usize = 900;
const MUTATION_CASES: usize = 900;

/// Peak memory the parser may use for one image, and the largest single
/// allocation it may ask for. Both are far above what the format needs (32 KiB
/// for the block map at most); a runaway allocation fails the test.
const PEAK_BUDGET: usize = 32 * 1024 * 1024;
const SINGLE_BUDGET: usize = 8 * 1024 * 1024;

/// Load an arbitrary byte image into the RAM device.
fn disk_from(bytes: &[u8]) -> RamDisk {
    let sectors = bytes.len() / SECTOR_SIZE;
    let mut disk = RamDisk::new(sectors as u64);
    for index in 0..sectors {
        disk.write_sector(
            index as u64,
            &bytes[index * SECTOR_SIZE..(index + 1) * SECTOR_SIZE],
        )
        .expect("load sector");
    }
    disk
}

#[test]
fn parser_fuzz_never_panics_and_stays_within_budget() {
    let mut rng = Rng::new(0x0000_A6E1_F00D_5EED);
    let mut cases = 0usize;
    let mut mountable = 0usize;

    // Phase 1: random images with a plausible size.
    for _ in 0..RANDOM_CASES {
        let blocks = MIN_BLOCKS as usize + rng.below(256);
        let mut bytes = vec![0u8; blocks * BLOCK_SIZE];
        for chunk in bytes.chunks_mut(8) {
            let value = rng.next().to_le_bytes();
            chunk.copy_from_slice(&value[..chunk.len()]);
        }
        let mut disk = disk_from(&bytes);
        if Volume::mount(disk.snapshot()).is_ok() {
            mountable += 1;
        }
        let _ = check(&mut disk);
        cases += 1;
    }

    // Phase 2: random mutations of a valid, populated image.
    let seed_image = {
        let mut disk = RamDisk::new(128 * 8);
        Volume::format(&mut disk, 128).expect("format seed image");
        let mut volume = Volume::mount(disk).expect("mount seed image");
        volume.mkdir("/etc", 0, 0, 0o755).expect("mkdir");
        volume.create_file("/etc/hostname", 0, 0, 0o644).expect("create");
        volume.write_file("/etc/hostname", b"angel").expect("write");
        volume.mkdir("/home", 0, 0, 0o755).expect("mkdir");
        volume.create_file("/home/readme", 1000, 1000, 0o644).expect("create");
        volume
            .write_file("/home/readme", &vec![0x5Au8; 9000])
            .expect("write");
        volume.sync().expect("sync");
        volume.into_device()
    };
    for _ in 0..MUTATION_CASES {
        let mut bytes = seed_image.raw().to_vec();
        let flips = 1 + rng.below(6);
        for _ in 0..flips {
            let index = rng.below(bytes.len());
            let value = rng.byte();
            match rng.below(4) {
                0 => bytes[index] ^= value | 1,
                1 => bytes[index] = value,
                2 => bytes[index] = 0,
                _ => bytes[index] = 0xFF,
            }
        }
        // Every tenth case is truncated as well, which is what a half-written
        // image or a short partition looks like.
        if rng.below(10) == 0 {
            let sectors = 1 + rng.below(bytes.len() / SECTOR_SIZE);
            bytes.truncate(sectors * SECTOR_SIZE);
        }
        let mut disk = disk_from(&bytes);
        if Volume::mount(disk.snapshot()).is_ok() {
            mountable += 1;
        }
        let _ = check(&mut disk);
        cases += 1;
    }

    let peak = PEAK.load(Ordering::Relaxed);
    let largest = LARGEST.load(Ordering::Relaxed);
    println!(
        "[angelfs] fuzz: {} cases ({} random, {} mutated), {} mountable, peak {} KiB, largest allocation {} KiB",
        cases,
        RANDOM_CASES,
        MUTATION_CASES,
        mountable,
        peak / 1024,
        largest / 1024
    );
    assert_eq!(cases, RANDOM_CASES + MUTATION_CASES);
    assert!(
        peak <= PEAK_BUDGET,
        "peak allocation {} bytes exceeds the {} byte budget",
        peak,
        PEAK_BUDGET
    );
    assert!(
        largest <= SINGLE_BUDGET,
        "single allocation {} bytes exceeds the {} byte budget",
        largest,
        SINGLE_BUDGET
    );
}
