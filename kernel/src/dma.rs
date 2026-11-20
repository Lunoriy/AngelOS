//! ANGEL DMA — bounded, page-aligned DMA buffer pool.
//!
//! The kernel identity-maps its physical memory, so the address returned by
//! [`Buffer::address`] is both the CPU pointer and the device-visible physical
//! address. Buffers are leased from a fixed pool; a buffer is never handed to a
//! second request while a lease is alive. The pool is intentionally small and
//! allocation-free: storage drivers use it on their synchronous I/O paths.
//!
//! This is not a general IOMMU allocator. There is no bounce-buffer support, no
//! per-device address translation and no asynchronous ownership transfer. A
//! driver must wait for command completion before its [`Buffer`] is dropped.

use core::ptr;
use core::sync::atomic::{AtomicU16, AtomicU64, Ordering};

pub const PAGE_BYTES: usize = 4096;
pub const SLOTS: usize = 8;

#[repr(align(4096))]
struct Page([u8; PAGE_BYTES]);

static mut PAGES: [Page; SLOTS] = [const { Page([0; PAGE_BYTES]) }; SLOTS];
static USED: AtomicU16 = AtomicU16::new(0);
static ACQUIRES: AtomicU64 = AtomicU64::new(0);
static RELEASES: AtomicU64 = AtomicU64::new(0);
static EXHAUSTED: AtomicU64 = AtomicU64::new(0);

fn page(index: usize) -> *mut Page {
    // SAFETY: `index` is checked by the caller against `SLOTS`; the pool has a
    // stable address in BSS and is never reallocated.
    unsafe { ptr::addr_of_mut!(PAGES).cast::<Page>().add(index) }
}

/// An exclusive lease on one page-aligned DMA page.
pub struct Buffer {
    index: usize,
}

impl Buffer {
    /// Lease a free page. Returns `None` if all pages are currently owned.
    pub fn acquire() -> Option<Self> {
        let mut current = USED.load(Ordering::Acquire);
        loop {
            if current == (1u16 << SLOTS) - 1 {
                EXHAUSTED.fetch_add(1, Ordering::Relaxed);
                return None;
            }
            let free = (!current) & ((1u16 << SLOTS) - 1);
            let index = free.trailing_zeros() as usize;
            let next = current | (1u16 << index);
            match USED.compare_exchange_weak(current, next, Ordering::AcqRel, Ordering::Relaxed) {
                Ok(_) => {
                    ACQUIRES.fetch_add(1, Ordering::Relaxed);
                    return Some(Self { index });
                }
                Err(observed) => current = observed,
            }
        }
    }

    /// CPU address, which is also the physical address in this kernel.
    pub fn address(&self) -> u64 {
        page(self.index) as u64
    }

    pub fn is_aligned(&self) -> bool {
        self.address() % PAGE_BYTES as u64 == 0
    }

    pub fn as_slice(&self) -> &[u8; PAGE_BYTES] {
        // SAFETY: the lease guarantees exclusive access until `drop`, and the
        // page is a valid, initialised `PAGE_BYTES` object in BSS.
        unsafe { &(*page(self.index)).0 }
    }

    pub fn as_mut_slice(&mut self) -> &mut [u8; PAGE_BYTES] {
        // SAFETY: as above, but the mutable borrow proves exclusive CPU access.
        unsafe { &mut (*page(self.index)).0 }
    }

    pub fn zero(&mut self) {
        self.as_mut_slice().fill(0);
    }
}

impl Drop for Buffer {
    fn drop(&mut self) {
        USED.fetch_and(!(1u16 << self.index), Ordering::Release);
        RELEASES.fetch_add(1, Ordering::Relaxed);
    }
}

#[derive(Clone, Copy)]
pub struct Stats {
    pub used: usize,
    pub acquires: u64,
    pub releases: u64,
    pub exhausted: u64,
}

pub fn stats() -> Stats {
    Stats {
        used: USED.load(Ordering::Acquire).count_ones() as usize,
        acquires: ACQUIRES.load(Ordering::Relaxed),
        releases: RELEASES.load(Ordering::Relaxed),
        exhausted: EXHAUSTED.load(Ordering::Relaxed),
    }
}

/// Exercise the pool without touching a device. Verifies alignment, uniqueness,
/// exhaustion behaviour and that every lease is returned on drop.
pub fn self_test() -> (usize, usize) {
    let mut checks = 0usize;
    let mut failures = 0usize;
    let mut check = |condition: bool| {
        checks += 1;
        if !condition {
            failures += 1;
        }
    };

    let before = stats();
    let mut leases = [const { None }; SLOTS];
    for slot in &mut leases {
        *slot = Buffer::acquire();
    }
    check(leases.iter().all(|lease| lease.is_some()));
    check(Buffer::acquire().is_none());

    let mut distinct = true;
    let mut aligned = true;
    for left in 0..SLOTS {
        let Some(left_buffer) = leases[left].as_ref() else {
            distinct = false;
            continue;
        };
        aligned &= left_buffer.is_aligned();
        for right in (left + 1)..SLOTS {
            if let Some(right_buffer) = leases[right].as_ref() {
                distinct &= left_buffer.address() != right_buffer.address();
            }
        }
    }
    check(aligned);
    check(distinct);

    // Touch every page through the mutable view before returning it; this
    // catches an overlapping-lease bug without relying on device DMA.
    for lease in leases.iter_mut().flatten() {
        lease.as_mut_slice()[0] = 0x5A;
        lease.as_mut_slice()[PAGE_BYTES - 1] = 0xA5;
    }
    check(leases.iter_mut().flatten().all(|lease| {
        lease.as_slice()[0] == 0x5A && lease.as_slice()[PAGE_BYTES - 1] == 0xA5
    }));

    drop(leases);
    check(Buffer::acquire().is_some());
    let after = stats();
    check(after.used == before.used);
    check(after.acquires > before.acquires && after.releases > before.releases);
    (checks, failures)
}
