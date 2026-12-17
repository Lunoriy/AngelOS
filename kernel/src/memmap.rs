//! ANGEL MEMORY — physical memory management (stage 1).
//!
//! The firmware memory map is captured while boot services are still alive and
//! becomes the kernel's view of physical RAM. After the handoff, the kernel
//! installs a bitmap frame allocator over all conventional memory; the bitmap
//! itself is placed in conventional memory, so no firmware allocation is needed.

use crate::sync::SpinLock;
use crate::uefi::{self, Status};
use core::arch::asm;

pub const PAGE_SIZE: u64 = 4096;
pub const MAX_REGIONS: usize = 192;

pub const EFI_LOADER_CODE: u32 = 1;
pub const EFI_LOADER_DATA: u32 = 2;
pub const EFI_CONVENTIONAL_MEMORY: u32 = 7;
pub const EFI_ACPI_RECLAIM: u32 = 9;
pub const EFI_ACPI_NVS: u32 = 10;
pub const EFI_MMIO: u32 = 11;
pub const EFI_MMIO_PORT: u32 = 12;
pub const EFI_PERSISTENT: u32 = 14;

#[derive(Clone, Copy)]
pub struct Region {
    pub start: u64,
    pub pages: u64,
    pub ty: u32,
}

const EMPTY_REGION: Region = Region { start: 0, pages: 0, ty: 0 };

pub struct Stats {
    pub descriptors: usize,
    pub regions: usize,
    pub total_bytes: u64,
    pub usable_bytes: u64,
    pub loader_bytes: u64,
    pub acpi_bytes: u64,
    pub reserved_bytes: u64,
    pub mmio_bytes: u64,
    pub frame_total: usize,
    pub frame_free: usize,
    pub frame_used: usize,
    pub bitmap_kib: usize,
    pub bitmap_base: u64,
}

static mut REGIONS: [Region; MAX_REGIONS] = [EMPTY_REGION; MAX_REGIONS];
static mut REGION_COUNT: usize = 0;

static mut TOTAL_BYTES: u64 = 0;
static mut USABLE_BYTES: u64 = 0;
static mut LOADER_BYTES: u64 = 0;
static mut ACPI_BYTES: u64 = 0;
static mut RESERVED_BYTES: u64 = 0;
static mut MMIO_BYTES: u64 = 0;
static mut DESCRIPTORS: usize = 0;

static mut BITMAP: *mut u8 = core::ptr::null_mut();
static mut BITMAP_BYTES: usize = 0;
static mut BITMAP_BASE: u64 = 0;
static mut FRAME_TOTAL: usize = 0;
static mut FRAME_FREE: usize = 0;

// ---- Buddy allocator (M1) -------------------------------------------------
//
// The bitmap is the boot allocator and the source of truth while the buddy is
// being seeded. After that, the buddy owns every free frame: allocation and
// freeing go through the per-order free lists below, and the bitmap is only
// read for diagnostics. All metadata (per-order free maps) comes from the boot
// allocator, so no heap is needed.

const MAX_ORDER: usize = 12; // 2^12 frames = 16 MiB blocks (multi-output canvas)
const NONE: u32 = u32::MAX;

static mut BUDDY_READY: bool = false;
static mut HEADS: [u32; MAX_ORDER + 1] = [NONE; MAX_ORDER + 1];
static mut FREE_MAP: [*mut u8; MAX_ORDER + 1] = [core::ptr::null_mut(); MAX_ORDER + 1];
static mut FREE_MAP_BYTES: [usize; MAX_ORDER + 1] = [0; MAX_ORDER + 1];
static mut FREE_FRAMES: usize = 0;

// Serializes buddy metadata. The heap owns the outer lock (HEAP -> FRAME).
static FRAME_LOCK: SpinLock<()> = SpinLock::new(());

/// Interrupt mask around the frame lock. The idle reaper frees an address
/// space while the shell waits; a timer interrupt there must not switch to a
/// user syscall that spins on FRAME_LOCK with interrupts already disabled.
struct FrameIrq {
    flags: u64,
}

impl FrameIrq {
    fn new() -> Self {
        let flags: u64;
        // SAFETY: pushfq/pop only read the flags register; cli masks timer
        // delivery until the guard drops.
        unsafe {
            asm!("pushfq", "pop {}", out(reg) flags);
            asm!("cli");
        }
        Self { flags }
    }
}

