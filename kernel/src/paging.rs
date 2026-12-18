//! ANGEL MEMORY — virtual memory and W^X (M1).
//!
//! The kernel builds its own 4-level page tables, identity-maps the RAM it knows
//! about with 2 MiB pages, and loads its own CR3. Once the PE image is located,
//! the 2 MiB regions that cover the image are split into 4 KiB pages so the
//! section table decides the permissions:
//!
//! * executable sections → read-only + executable (RX),
//! * writable sections    → writable + non-executable (RW+NX),
//! * everything else      → read-only + non-executable (RO+NX).
//!
//! All RAM outside the image is mapped writable and non-executable, so heap,
//! stacks and page tables can never be executed. `EFER.NXE` and `CR0.WP` are
//! enabled before the own CR3 is loaded; without them NX bits and read-only
//! kernel pages would not be enforced.
//!
//! Faults are still fatal by policy (ADR-0003). The permission test therefore
//! verifies the page-table entries instead of provoking a fault that would halt
//! the machine.
//!
//! All page-table frames come from the buddy allocator and are zeroed, so a
//! stale free-list link can never be interpreted as a present entry.

use core::arch::asm;
use core::sync::atomic::Ordering;

use crate::{arch, cpu, kimage, memmap};

#[path = "ring3.rs"]
mod ring3;

const PRESENT: u64 = 1 << 0;
const WRITE: u64 = 1 << 1;
const USER: u64 = 1 << 2;
const PWT: u64 = 1 << 3;
const PCD: u64 = 1 << 4;
const HUGE: u64 = 1 << 7;
const NX: u64 = 1 << 63;
const ADDR_MASK: u64 = 0x000F_FFFF_FFFF_F000;
const ENTRIES: usize = 512;
const MIB2: u64 = 2 * 1024 * 1024;
const GIB: u64 = 1024 * 1024 * 1024;
const PAGE: u64 = memmap::PAGE_SIZE;

const EFER_NXE: u64 = 1 << 11;
const CR4_SMEP: u64 = 1 << 20;
const CR4_SMAP: u64 = 1 << 21;

/// User window, in PML4 slot 1.
///
/// The kernel identity-maps physical RAM at its own address inside PML4[0]
/// (0..512 GiB of VA). A user window placed inside that slot is therefore only
/// free while RAM stays below it: the old base of 1 GiB worked on a 512 MiB
/// machine and collided with the identity map on every machine with 1 GiB or
/// more, because PDPT[1] was already a 2 MiB-leaf identity entry shared with
/// the kernel. Starting at 512 GiB puts the user window in PML4[1], a slot the
/// identity map can never reach, so the size of RAM no longer matters.
pub const USER_BASE: u64 = 0x0000_0080_0000_0000;
pub const USER_LIMIT: u64 = USER_BASE + 64 * GIB;
pub const USER_STACK_TOP: u64 = USER_BASE + 0x1000_0000;
/// First byte of virtual address space the identity map can occupy.
pub const IDENTITY_LIMIT: u64 = GIB * 512;
const CR0_WP: u64 = 1 << 16;
const MSR_EFER: u32 = 0xC000_0080;

static mut ROOT: u64 = 0;
static mut MAPPED_BYTES: u64 = 0;
static mut WX_ACTIVE: bool = false;
static mut TEXT_BYTES: u64 = 0;
static mut RO_BYTES: u64 = 0;
static mut RW_BYTES: u64 = 0;
static mut IMAGE_BASE: u64 = 0;
static mut IMAGE_BYTES: u64 = 0;
static mut WX_CONFLICTS: usize = 0;

pub struct Stats {
    pub root: u64,
    pub mapped_bytes: u64,
    pub active: bool,
    pub wx_active: bool,
    pub text_bytes: u64,
    pub ro_bytes: u64,
    pub rw_bytes: u64,
    pub image_base: u64,
    pub image_bytes: u64,
    pub wx_conflicts: usize,
    pub nx: bool,
    pub wp: bool,
    pub smep: bool,
    pub smap: bool,
}

pub struct Permissions {
    pub writable: bool,
    pub executable: bool,
    /// Page-level cache disable (PCD), set for MMIO mappings.
    pub uncached: bool,
    pub page_size: u64,
    pub physical: u64,
}

/// Build the page tables and switch to them. Returns false if a frame could not
/// be allocated; the caller treats that as fatal.
pub fn init() -> bool {
    let ram_bytes = memmap::stats().frame_total as u64 * memmap::PAGE_SIZE;
    if ram_bytes == 0 {
        return false;
    }
    // Round up to whole 2 MiB pages, then cover the range with 1 GiB tables.
    let mapped = (ram_bytes + MIB2 - 1) / MIB2 * MIB2;
    let tables = ((mapped + GIB - 1) / GIB).max(1) as usize;
    // The identity map must stay inside PML4[0]; PML4[1] is the user window.
    // A machine with more than 512 GiB of RAM is outside this design and is
    // refused instead of silently overwriting a page-table slot.
    if tables > ENTRIES {
        return false;
    }

    let root = match memmap::alloc_zeroed_frame() {
        Some(frame) => frame,
        None => return false,
    };
    let pdpt = match memmap::alloc_zeroed_frame() {
        Some(frame) => frame,
        None => return false,
    };

    unsafe {
        // PML4[0] -> PDPT. The low half is identity-mapped RAM; the high half is
        // reserved for kernel objects and user address spaces.
        core::ptr::write_volatile(root as *mut u64, pdpt | PRESENT | WRITE);

        for index in 0..tables {
            let pd = match memmap::alloc_zeroed_frame() {
                Some(frame) => frame,
                None => return false,
            };
            core::ptr::write_volatile((pdpt as *mut u64).add(index), pd | PRESENT | WRITE);
            for entry in 0..ENTRIES {
                let physical = ((index * ENTRIES + entry) as u64) * MIB2;
                if physical >= mapped {
                    break;
                }
                core::ptr::write_volatile(
                    (pd as *mut u64).add(entry),
                    physical | PRESENT | WRITE | HUGE,
                );
            }
        }

        ROOT = root;
        MAPPED_BYTES = mapped;

        // The fixed-address kernel ELF is still identity-mapped. Its linker
        // symbols define text/rodata/data/BSS boundaries; no PE header is
        // parsed on the bare-metal target. If the symbols are inconsistent,
        // leave the identity mapping executable and report it.
        if let Some(image) = kimage::discover() {
            IMAGE_BASE = image.base;
            IMAGE_BYTES = image.size;
            WX_CONFLICTS = image.conflicts;
            let failures = protect_image(&image);
            // NX bits are already written, so NXE must be enabled even when a
            // page-table split failed; the failed region stays executable.
            enable_nx();
            enable_wp();
            enable_smep_smap();
            WX_ACTIVE = failures == 0;
        }

        // Load our own CR3: from here on, translation is AngelOS-owned.
        asm!("mov cr3, {}", in(reg) root, options(nostack, preserves_flags));
    }
    true
}

