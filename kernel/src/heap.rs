//! ANGEL MEMORY — kernel heap: page-backed slab allocator with `GlobalAlloc`.
//!
//! Two allocation paths sit on top of the buddy frame allocator:
//!
//! * **Slab path** (8 B .. 1024 B, alignment <= 16): one 4 KiB page per slab,
//!   carved into equal slots. Free slots form an intrusive list inside the
//!   slab itself, so the allocator needs no metadata allocation and no heap to
//!   seed itself. The slab header lives in the first 64 bytes of the page.
//! * **Large path** (> 1024 B or alignment > 16): contiguous buddy frames with
//!   a 32-byte header immediately before the returned pointer.
//!
//! `AngelAlloc` implements `GlobalAlloc`, so `alloc::boxed::Box`,
//! `alloc::vec::Vec` and everything built on them work in kernel code.
//!
//! Concurrency: AngelOS! is single-CPU until M2. Every entry point masks
//! interrupts and restores the previous IF state, so the timer ISR can never
//! observe a half-updated free list. A per-CPU lock replaces this guard with
//! SMP; the atomics-free data structures are shared-nothing until then.
//!
//! Limits: one slab is one page, so at most 504 objects per class; one large
//! allocation is one buddy block, so at most 16 MiB. Both limits are enforced
//! by returning null, never by silently truncating.

use core::alloc::{GlobalAlloc, Layout};
use core::arch::asm;
use core::ptr;

use crate::memmap;
use crate::sync::SpinLock;

pub const PAGE: usize = 4096;
/// Slab header bytes at the start of every slab page. Slots start here.
pub const SLAB_HEADER: usize = 64;
pub const NUM_CLASSES: usize = 8;
pub const CLASS_SIZES: [usize; NUM_CLASSES] = [8, 16, 32, 64, 128, 256, 512, 1024];
/// Per-slot metadata before the user pointer. The slot stride is class size +
/// this header, so the class remains the usable byte count.
const SLOT_HEADER: usize = 8;
const SLOT_MAGIC: u32 = 0x414E_534C; // "ANSL"
const REDZONE_BYTE: u8 = 0xA5;
const REDZONE_BYTES: usize = 16;
/// Largest size served by the slab path.
pub const MAX_SLAB: usize = 1024;
/// Largest alignment served by the slab path; bigger alignments use the large
/// path, which knows how to align inside its block.
pub const MAX_SLAB_ALIGN: usize = 16;
/// Extra guard space for large allocations, after the requested bytes.
/// Largest block the buddy can hand out (2^12 frames = 16 MiB).
const MAX_BLOCK: usize = 4096;

const SLAB_MAGIC: u32 = 0x414E_5342; // "ANSB"
const LARGE_MAGIC: u32 = 0x414E_4C42; // "ANLB"

/// Per-slab header. Fits in the first 64 bytes of the slab page.
#[repr(C)]
struct Slab {
    magic: u32,
    class: u16,
    used: u16,
    slots: u32,
    /// Head of the intrusive free list (first 8 bytes of a free slot).
    free: *mut u8,
    free_count: u32,
    next: *mut Slab,
    prev: *mut Slab,
}

/// Per-class state: every slab of the class, full or not.
#[derive(Clone, Copy)]
struct Class {
    slabs: *mut Slab,
    live_slabs: usize,
    used_slots: usize,
    used_bytes: usize,
}

const EMPTY_CLASS: Class = Class {
    slabs: ptr::null_mut(),
    live_slabs: 0,
    used_slots: 0,
    used_bytes: 0,
};

static mut CLASSES: [Class; NUM_CLASSES] = [EMPTY_CLASS; NUM_CLASSES];

/// Header for allocations routed directly to the buddy allocator. Written
/// immediately before the pointer handed to the caller.
#[repr(C)]
struct LargeHeader {
    magic: u32,
    check: u32,
    base: u64,
    order: u32,
    size: usize,
}

/// Written at the beginning of every slab slot, eight bytes before the user
/// pointer. `requested` bounds the redzone check on free.
#[repr(C)]
#[derive(Clone, Copy)]
struct SlotHeader {
    magic: u32,
    requested: u16,
    reserved: u16,
}