impl Drop for FrameIrq {
    fn drop(&mut self) {
        if self.flags & (1 << 9) != 0 {
            // SAFETY: restore the interrupt state observed in `new`.
            unsafe { asm!("sti") }
        }
    }
}

pub fn kind_name(ty: u32) -> &'static str {
    match ty {
        0 => "reserved",
        1 => "loader code",
        2 => "loader data",
        3 => "boot services code",
        4 => "boot services data",
        5 => "runtime code",
        6 => "runtime data",
        7 => "conventional",
        8 => "unaccepted",
        9 => "acpi reclaim",
        10 => "acpi nvs",
        11 => "mmio",
        12 => "mmio port",
        13 => "pal",
        14 => "persistent",
        _ => "unknown",
    }
}

/// Capture and classify the firmware memory map.
pub fn capture(boot_services: &uefi::BootServices) -> Result<(), Status> {
    let map = uefi::memory_map(boot_services)?;
    if classify(map.bytes, map.desc_size) {
        Ok(())
    } else {
        Err(uefi::EFI_INVALID_PARAMETER)
    }
}

/// Reclassify the memory map from the BootInfo handoff. This is called after
/// `ExitBootServices`, so the frame allocator is built from the handed-off map
/// rather than from whatever the last firmware call happened to leave behind.
pub fn adopt_from_bootinfo(address: u64, bytes: u64, descriptor_size: u64) -> bool {
    if address == 0 || bytes == 0 || bytes > (1 << 20) || descriptor_size == 0 {
        return false;
    }
    // SAFETY: BootInfo points at the kernel-owned MM_BUF, which survives the
    // handoff; length and descriptor size were validated by the caller.
    let map = unsafe { core::slice::from_raw_parts(address as *const u8, bytes as usize) };
    classify(map, descriptor_size as usize)
}

fn classify(map: &[u8], map_descriptor_size: usize) -> bool {
    let descriptor_size = map_descriptor_size.max(core::mem::size_of::<uefi::MemoryDescriptor>());
    if map.len() < descriptor_size || map.len() % descriptor_size != 0 {
        return false;
    }

    let mut total = 0u64;
    let mut usable = 0u64;
    let mut loader = 0u64;
    let mut acpi = 0u64;
    let mut reserved = 0u64;
    let mut mmio = 0u64;
    let mut regions = 0usize;
    let descriptors = map.len() / descriptor_size;

    for index in 0..descriptors {
        let offset = index * descriptor_size;
        if offset + core::mem::size_of::<uefi::MemoryDescriptor>() > map.len() {
            break;
        }
        let descriptor = unsafe {
            core::ptr::read_unaligned(
                map.as_ptr().add(offset) as *const uefi::MemoryDescriptor
            )
        };
        let bytes = descriptor.number_of_pages.saturating_mul(PAGE_SIZE);
        match descriptor.ty {
            EFI_MMIO | EFI_MMIO_PORT => {
                // Device address space, not RAM: keep it out of the RAM totals.
                mmio += bytes;
            }
            EFI_CONVENTIONAL_MEMORY => {
                total += bytes;
                usable += bytes;
            }
            EFI_LOADER_CODE | EFI_LOADER_DATA => {
                total += bytes;
                loader += bytes;
            }
            EFI_ACPI_RECLAIM | EFI_ACPI_NVS => {
                total += bytes;
                acpi += bytes;
            }
            _ => {
                total += bytes;
                reserved += bytes;
            }
        }

        if regions < MAX_REGIONS && descriptor.number_of_pages > 0 {
            let region = Region {
                start: descriptor.physical_start,
                pages: descriptor.number_of_pages,
                ty: descriptor.ty,
            };
            unsafe {
                let base = core::ptr::addr_of_mut!(REGIONS) as *mut Region;
                core::ptr::write(base.add(regions), region);
            }
            regions += 1;
        }
    }

    unsafe {
        REGION_COUNT = regions;
        DESCRIPTORS = descriptors;
        TOTAL_BYTES = total;
        USABLE_BYTES = usable;
        LOADER_BYTES = loader;
        ACPI_BYTES = acpi;
        RESERVED_BYTES = reserved;
        MMIO_BYTES = mmio;
    }
    true
}

#[inline]
unsafe fn bit_index(index: usize) -> (*mut u8, u8) {
    (BITMAP.add(index / 8), 1u8 << (index % 8))
}