/// Split every 2 MiB region that overlaps the image, apply section permissions,
/// and mark all other RAM non-executable. Returns the number of regions that
/// could not be split.
///
/// # Safety
///
/// Runs during boot, before the own CR3 is loaded, with the image identity
/// mapped. Every page-table pointer comes from the buddy allocator.
unsafe fn protect_image(image: &kimage::Image) -> usize {
    let image_start = image.base;
    let image_end = image.base.saturating_add(image.size);
    let start = image_start & !(MIB2 - 1);
    let end = (image_end + MIB2 - 1) & !(MIB2 - 1);
    let mut failures = 0usize;

    let root = unsafe { ROOT };
    if root == 0 {
        return 1;
    }
    let pdpt_entry = unsafe { core::ptr::read_volatile(root as *const u64) };
    let pdpt = pdpt_entry & ADDR_MASK;

    for pdpt_index in 0..ENTRIES {
        let slot = unsafe { (pdpt as *mut u64).add(pdpt_index) };
        let pdpt_value = unsafe { core::ptr::read_volatile(slot) };
        if pdpt_value & PRESENT == 0 || pdpt_value & HUGE != 0 {
            continue;
        }
        let pd = pdpt_value & ADDR_MASK;
        let base_va = pdpt_index as u64 * ENTRIES as u64 * MIB2;

        for entry in 0..ENTRIES {
            let pd_slot = unsafe { (pd as *mut u64).add(entry) };
            let leaf = unsafe { core::ptr::read_volatile(pd_slot) };
            if leaf & PRESENT == 0 || leaf & HUGE == 0 {
                continue;
            }
            let entry_va = base_va + entry as u64 * MIB2;
            let entry_end = entry_va + MIB2;

            if entry_end <= start || entry_va >= end {
                // RAM outside the image is data: writable, never executable.
                unsafe { core::ptr::write_volatile(pd_slot, leaf | NX) };
                continue;
            }

            let table = match memmap::alloc_zeroed_frame() {
                Some(frame) => frame,
                None => {
                    failures += 1;
                    continue;
                }
            };
            let physical = leaf & ADDR_MASK;
            for page in 0..ENTRIES {
                let page_va = entry_va + page as u64 * PAGE;
                let page_pa = physical + page as u64 * PAGE;
                let mut flags = PRESENT | WRITE | NX;
                if page_va >= image_start && page_va < image_end {
                    let (writable, executable) = image.protection(page_va);
                    flags = PRESENT
                        | if writable { WRITE } else { 0 }
                        | if executable { 0 } else { NX };
                    if executable {
                        unsafe { TEXT_BYTES += PAGE };
                    } else if writable {
                        unsafe { RW_BYTES += PAGE };
                    } else {
                        unsafe { RO_BYTES += PAGE };
                    }
                }
                unsafe { core::ptr::write_volatile((table as *mut u64).add(page), page_pa | flags) };
            }
            unsafe { core::ptr::write_volatile(pd_slot, table | PRESENT | WRITE) };
        }
    }
    failures
}

/// Enable `EFER.NXE`; without it, a set NX bit is a reserved-bit page fault.
unsafe fn enable_nx() {
    let low: u32;
    let high: u32;
    unsafe {
        asm!("rdmsr", in("ecx") MSR_EFER, out("eax") low, out("edx") high, options(nomem, nostack));
    }
    let mut efer = ((high as u64) << 32) | low as u64;
    if efer & EFER_NXE == 0 {
        efer |= EFER_NXE;
        unsafe {
            asm!(
                "wrmsr",
                in("ecx") MSR_EFER,
                in("eax") efer as u32,
                in("edx") (efer >> 32) as u32,
                options(nomem, nostack)
            );
        }
    }
}

/// Enable `CR0.WP`, so ring-0 writes obey read-only page bits.
unsafe fn enable_wp() {
    let cr0: u64;
    unsafe {
        asm!("mov {}, cr0", out(reg) cr0, options(nomem, nostack, preserves_flags));
        asm!("mov cr0, {}", in(reg) cr0 | CR0_WP, options(nomem, nostack, preserves_flags));
    }
}

pub fn nx_enabled() -> bool {
    let low: u32;
    let high: u32;
    unsafe {
        asm!("rdmsr", in("ecx") MSR_EFER, out("eax") low, out("edx") high, options(nomem, nostack));
    }
    (((high as u64) << 32) | low as u64) & EFER_NXE != 0
}

pub fn wp_enabled() -> bool {
    let cr0: u64;
    unsafe {
        asm!("mov {}, cr0", out(reg) cr0, options(nomem, nostack, preserves_flags));
    }
    cr0 & CR0_WP != 0
}