static mut READY: bool = false;
static mut LIVE_BYTES: usize = 0;
static mut PEAK_BYTES: usize = 0;
static mut ALLOCATIONS: u64 = 0;
static mut FREES: u64 = 0;
static mut FAILURES: u64 = 0;
static mut DOUBLE_FREES: u64 = 0;
static mut INVALID_FREES: u64 = 0;
static mut LARGE_LIVE: usize = 0;
static mut LARGE_BYTES: usize = 0;
static mut TRIMS: u64 = 0;
static mut PAGES_RETURNED: u64 = 0;
static mut REDZONE_CORRUPTIONS: u64 = 0;

// One lock for all heap metadata. The frame allocator has its own lock below
// this one (HEAP -> FRAME); no path takes them in the opposite order.
static HEAP_LOCK: SpinLock<()> = SpinLock::new(());

pub struct Stats {
    pub ready: bool,
    pub slab_pages: usize,
    pub slab_bytes: usize,
    pub slots_used: usize,
    pub used_bytes: usize,
    pub peak_bytes: usize,
    pub allocations: u64,
    pub frees: u64,
    pub failures: u64,
    pub double_frees: u64,
    pub invalid_frees: u64,
    pub large_live: usize,
    pub large_bytes: usize,
    pub trims: u64,
    pub pages_returned: u64,
    pub redzone_corruptions: u64,
}

impl Stats {
    pub fn live_blocks(&self) -> u64 {
        self.allocations.saturating_sub(self.frees)
    }
}

/// Interrupt guard: mask interrupts, remember whether they were enabled, and
/// restore that exact state on drop. Keeps the allocator usable if a future
/// interrupt handler allocates, including calls made from interrupt context.
struct IrqGuard {
    flags: u64,
}

impl IrqGuard {
    fn new() -> Self {
        let flags: u64;
        // SAFETY: `pushfq`/`pop` only move the flags register through the
        // stack; the compiler is told the block may touch memory, so it keeps
        // the stack consistent around it.
        unsafe {
            asm!("pushfq", "pop {}", out(reg) flags);
            asm!("cli");
        }
        IrqGuard { flags }
    }
}

impl Drop for IrqGuard {
    fn drop(&mut self) {
        // Bit 9 is IF. Restoring it only when it was set avoids enabling
        // interrupts in contexts that deliberately run with them masked.
        if self.flags & (1 << 9) != 0 {
            // SAFETY: re-enables interrupts in the context that disabled them
            // for the duration of this guard; no memory is touched.
            unsafe { asm!("sti") }
        }
    }
}

fn class_for(size: usize) -> usize {
    let mut class = 0;
    while class + 1 < NUM_CLASSES && CLASS_SIZES[class] < size {
        class += 1;
    }
    class
}

fn large_check(base: usize, order: u32, size: usize) -> u32 {
    let low = base as u32;
    let high = (base >> 32) as u32;
    (LARGE_MAGIC ^ low.rotate_left(5) ^ high.rotate_left(11) ^ order.rotate_left(17) ^ size as u32)
        .wrapping_mul(0x9E37_79B1)
        ^ 0x5A5A_1234
}

fn align_up(value: usize, align: usize) -> usize {
    (value + align - 1) & !(align - 1)
}

/// Prepare the heap. Runs after the buddy allocator and paging are active.
/// Probes one slab allocation so a broken heap fails at boot instead of at the
/// first `Box`.
pub fn init() -> bool {
    {
        let _guard = IrqGuard::new();
        // SAFETY: single-threaded boot path; the guard excludes the timer ISR.
        unsafe { READY = true };
    }

    let probe = alloc_bytes(64, 8);
    if probe.is_null() {
        // SAFETY: no allocation succeeded, so no other thread can hold state.
        unsafe { READY = false };
        return false;
    }
    // SAFETY: `probe` came from `alloc_bytes(64, 8)` and is not aliased.
    unsafe { free_bytes(probe) };
    true
}

fn note_accounting(bytes: usize) {
    // SAFETY: every caller holds the interrupt guard and the heap is
    // single-CPU, so these counters have one writer at a time.
    unsafe {
        LIVE_BYTES += bytes;
        if LIVE_BYTES > PEAK_BYTES {
            PEAK_BYTES = LIVE_BYTES;
        }
        ALLOCATIONS += 1;
    }
}