unsafe fn frame_set(index: usize) {
    let (byte, mask) = bit_index(index);
    core::ptr::write_volatile(byte, core::ptr::read_volatile(byte) | mask);
}

unsafe fn frame_clear(index: usize) {
    let (byte, mask) = bit_index(index);
    core::ptr::write_volatile(byte, core::ptr::read_volatile(byte) & !mask);
}

unsafe fn frame_is_used(index: usize) -> bool {
    let (byte, mask) = bit_index(index);
    core::ptr::read_volatile(byte) & mask != 0
}

unsafe fn region_at(index: usize) -> Region {
    core::ptr::read((core::ptr::addr_of!(REGIONS) as *const Region).add(index))
}

/// Install the frame allocator. Must run after `ExitBootServices`, because the
/// bitmap is carved out of conventional memory that firmware still owns before.
pub fn init_frames() -> bool {
    let count = unsafe { REGION_COUNT };
    if count == 0 {
        return false;
    }

    // Bitmap coverage ends with the last RAM-backed region. MMIO windows live at
    // very high addresses (PCIe, flash) and must not inflate the frame count.
    // Only RAM-backed regions extend the frame space: reserved windows (PCIe
    // holes) and MMIO live at high addresses and would inflate the frame count.
    let mut highest = 0u64;
    for index in 0..count {
        let region = unsafe { region_at(index) };
        if !matches!(region.ty, 1..=10 | 13) {
            continue;
        }
        highest = highest.max(region.start.saturating_add(region.pages * PAGE_SIZE));
    }
    if highest == 0 {
        return false;
    }

    let frames = (highest / PAGE_SIZE) as usize;
    let bitmap_bytes = (frames + 7) / 8;
    let bitmap_pages = (bitmap_bytes as u64 + PAGE_SIZE - 1) / PAGE_SIZE * PAGE_SIZE;
    let needed = bitmap_pages as usize;

    // Place the bitmap in the largest conventional region that can host it plus
    // a small reserve, so the allocator never eats the last pages of RAM.
    let mut chosen_base = 0u64;
    let mut chosen_size = 0u64;
    for index in 0..count {
        let region = unsafe { region_at(index) };
        if region.ty != EFI_CONVENTIONAL_MEMORY {
            continue;
        }
        let size = region.pages * PAGE_SIZE;
        if size as usize <= needed + 1024 * 1024 {
            continue;
        }
        if size > chosen_size {
            chosen_size = size;
            chosen_base = region.start;
        }
    }
    if chosen_base == 0 {
        return false;
    }

    // Start all frames as used, then release conventional memory.
    unsafe {
        BITMAP = chosen_base as *mut u8;
        BITMAP_BYTES = needed;
        BITMAP_BASE = chosen_base;
        FRAME_TOTAL = frames;
        core::ptr::write_bytes(BITMAP, 0xFF, needed);
    }

    for index in 0..count {
        let region = unsafe { region_at(index) };
        if region.ty != EFI_CONVENTIONAL_MEMORY {
            continue;
        }
        let first = (region.start / PAGE_SIZE) as usize;
        let last = ((region.start + region.pages * PAGE_SIZE) / PAGE_SIZE) as usize;
        for frame in first..last.min(frames) {
            unsafe { frame_clear(frame) };
        }
    }

    // The bitmap itself is kernel memory now.
    let first = (chosen_base / PAGE_SIZE) as usize;
    let last = first + (needed / PAGE_SIZE as usize);
    for frame in first..last.min(frames) {
        unsafe { frame_set(frame) };
    }

    // The AP trampoline is architecturally fixed at 0x8000 (SIPI vectors are
    // 4 KiB pages below 1 MiB). Reserve it before the buddy free-map pages are
    // allocated, otherwise one of those maps can claim this exact frame.
    let trampoline = (0x8000 / PAGE_SIZE) as usize;
    if trampoline < frames {
        unsafe { frame_set(trampoline) };
    }

    unsafe { FRAME_FREE = count_free() };
    unsafe { seed_buddy() }
}

unsafe fn count_free() -> usize {
    let total = FRAME_TOTAL;
    let mut free = 0usize;
    for frame in 0..total {
        if !frame_is_used(frame) {
            free += 1;
        }
    }
    free
}