/// Enable SMEP/SMAP when the CPU advertises them. SMEP makes ring-0
/// instruction fetch from a user page fault; SMAP makes data access to a user
/// page fault unless AC is set (see `user_access_begin`/`user_access_end`).
unsafe fn enable_smep_smap() {
    let features = cpu::info().features;
    let mut cr4: u64;
    unsafe { asm!("mov {}, cr4", out(reg) cr4, options(nomem, nostack, preserves_flags)) };
    if features & cpu::F_SMEP != 0 {
        cr4 |= CR4_SMEP;
    }
    if features & cpu::F_SMAP != 0 {
        cr4 |= CR4_SMAP;
    }
    // XMM instructions in ring 3 need OSFXSR and OSXMMEXCPT even when the
    // firmware happened to leave them clear on this CPU.
    cr4 |= (1 << 9) | (1 << 10);
    unsafe { asm!("mov cr4, {}", in(reg) cr4, options(nomem, nostack, preserves_flags)) };
}

/// Set the hardening bits on an AP after its trampoline has entered long mode.
pub fn enable_smep_smap_this_cpu() {
    unsafe { enable_smep_smap() }
}

pub fn smep_enabled() -> bool {
    let cr4: u64;
    unsafe { asm!("mov {}, cr4", out(reg) cr4, options(nomem, nostack, preserves_flags)) };
    cr4 & CR4_SMEP != 0
}

pub fn smap_enabled() -> bool {
    let cr4: u64;
    unsafe { asm!("mov {}, cr4", out(reg) cr4, options(nomem, nostack, preserves_flags)) };
    cr4 & CR4_SMAP != 0
}

/// Allow supervisor access to user pages for the enclosed copy. The caller must
/// ensure that no scheduling or untrusted code runs before `user_access_end`.
pub fn user_access_begin() {
    if smap_enabled() {
        unsafe { asm!("stac", options(nomem, nostack, preserves_flags)) };
    }
}

pub fn user_access_end() {
    if smap_enabled() {
        unsafe { asm!("clac", options(nomem, nostack, preserves_flags)) };
    }
}

pub fn stats() -> Stats {
    let (root, mapped, wx, text, ro, rw, base, bytes, conflicts) = unsafe {
        (
            ROOT,
            MAPPED_BYTES,
            WX_ACTIVE,
            TEXT_BYTES,
            RO_BYTES,
            RW_BYTES,
            IMAGE_BASE,
            IMAGE_BYTES,
            WX_CONFLICTS,
        )
    };
    Stats {
        root,
        mapped_bytes: mapped,
        active: is_active(),
        wx_active: wx,
        text_bytes: text,
        ro_bytes: ro,
        rw_bytes: rw,
        image_base: base,
        image_bytes: bytes,
        wx_conflicts: conflicts,
        nx: nx_enabled(),
        wp: wp_enabled(),
        smep: smep_enabled(),
        smap: smap_enabled(),
    }
}

pub fn root() -> u64 {
    unsafe { ROOT }
}

pub fn mapped_bytes() -> u64 {
    unsafe { MAPPED_BYTES }
}

pub fn is_active() -> bool {
    let cr0: u64;
    let cr3: u64;
    unsafe {
        asm!("mov {}, cr0", out(reg) cr0, options(nomem, nostack, preserves_flags));
        asm!("mov {}, cr3", out(reg) cr3, options(nomem, nostack, preserves_flags));
    }
    cr0 & (1 << 31) != 0 && cr3 == unsafe { ROOT }
}

unsafe fn entry(table: u64, index: usize) -> *mut u64 {
    unsafe { (table as *mut u64).add(index) }
}

/// Walk to the page-table entry for `va`, creating intermediate tables when
/// asked. Returns None for non-present paths (or a 2 MiB entry where a 4 KiB
/// table is required).
unsafe fn walk(va: u64, create: bool) -> Option<*mut u64> {
    let mut table = unsafe { ROOT };
    if table == 0 {
        return None;
    }
    for level in [39u32, 30, 21] {
        let index = ((va >> level) & 0x1FF) as usize;
        let slot = unsafe { entry(table, index) };
        let value = unsafe { core::ptr::read_volatile(slot) };
        if value & PRESENT == 0 {
            if !create {
                return None;
            }
            let next = match memmap::alloc_zeroed_frame() {
                Some(frame) => frame,
                None => return None,
            };
            unsafe { core::ptr::write_volatile(slot, next | PRESENT | WRITE) };
            table = next;
        } else {
            if value & HUGE != 0 {
                return None;
            }
            table = value & ADDR_MASK;
        }
    }
    Some(unsafe { entry(table, ((va >> 12) & 0x1FF) as usize) })
}

struct Leaf {
    entry: u64,
    size: u64,
}

/// Resolve the leaf entry for `va`, accepting 1 GiB, 2 MiB and 4 KiB pages.
unsafe fn leaf(va: u64) -> Option<Leaf> {
    let mut table = unsafe { ROOT };
    if table == 0 {
        return None;
    }
    for level in [39u32, 30, 21] {
        let index = ((va >> level) & 0x1FF) as usize;
        let slot = unsafe { entry(table, index) };
        let value = unsafe { core::ptr::read_volatile(slot) };
        if value & PRESENT == 0 {
            return None;
        }
        if value & HUGE != 0 {
            if level == 39 {
                return None;
            }
            return Some(Leaf {
                entry: value,
                size: 1u64 << level,
            });
        }
        table = value & ADDR_MASK;
    }
    let slot = unsafe { entry(table, ((va >> 12) & 0x1FF) as usize) };
    let value = unsafe { core::ptr::read_volatile(slot) };
    if value & PRESENT == 0 {
        return None;
    }
    Some(Leaf {
        entry: value,
        size: PAGE,
    })
}