/// Allocate `size` bytes with `align` alignment. Returns null on failure.
pub fn alloc_bytes(size: usize, align: usize) -> *mut u8 {
    if align == 0 || !align.is_power_of_two() || size == 0 {
        return ptr::null_mut();
    }
    let _guard = IrqGuard::new();
    let _heap = HEAP_LOCK.lock();

    // SAFETY: the guard excludes interrupts on this CPU and HEAP_LOCK excludes
    // every other CPU, so the free lists are exclusively owned here.
    unsafe {
        if !READY {
            FAILURES += 1;
            return ptr::null_mut();
        }
        if size <= MAX_SLAB && align <= MAX_SLAB_ALIGN {
            let class = class_for(size);
            match slab_alloc(class, size) {
                Some(slot) => {
                    note_accounting(CLASS_SIZES[class]);
                    slot
                }
                None => {
                    FAILURES += 1;
                    ptr::null_mut()
                }
            }
        } else {
            match large_alloc(size, align) {
                Some(slot) => {
                    note_accounting(size);
                    slot
                }
                None => {
                    FAILURES += 1;
                    ptr::null_mut()
                }
            }
        }
    }
}

/// Release a pointer returned by `alloc_bytes`.
///
/// # Safety
///
/// `pointer` must be a live allocation from this allocator and must not be
/// used afterwards. Invalid and double frees are rejected and counted instead
/// of corrupting the free lists, but that is a diagnostic, not a licence.
pub unsafe fn free_bytes(pointer: *mut u8) {
    if pointer.is_null() {
        return;
    }
    let _guard = IrqGuard::new();
    let _heap = HEAP_LOCK.lock();
    let address = pointer as usize;
    // SAFETY: the guard excludes interrupts; the checks below validate every
    // header before it is trusted.
    unsafe {
        if !READY {
            return;
        }
        if address >= SLAB_HEADER && try_large_free(pointer) {
            return;
        }
        free_slab(pointer);
    }
}

unsafe fn slab_alloc(class: usize, requested: usize) -> Option<*mut u8> {
    let mut slab = CLASSES[class].slabs;
    while !slab.is_null() && (*slab).free_count == 0 {
        slab = (*slab).next;
    }
    if slab.is_null() {
        slab = new_slab(class)?;
    }

    let slot = (*slab).free;
    if slot.is_null() {
        return None;
    }
    // The first 8 bytes of a free slot store the next free slot.
    let next = ptr::read(slot as *const *mut u8);
    (*slab).free = next;
    (*slab).free_count -= 1;
    (*slab).used += 1;
    CLASSES[class].used_slots += 1;
    CLASSES[class].used_bytes += CLASS_SIZES[class];

    let user = slot.add(SLOT_HEADER);
    let header = slot as *mut SlotHeader;
    ptr::write_unaligned(
        header,
        SlotHeader {
            magic: SLOT_MAGIC,
            requested: requested as u16,
            reserved: 0,
        },
    );
    if requested < CLASS_SIZES[class] {
        ptr::write_bytes(user.add(requested), REDZONE_BYTE, CLASS_SIZES[class] - requested);
    }

    // Keep a slab with capacity at the head: allocation stays O(1) in the
    // common case even when full slabs sit in the list.
    if slab != CLASSES[class].slabs {
        move_to_front(class, slab);
    }
    Some(user)
}

unsafe fn new_slab(class: usize) -> Option<*mut Slab> {
    let base = memmap::alloc_zeroed_frame()? as *mut u8;
    let size = CLASS_SIZES[class];
    let stride = size + SLOT_HEADER;
    let slots = (PAGE - SLAB_HEADER) / stride;
    let slab = base as *mut Slab;

    ptr::write(
        slab,
        Slab {
            magic: SLAB_MAGIC,
            class: class as u16,
            used: 0,
            slots: slots as u32,
            free: ptr::null_mut(),
            free_count: slots as u32,
            next: ptr::null_mut(),
            prev: ptr::null_mut(),
        },
    );

    // Chain the slots back to front so the first allocation returns the
    // lowest-addressed slot of the page.
    let mut index = slots;
    while index > 0 {
        index -= 1;
        let slot = base.add(SLAB_HEADER + index * stride);
        ptr::write(slot as *mut *mut u8, (*slab).free);
        (*slab).free = slot;
    }

    link_front(class, slab);
    CLASSES[class].live_slabs += 1;
    Some(slab)
}

unsafe fn link_front(class: usize, slab: *mut Slab) {
    let head = CLASSES[class].slabs;
    (*slab).prev = ptr::null_mut();
    (*slab).next = head;
    if !head.is_null() {
        (*head).prev = slab;
    }
    CLASSES[class].slabs = slab;
}

unsafe fn move_to_front(class: usize, slab: *mut Slab) {
    let next = (*slab).next;
    let prev = (*slab).prev;
    if prev.is_null() {
        return; // already the head
    }
    (*prev).next = next;
    if !next.is_null() {
        (*next).prev = prev;
    }
    link_front(class, slab);
}