/// Allocate `count` physically contiguous frames. Returns the base address.
fn raw_alloc_frames(count: usize) -> Option<u64> {
    if count == 0 {
        return None;
    }
    unsafe {
        let total = FRAME_TOTAL;
        if count > total || count > FRAME_FREE {
            return None;
        }
        let mut run = 0usize;
        let mut start = 0usize;
        let mut frame = 0usize;
        while frame < total {
            if frame_is_used(frame) {
                run = 0;
            } else {
                if run == 0 {
                    start = frame;
                }
                run += 1;
                if run == count {
                    for index in start..=frame {
                        frame_set(index);
                    }
                    FRAME_FREE -= count;
                    return Some(start as u64 * PAGE_SIZE);
                }
            }
            frame += 1;
        }
        None
    }
}

fn raw_free_frames(base: u64, count: usize) {
    if count == 0 || base % PAGE_SIZE != 0 {
        return;
    }
    unsafe {
        let first = (base / PAGE_SIZE) as usize;
        let total = FRAME_TOTAL;
        let mut released = 0usize;
        for frame in first..(first + count).min(total) {
            if frame_is_used(frame) {
                frame_clear(frame);
                released += 1;
            }
        }
        FRAME_FREE += released;
    }
}

/// Write a deterministic pattern across freshly allocated frames and verify it.
/// A real check that the frames the allocator hands out are usable RAM.
pub fn frame_self_test(frames: usize) -> bool {
    let base = match alloc_frames(frames) {
        Some(base) => base,
        None => return false,
    };
    let mut ok = true;
    unsafe {
        for frame in 0..frames {
            let pointer = (base as *mut u8).add(frame * PAGE_SIZE as usize);
            for offset in 0..(PAGE_SIZE as usize / 8) {
                let value = (frame as u64) << 32 | offset as u64;
                core::ptr::write_volatile(pointer.add(offset * 8) as *mut u64, value);
            }
            for offset in 0..(PAGE_SIZE as usize / 8) {
                let expected = (frame as u64) << 32 | offset as u64;
                let actual = core::ptr::read_volatile(pointer.add(offset * 8) as *const u64);
                if actual != expected {
                    ok = false;
                }
            }
        }
    }
    free_frames(base, frames);
    ok
}

pub fn stats() -> Stats {
    unsafe {
        Stats {
            descriptors: DESCRIPTORS,
            regions: REGION_COUNT,
            total_bytes: TOTAL_BYTES,
            usable_bytes: USABLE_BYTES,
            loader_bytes: LOADER_BYTES,
            acpi_bytes: ACPI_BYTES,
            reserved_bytes: RESERVED_BYTES,
            mmio_bytes: MMIO_BYTES,
            frame_total: FRAME_TOTAL,
            frame_free: if BUDDY_READY { FREE_FRAMES } else { FRAME_FREE },
            frame_used: FRAME_TOTAL.saturating_sub(FRAME_FREE),
            bitmap_kib: BITMAP_BYTES / 1024,
            bitmap_base: BITMAP_BASE,
        }
    }
}

/// Iterate the captured regions (used by the `mem map` command).
pub fn region_count() -> usize {
    unsafe { REGION_COUNT }
}

pub fn region(index: usize) -> Option<Region> {
    if index >= unsafe { REGION_COUNT } {
        return None;
    }
    Some(unsafe { region_at(index) })
}

#[inline]
fn order_for(count: usize) -> usize {
    let mut order = 0usize;
    let mut size = 1usize;
    while size < count {
        size <<= 1;
        order += 1;
    }
    order
}

unsafe fn block_is_free(order: usize, index: usize) -> bool {
    let byte = unsafe { FREE_MAP[order].add(index / 8) };
    unsafe { core::ptr::read_volatile(byte) & (1u8 << (index % 8)) != 0 }
}

unsafe fn block_mark(order: usize, index: usize, free: bool) {
    let byte = unsafe { FREE_MAP[order].add(index / 8) };
    let mask = 1u8 << (index % 8);
    let value = unsafe { core::ptr::read_volatile(byte) };
    let new = if free { value | mask } else { value & !mask };
    unsafe { core::ptr::write_volatile(byte, new) };
}