/// Hybrid mapping of one 4 KiB page: data, writable, never executable.
pub fn map_page(va: u64, pa: u64, writable: bool) -> bool {
    if va % PAGE != 0 || pa % PAGE != 0 {
        return false;
    }
    let slot = match unsafe { walk(va, true) } {
        Some(slot) => slot,
        None => return false,
    };
    let flags = PRESENT | NX | if writable { WRITE } else { 0 };
    unsafe { core::ptr::write_volatile(slot, pa | flags) };
    unsafe { asm!("invlpg [{}]", in(reg) va, options(nostack, preserves_flags)) };
    true
}

/// Largest MMIO window a driver may map in one call: 256 MiB. A faulty caller
/// with an oversized length must fail fast instead of allocating page-table
/// frames in a long loop and starving the heap and the rest of the boot.
const MAX_MMIO_PAGES: usize = 1 << 16;

/// Identity-map a device MMIO window: writable, non-executable and uncached
/// (`PCD`/`PWT`). Used for LAPIC, IOAPIC and HPET registers.
pub fn map_mmio(pa: u64, bytes: usize) -> bool {
    if pa % PAGE != 0 || bytes == 0 {
        return false;
    }
    let Some(rounded) = bytes.checked_add(PAGE as usize - 1) else {
        return false;
    };
    let pages = rounded / PAGE as usize;
    if pages > MAX_MMIO_PAGES {
        return false;
    }
    for index in 0..pages {
        let address = pa + index as u64 * PAGE;
        let slot = match unsafe { walk(address, true) } {
            Some(slot) => slot,
            None => return false,
        };
        let flags = PRESENT | WRITE | NX | PWT | PCD;
        unsafe { core::ptr::write_volatile(slot, address | flags) };
        unsafe { asm!("invlpg [{}]", in(reg) address, options(nostack, preserves_flags)) };
    }
    true
}

/// Change the permissions of one 4 KiB page, splitting a 2 MiB leaf first.
/// Used for the low-memory AP trampoline: copied writable, then made RX.
pub fn set_page_permissions(va: u64, writable: bool, executable: bool) -> bool {
    if va % PAGE != 0 {
        return false;
    }
    let leaf = match unsafe { leaf(va) } {
        Some(leaf) => leaf,
        None => return false,
    };
    if leaf.size == MIB2 {
        if !unsafe { split_2m(va) } {
            return false;
        }
    } else if leaf.size != PAGE {
        return false;
    }
    let slot = match unsafe { walk(va, false) } {
        Some(slot) => slot,
        None => return false,
    };
    let value = unsafe { core::ptr::read_volatile(slot) };
    let flags = PRESENT
        | if writable { WRITE } else { 0 }
        | if executable { 0 } else { NX };
    unsafe { core::ptr::write_volatile(slot, (value & ADDR_MASK) | flags) };
    unsafe { asm!("invlpg [{}]", in(reg) va, options(nostack, preserves_flags)) };
    true
}

/// Split the 2 MiB leaf covering `va` into 512 4 KiB pages. The new pages keep
/// the old physical base, are writable and NX until explicitly changed.
unsafe fn split_2m(va: u64) -> bool {
    let root = unsafe { ROOT };
    if root == 0 {
        return false;
    }
    let pdpt = unsafe { core::ptr::read_volatile(root as *const u64) } & ADDR_MASK;
    let pd_slot = unsafe { entry(pdpt, ((va >> 30) & 0x1FF) as usize) };
    let pd = unsafe { core::ptr::read_volatile(pd_slot) } & ADDR_MASK;
    let slot = unsafe { entry(pd, ((va >> 21) & 0x1FF) as usize) };
    let value = unsafe { core::ptr::read_volatile(slot) };
    if value & PRESENT == 0 {
        return false;
    }
    if value & HUGE == 0 {
        return true;
    }
    let table = match memmap::alloc_zeroed_frame() {
        Some(frame) => frame,
        None => return false,
    };
    let physical = value & ADDR_MASK;
    for page in 0..ENTRIES {
        unsafe {
            core::ptr::write_volatile(
                (table as *mut u64).add(page),
                (physical + page as u64 * PAGE) | PRESENT | WRITE | NX,
            )
        };
    }
    unsafe { core::ptr::write_volatile(slot, table | PRESENT | WRITE) };
    // A stale 2 MiB TLB entry could still be used otherwise.
    unsafe {
        let cr3: u64;
        asm!("mov {}, cr3", out(reg) cr3, options(nomem, nostack));
        asm!("mov cr3, {}", in(reg) cr3, options(nomem, nostack));
    }
    true
}

pub fn unmap_page(va: u64) -> bool {
    if va % PAGE != 0 {
        return false;
    }
    let slot = match unsafe { walk(va, false) } {
        Some(slot) => slot,
        None => return false,
    };
    let value = unsafe { core::ptr::read_volatile(slot) };
    if value & PRESENT == 0 {
        return false;
    }
    unsafe { core::ptr::write_volatile(slot, 0) };
    unsafe { asm!("invlpg [{}]", in(reg) va, options(nostack, preserves_flags)) };
    true
}

/// Create a new process address space. The kernel's PML4[0] subtree is copied
/// so kernel text/data/stacks remain mapped supervisor-only. PML4[1] stays
/// empty: the user window lives there and its PDPT/PD/PT tables are allocated
/// on demand, so no user page table is ever shared with the kernel.
pub fn create_user_root() -> Option<u64> {
    let kernel_root = unsafe { ROOT };
    if kernel_root == 0 {
        return None;
    }
    let kernel_pdpt = unsafe { core::ptr::read_volatile(kernel_root as *const u64) } & ADDR_MASK;
    if kernel_pdpt == 0 {
        return None;
    }
    let root = memmap::alloc_zeroed_frame()?;
    let pdpt = memmap::alloc_zeroed_frame()?;
    let root_entry = match ring3::user_kernel_root_entry(pdpt) {
        Some(entry) => entry,
        None => {
            memmap::free_frames(root, 1);
            memmap::free_frames(pdpt, 1);
            return None;
        }
    };
    // SAFETY: both frames come from the buddy allocator and are zeroed; the
    // kernel PDPT is a live page-table frame owned by the kernel.
    unsafe {
        // Keep the kernel's lower-half mappings verbatim. Their leaves are
        // supervisor only, so U/S on the root entry does not expose kernel
        // memory to ring 3.
        let kernel = &*(kernel_pdpt as *const [u64; ENTRIES]);
        let out = &mut *(pdpt as *mut [u64; ENTRIES]);
        ring3::copy_kernel_pdpt(kernel, out);
        core::ptr::write_volatile(root as *mut u64, root_entry);
    }
    // PML4[1] (= USER_BASE, 512 GiB) is deliberately left empty, and
    // walk_in() allocates its tables. The identity map never populates it,
    // whatever the size of RAM.
    Some(root)
}