unsafe fn unlink(class: usize, slab: *mut Slab) {
    let next = (*slab).next;
    let prev = (*slab).prev;
    if prev.is_null() {
        CLASSES[class].slabs = next;
    } else {
        (*prev).next = next;
    }
    if !next.is_null() {
        (*next).prev = prev;
    }
    (*slab).next = ptr::null_mut();
    (*slab).prev = ptr::null_mut();
}

unsafe fn free_slab(pointer: *mut u8) {
    let address = pointer as usize;
    let page = address & !(PAGE - 1);
    let slab = page as *mut Slab;

    if (*slab).magic != SLAB_MAGIC {
        INVALID_FREES += 1;
        return;
    }
    let class = (*slab).class as usize;
    if class >= NUM_CLASSES {
        INVALID_FREES += 1;
        return;
    }
    let size = CLASS_SIZES[class];
    let Some(raw) = address.checked_sub(SLOT_HEADER) else {
        INVALID_FREES += 1;
        return;
    };
    let offset = raw - page;
    let stride = size + SLOT_HEADER;
    if offset < SLAB_HEADER || offset >= PAGE || (offset - SLAB_HEADER) % stride != 0 {
        INVALID_FREES += 1;
        return;
    }
    // Reject a double free before reading the slot header: the first free
    // overwrites that header with the intrusive free-list link. The walk is
    // bounded by the slots of this one slab (<= 504), never by the class.
    let mut cursor = (*slab).free;
    while !cursor.is_null() {
        if cursor as usize == raw {
            DOUBLE_FREES += 1;
            return;
        }
        cursor = ptr::read(cursor as *const *mut u8);
    }

    let header = ptr::read_unaligned(raw as *const SlotHeader);
    if header.magic != SLOT_MAGIC || header.requested as usize > size {
        INVALID_FREES += 1;
        return;
    }
    let requested = header.requested as usize;
    let redzone = (pointer as usize + requested) as *const u8;
    let redzone_len = size.saturating_sub(requested);
    let mut corrupt = false;
    for index in 0..redzone_len {
        if ptr::read(redzone.add(index)) != REDZONE_BYTE {
            corrupt = true;
            break;
        }
    }
    if corrupt {
        REDZONE_CORRUPTIONS += 1;
    }

    ptr::write(raw as *mut *mut u8, (*slab).free);
    (*slab).free = raw as *mut u8;
    (*slab).free_count += 1;
    (*slab).used -= 1;
    CLASSES[class].used_slots -= 1;
    CLASSES[class].used_bytes -= size;
    LIVE_BYTES -= size;
    FREES += 1;

    // A slab that just became non-full must become findable again.
    if (*slab).free_count == 1 {
        move_to_front(class, slab);
    }
}

unsafe fn large_alloc(size: usize, align: usize) -> Option<*mut u8> {
    let span = size
        .checked_add(align)?
        .checked_add(SLAB_HEADER)?
        .checked_add(REDZONE_BYTES)?;
    let frames = (span + PAGE - 1) / PAGE;
    if frames > MAX_BLOCK {
        return None;
    }
    let mut order = 0u32;
    while (1usize << order) < frames {
        order += 1;
    }
    let block = 1usize << order;
    let base = memmap::alloc_frames(block)? as usize;
    let pointer = align_up(base + SLAB_HEADER, align);
    if pointer + size + REDZONE_BYTES > base + block * PAGE {
        // Cannot happen with the span above, but never return memory outside
        // the block even if the arithmetic changes later.
        memmap::free_frames(base as u64, block);
        return None;
    }
    ptr::write_bytes((pointer + size) as *mut u8, REDZONE_BYTE, REDZONE_BYTES);

    let header = (pointer - SLAB_HEADER) as *mut LargeHeader;
    ptr::write_unaligned(
        header,
        LargeHeader {
            magic: LARGE_MAGIC,
            check: large_check(base, order, size),
            base: base as u64,
            order,
            size,
        },
    );
    LARGE_LIVE += 1;
    LARGE_BYTES += size;
    Some(pointer as *mut u8)
}