/// Push a free block onto its order list. The block's first 8 bytes store the
/// intrusive list links; a free block is by definition not in use.
unsafe fn list_push(frame: u32, order: usize) {
    let index = (frame as usize) >> order;
    let head = unsafe { HEADS[order] };
    let block = (frame as u64 * PAGE_SIZE) as *mut u32;
    unsafe {
        core::ptr::write_volatile(block, head);
        core::ptr::write_volatile(block.add(1), NONE);
        if head != NONE {
            let head_block = (head as u64 * PAGE_SIZE) as *mut u32;
            core::ptr::write_volatile(head_block.add(1), frame);
        }
        HEADS[order] = frame;
        block_mark(order, index, true);
    }
}

unsafe fn list_pop(order: usize) -> u32 {
    let head = unsafe { HEADS[order] };
    if head == NONE {
        return NONE;
    }
    let block = (head as u64 * PAGE_SIZE) as *const u32;
    let next = unsafe { core::ptr::read_volatile(block) };
    unsafe {
        if next != NONE {
            let next_block = (next as u64 * PAGE_SIZE) as *mut u32;
            core::ptr::write_volatile(next_block.add(1), NONE);
        }
        HEADS[order] = next;
        block_mark(order, (head as usize) >> order, false);
    }
    head
}

unsafe fn list_remove(frame: u32, order: usize) {
    let block = (frame as u64 * PAGE_SIZE) as *const u32;
    let next = unsafe { core::ptr::read_volatile(block) };
    let prev = unsafe { core::ptr::read_volatile(block.add(1)) };
    unsafe {
        if prev != NONE {
            let prev_block = (prev as u64 * PAGE_SIZE) as *mut u32;
            core::ptr::write_volatile(prev_block, next);
        } else {
            HEADS[order] = next;
        }
        if next != NONE {
            let next_block = (next as u64 * PAGE_SIZE) as *mut u32;
            core::ptr::write_volatile(next_block.add(1), prev);
        }
        block_mark(order, (frame as usize) >> order, false);
    }
}

/// Free one block of `order`, merging with its buddy while the buddy is free.
unsafe fn buddy_free(frame: usize, order: usize) {
    let mut start = frame;
    let mut current = order;
    loop {
        if current >= MAX_ORDER {
            break;
        }
        let index = start >> current;
        let buddy_index = index ^ 1;
        if !unsafe { block_is_free(current, buddy_index) } {
            break;
        }
        let buddy_frame = buddy_index << current;
        unsafe { list_remove(buddy_frame as u32, current) };
        start = if index < buddy_index { start } else { buddy_frame };
        current += 1;
    }
    unsafe { list_push(start as u32, current) };
    unsafe { FREE_FRAMES += 1 << order };
}

unsafe fn buddy_alloc(order: usize) -> Option<u64> {
    let mut found = order;
    while found <= MAX_ORDER && unsafe { HEADS[found] } == NONE {
        found += 1;
    }
    if found > MAX_ORDER {
        return None;
    }
    let frame = unsafe { list_pop(found) } as usize;
    while found > order {
        found -= 1;
        let half = 1usize << found;
        unsafe { list_push((frame + half) as u32, found) };
    }
    unsafe { FREE_FRAMES -= 1 << order };
    Some(frame as u64 * PAGE_SIZE)
}

/// Boot-time handover: allocate the free maps from the bitmap allocator, then
/// release every free frame into the buddy. Each released block ends up in the
/// largest order it can form, so a 512 MiB machine ends up with 16 MiB blocks.
unsafe fn seed_buddy() -> bool {
    let frames = unsafe { FRAME_TOTAL };
    for order in 0..=MAX_ORDER {
        let blocks = frames >> order;
        let bytes = (blocks + 7) / 8;
        let pages = (bytes + PAGE_SIZE as usize - 1) / PAGE_SIZE as usize;
        let map = match raw_alloc_frames(pages) {
            Some(base) => base,
            None => return false,
        };
        unsafe {
            FREE_MAP[order] = map as *mut u8;
            FREE_MAP_BYTES[order] = pages * PAGE_SIZE as usize;
            HEADS[order] = NONE;
            core::ptr::write_bytes(map as *mut u8, 0, pages * PAGE_SIZE as usize);
        }
    }

    unsafe { FREE_FRAMES = 0 };
    for frame in 0..frames {
        if !unsafe { frame_is_used(frame) } {
            unsafe { buddy_free(frame, 0) };
        }
    }
    unsafe { BUDDY_READY = true };
    true
}