/// Deep-copy a process address space for fork(): every present user page gets
/// a fresh frame with the same contents and permissions. The kernel's shared
/// low-half tables are built by `create_user_root`.
pub fn clone_user_root(source: u64) -> Option<u64> {
    if source == 0 {
        return None;
    }
    let dest = create_user_root()?;
    let mut address = USER_BASE;
    while address < USER_LIMIT {
        if let Some(leaf) = unsafe { user_leaf(source, address) } {
            if leaf.entry & USER == 0 {
                address += PAGE;
                continue;
            }
            let frame = match memmap::alloc_zeroed_frame() {
                Some(frame) => frame,
                None => {
                    destroy_user_root(dest);
                    return None;
                }
            };
            let physical = leaf.entry & ADDR_MASK;
            // SAFETY: both frames are live, distinct 4 KiB RAM frames reachable
            // through the kernel identity map.
            unsafe {
                core::ptr::copy_nonoverlapping(
                    physical as *const u8,
                    frame as *mut u8,
                    PAGE as usize,
                );
            }
            let writable = leaf.entry & WRITE != 0;
            let executable = leaf.entry & NX == 0;
            if !map_user_page(dest, address, frame, writable, executable) {
                memmap::free_frames(frame, 1);
                destroy_user_root(dest);
                return None;
            }
        }
        address += PAGE;
    }
    Some(dest)
}

pub fn switch_user_root(root: u64) {
    if root == 0 {
        return;
    }
    crate::smp::current()
        .active_root
        .store(root, Ordering::Release);
    // A CR3 write invalidates the TLB even when the value is unchanged. Kernel
    // threads all share the kernel root, so skipping the no-op switch avoids a
    // full TLB flush on every kernel-to-kernel context switch. Explicit page
    // table changes still invalidate their own leaf via invlpg / flush_local_tlb.
    if current_cr3() == root {
        return;
    }
    // SAFETY: root is a PML4 built by `create_user_root`; the kernel's own low
    // mappings are present in it, so the next instruction and stack stay valid.
    unsafe {
        asm!("mov cr3, {}", in(reg) root, options(nostack, preserves_flags));
    }
}

pub fn switch_kernel_root() {
    let root = unsafe { ROOT };
    if root != 0 {
        switch_user_root(root);
    }
}

unsafe fn walk_in(root: u64, va: u64, create: bool) -> Option<*mut u64> {
    let mut table = root;
    if table == 0 {
        return None;
    }
    for level in [39u32, 30, 21] {
        let index = ((va >> level) & 0x1FF) as usize;
        let slot = unsafe { (table as *mut u64).add(index) };
        let value = unsafe { core::ptr::read_volatile(slot) };
        if value & PRESENT == 0 {
            if !create {
                return None;
            }
            let next = memmap::alloc_zeroed_frame()?;
            let Some(entry) = ring3::user_table_entry(next) else {
                memmap::free_frames(next, 1);
                return None;
            };
            unsafe { core::ptr::write_volatile(slot, entry) };
            table = next;
        } else {
            if value & HUGE != 0 {
                return None;
            }
            table = value & ADDR_MASK;
        }
    }
    Some(unsafe { (table as *mut u64).add(((va >> 12) & 0x1FF) as usize) })
}

unsafe fn user_leaf(root: u64, va: u64) -> Option<Leaf> {
    let mut table = root;
    if table == 0 {
        return None;
    }
    for level in [39u32, 30, 21] {
        let index = ((va >> level) & 0x1FF) as usize;
        let value = unsafe { core::ptr::read_volatile((table as *const u64).add(index)) };
        if value & PRESENT == 0 {
            return None;
        }
        if value & HUGE != 0 {
            return None;
        }
        table = value & ADDR_MASK;
    }
    let value = unsafe {
        core::ptr::read_volatile((table as *const u64).add(((va >> 12) & 0x1FF) as usize))
    };
    if value & PRESENT == 0 {
        return None;
    }
    Some(Leaf {
        entry: value,
        size: PAGE,
    })
}

/// Map one user page. Both W+X and addresses outside the user window are
/// rejected; every level gets U/S so ring 3 can traverse it.
pub fn map_user_page(root: u64, va: u64, pa: u64, writable: bool, executable: bool) -> bool {
    map_user_page_policy(root, va, pa, writable, executable, false)
}

/// Map one user page allowing writable and executable together. Linux JIT
/// allocators request RWX pages inside their reserved arena on x86-64.
pub fn map_user_page_rwx(root: u64, va: u64, pa: u64, writable: bool, executable: bool) -> bool {
    map_user_page_policy(root, va, pa, writable, executable, true)
}