unsafe fn try_large_free(pointer: *mut u8) -> bool {
    let address = pointer as usize;
    let header = (address - SLAB_HEADER) as *const LargeHeader;
    let header = ptr::read_unaligned(header);
    if header.magic != LARGE_MAGIC {
        return false;
    }
    let base = header.base as usize;
    if header.check != large_check(base, header.order, header.size) {
        return false;
    }
    if base % PAGE != 0 || header.order as usize > 12 || address < base {
        return false;
    }
    let block = (1usize << header.order) * PAGE;
    if address + header.size + REDZONE_BYTES > base + block {
        return false;
    }
    let mut corrupt = false;
    for index in 0..REDZONE_BYTES {
        if ptr::read((address + header.size + index) as *const u8) != REDZONE_BYTE {
            corrupt = true;
            break;
        }
    }
    if corrupt {
        REDZONE_CORRUPTIONS += 1;
    }

    memmap::free_frames(base as u64, 1usize << header.order);
    LARGE_LIVE -= 1;
    LARGE_BYTES -= header.size;
    LIVE_BYTES -= header.size;
    FREES += 1;
    true
}

/// Release every completely empty slab page back to the buddy allocator.
/// Returns the number of pages returned.
pub fn trim() -> usize {
    let _guard = IrqGuard::new();
    let _heap = HEAP_LOCK.lock();
    let mut returned = 0usize;
    // SAFETY: the guard excludes interrupts and every slab is validated by its
    // magic before it is touched or unlinked.
    unsafe {
        if !READY {
            return 0;
        }
        for class in 0..NUM_CLASSES {
            let mut slab = CLASSES[class].slabs;
            while !slab.is_null() {
                let next = (*slab).next;
                if (*slab).magic == SLAB_MAGIC && (*slab).used == 0 {
                    unlink(class, slab);
                    CLASSES[class].live_slabs -= 1;
                    // Invalidate before the page leaves the heap, so a stale
                    // pointer is diagnosed instead of mistaken for a slab.
                    (*slab).magic = 0;
                    memmap::free_frames(slab as u64, 1);
                    returned += 1;
                }
                slab = next;
            }
        }
        TRIMS += 1;
        PAGES_RETURNED += returned as u64;
    }
    returned
}

pub fn stats() -> Stats {
    let _guard = IrqGuard::new();
    let _heap = HEAP_LOCK.lock();
    // SAFETY: the guard excludes interrupts; this is a read-only snapshot.
    unsafe {
        let mut slabs = 0usize;
        let mut slots = 0usize;
        for class in 0..NUM_CLASSES {
            slabs += CLASSES[class].live_slabs;
            slots += CLASSES[class].used_slots;
        }
        Stats {
            ready: READY,
            slab_pages: slabs,
            slab_bytes: slabs * PAGE,
            slots_used: slots,
            used_bytes: LIVE_BYTES,
            peak_bytes: PEAK_BYTES,
            allocations: ALLOCATIONS,
            frees: FREES,
            failures: FAILURES,
            double_frees: DOUBLE_FREES,
            invalid_frees: INVALID_FREES,
            large_live: LARGE_LIVE,
            large_bytes: LARGE_BYTES,
            trims: TRIMS,
            pages_returned: PAGES_RETURNED,
            redzone_corruptions: REDZONE_CORRUPTIONS,
        }
    }
}

/// Full invariant walk: slab magic, class, slot geometry, free-list length,
/// used counters and the aggregate byte totals. Returns (slabs, errors).
pub fn audit() -> (usize, usize) {
    let _guard = IrqGuard::new();
    let _heap = HEAP_LOCK.lock();
    let mut slabs = 0usize;
    let mut errors = 0usize;
    // SAFETY: read-only walk; every pointer is checked against its page and
    // class geometry before dereferencing the next one.
    unsafe {
        if !READY {
            return (0, 0);
        }
        let mut total_bytes = 0usize;
        for class in 0..NUM_CLASSES {
            let size = CLASS_SIZES[class];
            let stride = size + SLOT_HEADER;
            let mut class_slabs = 0usize;
            let mut class_slots = 0usize;
            let mut slab = CLASSES[class].slabs;
            while !slab.is_null() {
                if (*slab).magic != SLAB_MAGIC {
                    errors += 1;
                    break;
                }
                if (*slab).class as usize != class {
                    errors += 1;
                }
                if (*slab).used as usize + (*slab).free_count as usize != (*slab).slots as usize {
                    errors += 1;
                }
                if (*slab).slots as usize != (PAGE - SLAB_HEADER) / stride {
                    errors += 1;
                }
                let mut free = 0usize;
                let mut cursor = (*slab).free;
                while !cursor.is_null() && free <= (*slab).slots as usize {
                    let offset = cursor as usize - slab as usize;
                    if offset < SLAB_HEADER
                        || offset >= PAGE
                        || (offset - SLAB_HEADER) % stride != 0
                    {
                        errors += 1;
                        break;
                    }
                    free += 1;
                    cursor = ptr::read(cursor as *const *mut u8);
                }
                if free != (*slab).free_count as usize {
                    errors += 1;
                }
                class_slabs += 1;
                class_slots += (*slab).used as usize;
                slab = (*slab).next;
            }
            if class_slabs != CLASSES[class].live_slabs {
                errors += 1;
            }
            if class_slots != CLASSES[class].used_slots {
                errors += 1;
            }
            if class_slots * size != CLASSES[class].used_bytes {
                errors += 1;
            }
            total_bytes += CLASSES[class].used_bytes;
            slabs += class_slabs;
        }
        if total_bytes + LARGE_BYTES != LIVE_BYTES {
            errors += 1;
        }
    }
    (slabs, errors)
}


