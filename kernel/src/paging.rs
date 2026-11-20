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

use crate::{cpu, kimage, memmap};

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

/// Low-half user window. The kernel identity map occupies only the first
/// 512 MiB; user address spaces start at 1 GiB and are isolated in their own
/// PDPT/PD/PT subtree. The 32-bit-friendly base keeps the freestanding user
/// programs in the small code model.
pub const USER_BASE: u64 = 0x4000_0000;
pub const USER_LIMIT: u64 = 0x8000_0000;
pub const USER_STACK_TOP: u64 = 0x5000_0000;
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
    unsafe { asm!("mov cr4, {}", in(reg) cr4, options(nomem, nostack, preserves_flags)) };
}

/// Set the hardening bits on an AP after its trampoline has entered long mode.
pub fn enable_smep_smap_this_cpu() {
    unsafe { enable_smep_smap() };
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

/// Identity-map a device MMIO window: writable, non-executable and uncached
/// (`PCD`/`PWT`). Used for LAPIC, IOAPIC and HPET registers.
pub fn map_mmio(pa: u64, bytes: usize) -> bool {
    if pa % PAGE != 0 || bytes == 0 {
        return false;
    }
    let pages = (bytes + PAGE as usize - 1) / PAGE as usize;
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

/// Flush this CPU's entire non-global TLB by reloading CR3. Used by local
/// mapping changes and by the TLB-shootdown IPI handler.
/// Create a new process address space. The kernel's PML4[0] subtree is copied
/// so kernel text/data/stacks remain mapped supervisor-only; user mappings live
/// in a private PDPT entry above the identity-mapped RAM, never in a shared
/// kernel page table.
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
    unsafe {
        // Keep the kernel's lower-half mappings. Their leaves are supervisor
        // only; setting U/S on the PML4/PDPT levels is required so ring 3 can
        // traverse the same low-half tree to reach its own private entries.
        for index in 0..ENTRIES {
            let value = core::ptr::read_volatile((kernel_pdpt as *const u64).add(index));
            core::ptr::write_volatile((pdpt as *mut u64).add(index), value);
        }
        core::ptr::write_volatile(root as *mut u64, pdpt | PRESENT | WRITE | USER);
    }
    Some(root)
}

pub fn switch_user_root(root: u64) {
    if root == 0 {
        return;
    }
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
            unsafe { core::ptr::write_volatile(slot, next | PRESENT | WRITE | USER) };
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
    if root == 0
        || va % PAGE != 0
        || pa % PAGE != 0
        || va < USER_BASE
        || va >= USER_LIMIT
        || (writable && executable)
    {
        return false;
    }
    let slot = match unsafe { walk_in(root, va, true) } {
        Some(slot) => slot,
        None => return false,
    };
    let flags = PRESENT
        | USER
        | if writable { WRITE } else { 0 }
        | if executable { 0 } else { NX };
    unsafe { core::ptr::write_volatile(slot, pa | flags) };
    let active = current_cr3();
    if active == root {
        unsafe { asm!("invlpg [{}]", in(reg) va, options(nostack, preserves_flags)) };
    }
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
    true
}

/// Check that every byte in `[address, address+length)` is mapped user-visible
/// with at least the requested permissions in `root`. This is the syscall
/// pointer validator; it never dereferences the pointer.
pub fn user_range_ok(root: u64, address: u64, length: u64, writable: bool, executable: bool) -> bool {
    if root == 0 || length == 0 {
        return length == 0;
    }
    let Some(end) = address.checked_add(length) else {
        return false;
    };
    if address < USER_BASE || end > USER_LIMIT || end < address {
        return false;
    }
    let mut page = address & !(PAGE - 1);
    while page < end {
        let Some(leaf) = (unsafe { user_leaf(root, page) }) else {
            return false;
        };
        if leaf.entry & USER == 0 {
            return false;
        }
        if writable && leaf.entry & WRITE == 0 {
            return false;
        }
        if executable && leaf.entry & NX != 0 {
            return false;
        }
        page += PAGE;
    }
    true
}

/// Free every user page and user page-table frame in a process root. The
/// kernel's shared low-half subtree (PDPT entry 0) is explicitly skipped.
pub fn destroy_user_root(root: u64) -> bool {
    if root == 0 || root == unsafe { ROOT } {
        return false;
    }
    let pml4 = unsafe { core::ptr::read_volatile(root as *const u64) } & ADDR_MASK;
    if pml4 == 0 {
        return false;
    }
    unsafe {
        // User mappings live exclusively in PDPT index 1 (1 GiB region).
        // PDPT entries copied from the kernel (identity map, LAPIC MMIO) are
        // shared and must never be freed here.
        for pdpt_index in 1..2 {
            let pdpt_slot = (pml4 as *mut u64).add(pdpt_index);
            let pdpt_value = core::ptr::read_volatile(pdpt_slot);
            if pdpt_value & PRESENT == 0 {
                continue;
            }
            let pd = pdpt_value & ADDR_MASK;
            for pd_index in 0..ENTRIES {
                let pd_slot = (pd as *mut u64).add(pd_index);
                let pd_value = core::ptr::read_volatile(pd_slot);
                if pd_value & PRESENT == 0 || pd_value & HUGE != 0 {
                    continue;
                }
                let pt = pd_value & ADDR_MASK;
                for pt_index in 0..ENTRIES {
                    let pt_slot = (pt as *mut u64).add(pt_index);
                    let leaf = core::ptr::read_volatile(pt_slot);
                    if leaf & PRESENT != 0 {
                        memmap::free_frames(leaf & ADDR_MASK, 1);
                    }
                }
                memmap::free_frames(pt, 1);
            }
            memmap::free_frames(pd, 1);
        }
        memmap::free_frames(pml4, 1);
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