fn map_user_page_policy(
    root: u64,
    va: u64,
    pa: u64,
    writable: bool,
    executable: bool,
    allow_wx: bool,
) -> bool {
    if root == 0
        || va % PAGE != 0
        || pa % PAGE != 0
        || va < USER_BASE
        || va >= USER_LIMIT
    {
        return false;
    }
    let flags = if allow_wx && writable && executable {
        ring3::PRESENT | ring3::USER | ring3::WRITE
    } else {
        let Some(flags) = ring3::user_leaf_flags(writable, executable) else {
            return false;
        };
        flags
    };
    let slot = match unsafe { walk_in(root, va, true) } {
        Some(slot) => slot,
        None => return false,
    };
    unsafe { core::ptr::write_volatile(slot, pa | flags) };
    let active = current_cr3();
    if active == root {
        unsafe { asm!("invlpg [{}]", in(reg) va, options(nostack, preserves_flags)) };
    }
    // If another CPU currently runs this address space, reload its CR3.
    let _ = crate::smp::tlb_shootdown_root(root);
    true
}

pub fn unmap_user_page(root: u64, va: u64) -> bool {
    if root == 0 || va % PAGE != 0 || va < USER_BASE || va >= USER_LIMIT {
        return false;
    }
    let Some(leaf) = (unsafe { user_leaf(root, va) }) else {
        return false;
    };
    if leaf.entry & USER == 0 {
        return false;
    }
    let slot = match unsafe { walk_in(root, va, false) } {
        Some(slot) => slot,
        None => return false,
    };
    unsafe { core::ptr::write_volatile(slot, 0) };
    if current_cr3() == root {
        unsafe { asm!("invlpg [{}]", in(reg) va, options(nostack, preserves_flags)) };
    }
    let _ = crate::smp::tlb_shootdown_root(root);
    true
}

/// Check that every byte in `[address, address+length)` is mapped user-visible
/// with at least the requested permissions in `root`. This is the syscall
/// pointer validator; it never dereferences the pointer.
pub fn user_range_ok(root: u64, address: u64, length: u64, writable: bool, executable: bool) -> bool {
    if length == 0 {
        return true;
    }
    if root == 0 || !ring3::user_range_in_window(address, length, USER_BASE, USER_LIMIT) {
        return false;
    }
    let end = address + length;
    let mut page = address & !(PAGE - 1);
    while page < end {
        let Some(leaf) = (unsafe { user_leaf(root, page) }) else {
            return false;
        };
        if !ring3::user_entry_allows(leaf.entry, writable, executable) {
            return false;
        }
        page += PAGE;
    }
    true
}

/// Free every user page and user page-table frame in a process root. The
/// kernel's shared low-half subtree (PML4[0]) is copied by value, so only the
/// copied PDPT frame belongs to the process; every table below it is shared
/// with the kernel and must never be freed here.
pub fn destroy_user_root(root: u64) -> bool {
    if root == 0 || root == unsafe { ROOT } {
        return false;
    }
    let copied_pdpt = unsafe { core::ptr::read_volatile(root as *const u64) } & ADDR_MASK;
    if copied_pdpt == 0 {
        return false;
    }
    // SAFETY: root is a live PML4 owned by this process, and every frame
    // reached here was allocated by walk_in() for that process only.
    unsafe {
        // PML4[0] is the shared kernel identity map: free only its copied PDPT.
        // PML4[1] and above exist only for this process and are freed whole.
        for pml4_index in 1..ENTRIES {
            let pml4_slot = (root as *mut u64).add(pml4_index);
            let pml4_value = core::ptr::read_volatile(pml4_slot);
            if pml4_value & PRESENT == 0 {
                continue;
            }
            let pdpt = pml4_value & ADDR_MASK;
            for pdpt_index in 0..ENTRIES {
                let pdpt_slot = (pdpt as *mut u64).add(pdpt_index);
                let pdpt_value = core::ptr::read_volatile(pdpt_slot);
                if pdpt_value & PRESENT == 0 {
                    continue;
                }
                if pdpt_value & HUGE != 0 {
                    core::ptr::write_volatile(pdpt_slot, 0);
                    continue;
                }
                let pd = pdpt_value & ADDR_MASK;
                for pd_index in 0..ENTRIES {
                    let pd_slot = (pd as *mut u64).add(pd_index);
                    let pd_value = core::ptr::read_volatile(pd_slot);
                    if pd_value & PRESENT == 0 {
                        continue;
                    }
                    if pd_value & HUGE != 0 {
                        core::ptr::write_volatile(pd_slot, 0);
                        continue;
                    }
                    let pt = pd_value & ADDR_MASK;
                    for pt_index in 0..ENTRIES {
                        let pt_slot = (pt as *mut u64).add(pt_index);
                        let leaf = core::ptr::read_volatile(pt_slot);
                        if leaf & PRESENT != 0 {
                            let frame = leaf & ADDR_MASK;
                            if !crate::linux_shm::owns_frame(frame) {
                                memmap::free_frames(frame, 1);
                            }
                        }
                    }
                    memmap::free_frames(pt, 1);
                }
                memmap::free_frames(pd, 1);
            }
            memmap::free_frames(pdpt, 1);
            core::ptr::write_volatile(pml4_slot, 0);
        }
        memmap::free_frames(copied_pdpt, 1);
        memmap::free_frames(root, 1);
    }
    true
}

fn current_cr3() -> u64 {
    let value: u64;
    unsafe { asm!("mov {}, cr3", out(reg) value, options(nomem, nostack, preserves_flags)) };
    value & !0xFFF
}

pub fn flush_local_tlb() {
    let cr3: u64;
    // SAFETY: CR3 is the current root; reloading it only invalidates TLB entries.
    unsafe {
        asm!("mov {}, cr3", out(reg) cr3, options(nomem, nostack));
        asm!("mov cr3, {}", in(reg) cr3, options(nostack));
    }
}

/// Resolve a user virtual address in a specific process root. Used by the ELF
/// loader while constructing the address space and by kernel copy helpers.
pub fn translate_in(root: u64, va: u64) -> Option<u64> {
    let leaf = unsafe { user_leaf(root, va) }?;
    Some((leaf.entry & ADDR_MASK) | (va & (PAGE - 1)))
}