pub struct SelfTest {
    pub checks: usize,
    pub failures: usize,
    pub peak_bytes: usize,
    pub slab_pages: usize,
}

impl SelfTest {
    fn check(&mut self, condition: bool, label: &str) {
        self.checks += 1;
        if !condition {
            self.failures += 1;
            crate::kprintln!("[heap] FAIL       {}", label);
        }
    }
}

/// Exercise the heap the way kernel code will use it: `Box`, `Vec`, every slab
/// class, multi-slab growth, alignment, the large path, double-free and foreign
/// pointer rejection, then an invariant audit after the pages are trimmed.
pub fn self_test() -> SelfTest {
    let mut test = SelfTest {
        checks: 0,
        failures: 0,
        peak_bytes: 0,
        slab_pages: 0,
    };
    // Start from the smallest possible slab set. Trim first, otherwise a
    // previously empty slab page from boot makes the final retention check
    // depend on unrelated history.
    let _ = trim();
    let baseline = stats();

    {
        let number = alloc::boxed::Box::new(0x1234_5678u32);
        test.check(*number == 0x1234_5678, "Box<u32> round-trip");
        let buffer = alloc::boxed::Box::new([0x5Au8; 96]);
        test.check(buffer.iter().all(|byte| *byte == 0x5A), "Box<[u8; 96]> contents");
    }

    {
        let mut values: alloc::vec::Vec<u64> = alloc::vec::Vec::new();
        for index in 0..4096u64 {
            values.push(index * 3 + 1);
        }
        let expected: u64 = (0..4096u64).map(|index| index * 3 + 1).sum();
        test.check(values.len() == 4096, "Vec length after growth");
        test.check(values.iter().copied().sum::<u64>() == expected, "Vec contents after growth");
        test.check(values[4095] == 4095 * 3 + 1, "Vec last element");
        values.truncate(100);
        values.shrink_to_fit();
        test.check(values.len() == 100 && values[99] == 298, "Vec truncate and shrink");
        for index in 0..1000u64 {
            values.push(index);
        }
        test.check(values.len() == 1100 && values[1099] == 999, "Vec regrowth after shrink");
    }

    for class in 0..NUM_CLASSES {
        let size = CLASS_SIZES[class];
        let expected = (class as u8).wrapping_add(0x40);
        let mut blocks = [ptr::null_mut::<u8>(); 6];
        let mut ok = true;
        for block in blocks.iter_mut() {
            let pointer = alloc_bytes(size, 8);
            if pointer.is_null() {
                ok = false;
                continue;
            }
            // SAFETY: `pointer` is a live allocation of exactly `size` bytes.
            unsafe { ptr::write_bytes(pointer, expected, size) };
            *block = pointer;
        }
        test.check(blocks.iter().all(|block| !block.is_null()), "slab class allocation");
        for block in blocks.iter() {
            if block.is_null() {
                ok = false;
                continue;
            }
            // SAFETY: live allocation of `size` bytes, fully initialised above.
            unsafe {
                if ptr::read(*block) != expected || ptr::read(block.add(size - 1)) != expected {
                    ok = false;
                }
            }
        }
        test.check(ok, "slab class pattern");
        for block in blocks {
            if !block.is_null() {
                // SAFETY: freed exactly once, no longer used afterwards.
                unsafe { free_bytes(block) };
            }
        }
    }

    {
        let mut blocks: alloc::vec::Vec<*mut u8> = alloc::vec::Vec::new();
        let mut ok = true;
        for index in 0..400usize {
            let block = alloc_bytes(64, 8);
            if block.is_null() {
                ok = false;
                break;
            }
            // SAFETY: fresh 64-byte allocation, written before publication.
            unsafe { ptr::write_volatile(block as *mut u64, index as u64) };
            blocks.push(block);
        }
        test.check(ok, "400 x 64 B allocations");
        test.check(stats().slab_pages >= baseline.slab_pages + 7, "multiple slabs created");
        for (index, block) in blocks.iter().enumerate() {
            // SAFETY: every entry is a live 64-byte allocation written above.
            if unsafe { ptr::read_volatile(*block as *const u64) } != index as u64 {
                ok = false;
            }
        }
        test.check(ok, "multi-slab contents");
        for block in blocks {
            // SAFETY: freed exactly once, no longer used afterwards.
            unsafe { free_bytes(block) };
        }
    }

    {
        let aligned = alloc_bytes(100, 4096);
        test.check(!aligned.is_null() && aligned as usize % 4096 == 0, "4 KiB alignment");
        if !aligned.is_null() {
            // SAFETY: live 100-byte allocation with 4 KiB alignment.
            unsafe {
                ptr::write_bytes(aligned, 0xAB, 100);
                test.check(ptr::read(aligned) == 0xAB, "aligned write and read");
                free_bytes(aligned);
            }
        }
    }

    {
        let before = stats();
        let large = alloc_bytes(100 * 1024, 64);
        let after = stats();
        test.check(!large.is_null(), "100 KiB allocation");
        test.check(after.large_live == before.large_live + 1, "large path accounting");
        if !large.is_null() {
            // SAFETY: live 100 KiB allocation, first and last byte written.
            unsafe {
                ptr::write_bytes(large, 0x11, 100 * 1024);
                test.check(
                    ptr::read(large) == 0x11 && ptr::read(large.add(100 * 1024 - 1)) == 0x11,
                    "large allocation contents",
                );
                free_bytes(large);
            }
        }
        test.check(stats().large_live == before.large_live, "large allocation freed");
    }

    {
        let before = stats();
        let block = alloc_bytes(30, 8);
        test.check(!block.is_null(), "redzone probe allocated");
        if !block.is_null() {
            // SAFETY: 30 live bytes; byte 30 is the first guard byte of the
            // 32-byte slab class. Corrupt it deliberately, then free.
            unsafe {
                ptr::write(block.add(30), 0x00);
                free_bytes(block);
            }
            let after = stats();
            test.check(
                after.redzone_corruptions == before.redzone_corruptions + 1,
                "slab redzone corruption detected",
            );
        }
    }

    {
        let before = stats();
        let large = alloc_bytes(2000, 8);
        test.check(!large.is_null(), "large redzone probe allocated");
        if !large.is_null() {
            // SAFETY: 2000 live bytes; byte 2000 starts the large guard area.
            unsafe {
                ptr::write(large.add(2000), 0x00);
                free_bytes(large);
            }
            let after = stats();
            test.check(
                after.redzone_corruptions == before.redzone_corruptions + 1,
                "large redzone corruption detected",
            );
        }
    }

    {
        let before = stats();
        let block = alloc_bytes(128, 8);
        test.check(!block.is_null(), "leak accounting probe allocated");
        if !block.is_null() {
            let live = stats();
            test.check(
                live.live_blocks() == before.live_blocks() + 1
                    && live.used_bytes == before.used_bytes + 128,
                "live allocation tracked",
            );
            // SAFETY: the probe is still owned and freed exactly once here.
            unsafe { free_bytes(block) };
            test.check(
                stats().live_blocks() == before.live_blocks()
                    && stats().used_bytes == before.used_bytes,
                "freed allocation removed from leak accounting",
            );
        }
    }

    {
        let before = stats();
        let block = alloc_bytes(32, 8);
        test.check(!block.is_null(), "double-free probe allocated");
        if !block.is_null() {
            // SAFETY: the second free is exactly what this test expects the
            // allocator to reject; it must not alter the free list.
            unsafe {
                free_bytes(block);
                let after_first = stats();
                free_bytes(block);
                let after_second = stats();
                test.check(
                    after_second.double_frees == after_first.double_frees + 1,
                    "double free detected",
                );
                test.check(
                    after_second.used_bytes == after_first.used_bytes,
                    "double free did not change accounting",
                );
            }
        }
        let after = stats();
        test.check(
            after.live_blocks() == before.live_blocks(),
            "live block count unchanged",
        );
    }

    {
        let before = stats();
        let mut stack_value = 0u64;
        // SAFETY: a stack address is deliberately passed to prove the
        // allocator rejects foreign pointers instead of corrupting itself.
        unsafe { free_bytes(&mut stack_value as *mut u64 as *mut u8) };
        let after = stats();
        test.check(
            after.invalid_frees == before.invalid_frees + 1,
            "foreign pointer rejected",
        );
        test.check(
            after.used_bytes == before.used_bytes,
            "foreign pointer did not change accounting",
        );
    }

    let returned = trim();
    test.check(returned > 0, "trim returned empty slabs");
    let final_stats = stats();
    // `trim` releases every slab without live objects. With an empty baseline
    // heap (the boot probe is freed already) no slab page may survive.
    // The exact live-byte check below proves there is no leak. A slab page
    // may legitimately remain for a baseline allocation; it must not grow
    // beyond the baseline slab count.
    let expected_pages = if baseline.used_bytes == 0 { 0 } else { baseline.slab_pages };
    test.check(final_stats.slab_pages <= expected_pages, "no slab pages leaked");
    test.check(final_stats.used_bytes == baseline.used_bytes, "no live bytes leaked");
    test.check(final_stats.peak_bytes > 0, "peak allocation tracked");
    let (slabs, errors) = audit();
    test.check(errors == 0, "allocator audit");
    let _ = slabs;

    test.peak_bytes = final_stats.peak_bytes;
    test.slab_pages = final_stats.slab_pages;
    test
}