/// Allocate `count` frames. The buddy returns a block of the next power of two,
/// so `free_frames` must be called with the same `count`.
pub fn alloc_frames(count: usize) -> Option<u64> {
    if count == 0 {
        return None;
    }
    let order = order_for(count);
    if order > MAX_ORDER {
        return None;
    }
    let _irq = FrameIrq::new();
    let _frame = FRAME_LOCK.lock();
    unsafe {
        if BUDDY_READY {
            buddy_alloc(order)
        } else {
            raw_alloc_frames(count)
        }
    }
}

pub fn free_frames(base: u64, count: usize) {
    if count == 0 || base % PAGE_SIZE != 0 {
        return;
    }
    let order = order_for(count);
    let _irq = FrameIrq::new();
    let _frame = FRAME_LOCK.lock();
    unsafe {
        if !BUDDY_READY || order > MAX_ORDER {
            raw_free_frames(base, count);
            return;
        }
        let frame = (base / PAGE_SIZE) as usize;
        let size = 1usize << order;
        let index = frame >> order;
        let in_range = frame % size == 0 && frame + size <= FRAME_TOTAL;
        // Reject double frees: the block is already on the free list.
        if in_range && !block_is_free(order, index) {
            buddy_free(frame, order);
        }
    }
}

pub fn is_frame_used(base: u64) -> bool {
    if base % PAGE_SIZE != 0 {
        return false;
    }
    let frame = (base / PAGE_SIZE) as usize;
    unsafe {
        if !BUDDY_READY || frame >= FRAME_TOTAL {
            return false;
        }
        frame_is_used(frame)
    }
}

/// Reserve one specific free frame. The containing buddy block is split so the
/// requested frame is not handed out later; the other halves stay free. Used for
/// the architecturally fixed AP trampoline page at 0x8000.
pub fn reserve_frame(base: u64) -> bool {
    if base % PAGE_SIZE != 0 {
        return false;
    }
    let target = (base / PAGE_SIZE) as usize;
    let _irq = FrameIrq::new();
    let _frame = FRAME_LOCK.lock();
    unsafe {
        if !BUDDY_READY || target >= FRAME_TOTAL || frame_is_used(target) {
            return false;
        }
        for order in 0..=MAX_ORDER {
            let index = target >> order;
            if !block_is_free(order, index) {
                continue;
            }
            let block = index << order;
            list_remove(block as u32, order);
            let mut frame = block;
            let mut current = order;
            while current > 0 {
                current -= 1;
                let half = 1usize << current;
                let buddy = frame + half;
                if target >= buddy {
                    list_push(frame as u32, current);
                    frame = buddy;
                } else {
                    list_push(buddy as u32, current);
                }
            }
            frame_set(target);
            FREE_FRAMES -= 1;
            return true;
        }
    }
    false
}

/// A zeroed frame, required for page tables.
pub fn alloc_zeroed_frame() -> Option<u64> {
    let frame = alloc_frames(1)?;
    unsafe { core::ptr::write_bytes(frame as *mut u8, 0, PAGE_SIZE as usize) };
    Some(frame)
}

pub fn largest_free_block() -> u64 {
    let mut order = MAX_ORDER;
    while order > 0 && unsafe { HEADS[order] } == NONE {
        order -= 1;
    }
    (1u64 << order) * PAGE_SIZE
}

/// Allocate/free stress on the real allocator: `cycles` single-frame
/// round-trips plus repeated 8-frame allocations to prove coalescing works.
/// Returns (alloc_failures, coalesce_failures).
pub fn buddy_self_test(cycles: usize) -> (usize, usize) {
    let mut alloc_failures = 0usize;
    for cycle in 0..cycles {
        match alloc_frames(1) {
            Some(frame) => {
                unsafe { core::ptr::write_volatile(frame as *mut u64, cycle as u64) };
                let value = unsafe { core::ptr::read_volatile(frame as *const u64) };
                if value != cycle as u64 {
                    alloc_failures += 1;
                }
                free_frames(frame, 1);
            }
            None => alloc_failures += 1,
        }
    }

    let mut coalesce_failures = 0usize;
    for _ in 0..1000 {
        match alloc_frames(8) {
            Some(frame) => free_frames(frame, 8),
            None => coalesce_failures += 1,
        }
    }
    (alloc_failures, coalesce_failures)
}