pub fn translate(va: u64) -> Option<u64> {
    let leaf = unsafe { leaf(va) }?;
    Some((leaf.entry & ADDR_MASK & !(leaf.size - 1)) | (va & (leaf.size - 1)))
}

/// First present user page at or after `va` in `root`, skipping empty page
/// table ranges at every level.
pub fn next_user_page(root: u64, mut va: u64, end: u64) -> Option<u64> {
    if root == 0 {
        return None;
    }
    va &= !(PAGE - 1);
    while va < end {
        let pml4 = unsafe { entry(root, ((va >> 39) & 0x1FF) as usize) };
        let pml4e = unsafe { core::ptr::read_volatile(pml4) };
        if pml4e & PRESENT == 0 {
            va = (va + (1u64 << 39)) & !((1u64 << 39) - 1);
            continue;
        }
        let pdpt = unsafe { entry(pml4e & ADDR_MASK, ((va >> 30) & 0x1FF) as usize) };
        let pdpte = unsafe { core::ptr::read_volatile(pdpt) };
        if pdpte & PRESENT == 0 {
            va = (va + (1u64 << 30)) & !((1u64 << 30) - 1);
            continue;
        }
        if pdpte & HUGE != 0 {
            return Some(va);
        }
        let pd = unsafe { entry(pdpte & ADDR_MASK, ((va >> 21) & 0x1FF) as usize) };
        let pde = unsafe { core::ptr::read_volatile(pd) };
        if pde & PRESENT == 0 {
            va = (va + MIB2) & !(MIB2 - 1);
            continue;
        }
        if pde & HUGE != 0 {
            return Some(va);
        }
        let pt = unsafe { entry(pde & ADDR_MASK, ((va >> 12) & 0x1FF) as usize) };
        let pte = unsafe { core::ptr::read_volatile(pt) };
        if pte & PRESENT != 0 {
            return Some(va);
        }
        va += PAGE;
    }
    None
}

/// Effective permissions of `va` in a specific user root.
pub fn permissions_in(root: u64, va: u64) -> Option<Permissions> {
    let leaf = unsafe { user_leaf(root, va) }?;
    Some(Permissions {
        writable: leaf.entry & WRITE != 0,
        executable: leaf.entry & NX == 0,
        uncached: leaf.entry & PCD != 0,
        page_size: leaf.size,
        physical: (leaf.entry & ADDR_MASK & !(leaf.size - 1)) | (va & (leaf.size - 1)),
    })
}

/// Effective permissions and physical address of `va`, read from the page
/// tables (not from a cached configuration flag).
pub fn permissions(va: u64) -> Option<Permissions> {
    let leaf = unsafe { leaf(va) }?;
    Some(Permissions {
        writable: leaf.entry & WRITE != 0,
        executable: leaf.entry & NX == 0,
        uncached: leaf.entry & PCD != 0,
        page_size: leaf.size,
        physical: (leaf.entry & ADDR_MASK & !(leaf.size - 1)) | (va & (leaf.size - 1)),
    })
}

/// Map a scratch frame at a high-half address, write/read it through the
/// virtual address, unmap it, and verify translation is gone. No fault is
/// triggered here: faults are fatal by policy, so that path is a separate
/// explicit command (`vm fault`).
pub fn self_test() -> bool {
    const VA: u64 = 0xFFFF_9000_0000_0000;
    let frame = match memmap::alloc_zeroed_frame() {
        Some(frame) => frame,
        None => return false,
    };
    if !map_page(VA, frame, true) {
        memmap::free_frames(frame, 1);
        return false;
    }

    let mapped = translate(VA) == Some(frame);
    let marker = 0xA5A5_5A5A_DEAD_BEEF;
    unsafe { core::ptr::write_volatile(VA as *mut u64, marker) };
    let readback = unsafe { core::ptr::read_volatile(VA as *const u64) } == marker;
    let unmapped = unmap_page(VA);
    let gone = translate(VA).is_none();
    if unmapped {
        memmap::free_frames(frame, 1);
    }
    mapped && readback && unmapped && gone
}

/// Result of the address-space checks that need RAM above 1 GiB.
pub struct HighMemoryTest {
    pub checks: usize,
    pub failures: usize,
    /// Bytes the kernel identity-maps (rounded up to 2 MiB).
    pub mapped_bytes: u64,
    /// RAM described by the frame allocator.
    pub ram_bytes: u64,
    /// Physical frame above 1 GiB that was written and read back, 0 if none.
    pub high_frame: u64,
    /// A process root built while that RAM existed, 0 if it could not be built.
    pub user_root: u64,
    /// User virtual address mapped in that root, 0 if the mapping failed.
    pub user_page: u64,
}

impl HighMemoryTest {
    fn check(&mut self, condition: bool, label: &str) {
        self.checks += 1;
        if !condition {
            self.failures += 1;
            crate::kprintln!("[vm ] FAIL       {}", label);
        }
    }
}

/// Find one free frame at or above `limit` and reserve it. The highest
/// conventional region wins, so the test really ends up above 1 GiB on a
/// machine that has that much RAM.
fn reserve_frame_above(limit: u64) -> Option<u64> {
    let regions = memmap::region_count();
    for index in (0..regions).rev() {
        let region = memmap::region(index)?;
        if region.ty != memmap::EFI_CONVENTIONAL_MEMORY {
            continue;
        }
        let end = region.start.saturating_add(region.pages * PAGE);
        if end <= limit {
            continue;
        }
        let floor = region.start.max(limit);
        let mut page = (end - PAGE) & !(PAGE - 1);
        loop {
            if page >= floor && memmap::reserve_frame(page) {
                return Some(page);
            }
            if page < floor + PAGE {
                break;
            }
            page -= PAGE;
        }
    }
    None
}