/// `GlobalAlloc` bridge, so `Box`, `Vec`, `String` and friends use ANGEL HEAP.
pub struct AngelAlloc;

// SAFETY: `alloc_bytes` returns either null or a block of at least `size`
// bytes aligned to `align`, exclusively owned by the caller. `free_bytes`
// accepts exactly those pointers and rejects anything else. The heap never
// hands the same live block to two callers.
unsafe impl GlobalAlloc for AngelAlloc {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        alloc_bytes(layout.size(), layout.align())
    }

    unsafe fn dealloc(&self, pointer: *mut u8, _layout: Layout) {
        free_bytes(pointer)
    }

    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        let pointer = alloc_bytes(layout.size(), layout.align());
        if !pointer.is_null() {
            // SAFETY: the allocation is live and at least `size` bytes long.
            ptr::write_bytes(pointer, 0, layout.size());
        }
        pointer
    }

    unsafe fn realloc(&self, pointer: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        if pointer.is_null() {
            return alloc_bytes(new_size, layout.align());
        }
        if new_size == 0 {
            free_bytes(pointer);
            return ptr::null_mut();
        }
        // Shrinking (or growing inside the same slab class) keeps the block.
        if let Some(capacity) = capacity_of(pointer) {
            if new_size <= capacity {
                return pointer;
            }
        }
        let new_pointer = alloc_bytes(new_size, layout.align());
        if !new_pointer.is_null() {
            // SAFETY: both blocks are live and owned here; the copy stays
            // inside the old and the new allocation.
            ptr::copy_nonoverlapping(pointer, new_pointer, layout.size().min(new_size));
            free_bytes(pointer);
        }
        new_pointer
    }
}

/// Usable bytes behind a live allocation, used by `realloc` to avoid copies.
fn capacity_of(pointer: *mut u8) -> Option<usize> {
    let address = pointer as usize;
    // SAFETY: read-only probe of headers that are validated before use.
    unsafe {
        if address >= SLAB_HEADER {
            let header = ptr::read_unaligned((address - SLAB_HEADER) as *const LargeHeader);
            if header.magic == LARGE_MAGIC
                && header.check == large_check(header.base as usize, header.order, header.size)
                && address >= header.base as usize
                && address + header.size <= header.base as usize + (1usize << header.order) * PAGE
            {
                return Some(header.size);
            }
        }
        let page = address & !(PAGE - 1);
        let slab = page as *const Slab;
        if (*slab).magic == SLAB_MAGIC {
            let class = (*slab).class as usize;
            if class < NUM_CLASSES {
                let size = CLASS_SIZES[class];
                let Some(raw) = address.checked_sub(SLOT_HEADER) else {
                    return None;
                };
                let offset = raw - page;
                let stride = size + SLOT_HEADER;
                let header = ptr::read_unaligned(raw as *const SlotHeader);
                if offset >= SLAB_HEADER
                    && offset < PAGE
                    && (offset - SLAB_HEADER) % stride == 0
                    && header.magic == SLOT_MAGIC
                    && header.requested as usize <= size
                {
                    return Some(size);
                }
            }
        }
    }
    None
}