/// Address-space self-test for machines with more than 1 GiB of RAM.
///
/// 1. Reserve a physical frame above 1 GiB, write a pattern through the
///    identity mapping and read it back. This is the access pattern that the
///    old user window collided with.
/// 2. Build a process address space while that RAM exists and map one user
///    page at `USER_BASE`, then verify the translation.
///
/// Nothing here depends on how much RAM the machine has: with 1 GiB or less
/// step 1 reports that it was skipped instead of failing.
pub fn high_memory_test() -> HighMemoryTest {
    let mut test = HighMemoryTest {
        checks: 0,
        failures: 0,
        mapped_bytes: mapped_bytes(),
        ram_bytes: memmap::stats().frame_total as u64 * PAGE,
        high_frame: 0,
        user_root: 0,
        user_page: 0,
    };

    match reserve_frame_above(GIB) {
        Some(frame) => {
            test.high_frame = frame;
            let marker = 0x414E_4745_4C31_4742_u64; // "ANGEL1GB"
            // SAFETY: the frame is reserved, identity-mapped, writable and not
            // used by any other owner; the write and the read are the same 8
            // bytes and no other CPU may allocate this frame.
            unsafe {
                core::ptr::write_volatile(frame as *mut u64, marker);
            }
            let readback = unsafe { core::ptr::read_volatile(frame as *const u64) };
            test.check(readback == marker, "frame above 1 GiB written and read back");
            memmap::free_frames(frame, 1);
        }
        None => {
            crate::kprintln!("[vm ] high frame    no free frame above 1 GiB (machine has {} MiB)", test.ram_bytes / (1024 * 1024));
        }
    }

    match create_user_root() {
        Some(root) => {
            test.user_root = root;
            test.check(true, "user root created with RAM above 1 GiB present");
            match memmap::alloc_zeroed_frame() {
                Some(frame) => {
                    if map_user_page(root, USER_BASE, frame, true, false) {
                        test.user_page = USER_BASE;
                        test.check(
                            translate_in(root, USER_BASE) == Some(frame),
                            "user page at USER_BASE translates to its frame",
                        );
                    } else {
                        memmap::free_frames(frame, 1);
                        test.check(false, "user page at USER_BASE mapped");
                    }
                }
                None => test.check(false, "frame for the user page allocated"),
            }
            // Frees the user page and every page-table frame of the process.
            test.check(destroy_user_root(root), "user root destroyed");
        }
        None => test.check(false, "user root created"),
    }

    // Per-CPU exception stacks: a second online CPU must own its own IST
    // stacks, never the ones of CPU 0.
    if let (Some(a), Some(b)) = (arch::ist_tops(0), arch::ist_tops(1)) {
        crate::kprintln!(
            "[vm ] ist stacks  cpu 0 df {:#x} pf {:#x} | cpu 1 df {:#x} pf {:#x}",
            a[0], a[3], b[0], b[3]
        );
    }
    test.check(
        arch::ist_tops(0).map(|tops| tops.iter().all(|top| *top != 0)).unwrap_or(false),
        "cpu 0 has five IST stacks installed",
    );
    if crate::smp::state_of(1) == crate::smp::STATE_ONLINE {
        let cpu0 = arch::ist_tops(0);
        let cpu1 = arch::ist_tops(1);
        test.check(
            cpu1.map(|tops| tops.iter().all(|top| *top != 0)).unwrap_or(false),
            "cpu 1 has five IST stacks installed",
        );
        test.check(
            match (cpu0, cpu1) {
                (Some(a), Some(b)) => a.iter().zip(b.iter()).all(|(x, y)| x != y),
                _ => false,
            },
            "no IST stack is shared between cpu 0 and cpu 1",
        );
    }
    test
}

static READ_ONLY_SENTINEL: [u8; 32] = *b"AngelOS! read-only sentinel data";
static mut WRITABLE_SENTINEL: u64 = 0;

pub struct WxTest {
    pub checks: usize,
    pub failures: usize,
}

impl WxTest {
    fn check(&mut self, condition: bool, label: &str) {
        self.checks += 1;
        if !condition {
            self.failures += 1;
            crate::kprintln!("[vm ] FAIL       {}", label);
        }
    }
}

/// Verify the effective page permissions instead of a stored flag: kernel text
/// is RX, read-only data is RO+NX, writable data and heap pages are RW+NX, and
/// both NX and write protection are actually enabled in the CPU.
pub fn wx_self_test() -> WxTest {
    let mut test = WxTest {
        checks: 0,
        failures: 0,
    };
    let state = stats();

    test.check(state.wx_active, "W^X active");
    test.check(nx_enabled(), "EFER.NXE enabled");
    test.check(wp_enabled(), "CR0.WP enabled");

    let text = permissions(wx_self_test as *const () as usize as u64);
    test.check(
        text.map(|entry| !entry.writable && entry.executable).unwrap_or(false),
        "kernel text is read-only and executable",
    );

    let read_only = permissions(core::ptr::addr_of!(READ_ONLY_SENTINEL) as usize as u64);
    test.check(
        read_only
            .map(|entry| !entry.writable && !entry.executable)
            .unwrap_or(false),
        "read-only data is non-executable",
    );

    let writable = permissions(core::ptr::addr_of_mut!(WRITABLE_SENTINEL) as usize as u64);
    test.check(
        writable
            .map(|entry| entry.writable && !entry.executable)
            .unwrap_or(false),
        "writable data is non-executable",
    );

    match memmap::alloc_zeroed_frame() {
        Some(frame) => {
            let heap = permissions(frame);
            test.check(
                heap.map(|entry| entry.writable && !entry.executable).unwrap_or(false),
                "heap page is writable and non-executable",
            );
            memmap::free_frames(frame, 1);
        }
        None => test.check(false, "heap page is writable and non-executable"),
    }

    test.check(state.text_bytes > 0, "executable image range recorded");
    test.check(state.wx_conflicts == 0, "no section requested W+X");
    test
}
