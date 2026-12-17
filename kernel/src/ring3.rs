//! ANGEL RING3 — pure page-table and user-window helpers.
//!
//! The kernel's per-process page-table code and the syscall pointer check use
//! these functions. They have no hardware, allocator or scheduler dependency,
//! so `tests/ring3_userland.rs` compiles this file on the host and tests the
//! same flags and range rules the kernel runs.
//!
//! Rules encoded here:
//! * a user leaf is always present and U/S=1;
//! * writable and executable together are refused (W^X);
//! * executable pages clear NX, everything else sets NX;
//! * every intermediate user table entry is present, writable and U/S=1;
//! * the copied kernel low-half PDPT is kept verbatim, so its leaves stay
//!   supervisor-only and ring 3 cannot reach kernel memory;
//! * a user range must stay inside the user window and cannot wrap around.

pub const PAGE_SIZE: u64 = 4096;
pub const PRESENT: u64 = 1 << 0;
pub const WRITE: u64 = 1 << 1;
pub const USER: u64 = 1 << 2;
pub const NX: u64 = 1 << 63;
pub const ADDR_MASK: u64 = 0x000F_FFFF_FFFF_F000;
pub const PAGE_ENTRIES: usize = 512;

fn aligned_frame(physical: u64) -> bool {
    physical != 0 && physical & (PAGE_SIZE - 1) == 0 && physical & !ADDR_MASK == 0
}

/// Leaf PTE flags for one user page, or `None` for a forbidden W+X mapping.
pub fn user_leaf_flags(writable: bool, executable: bool) -> Option<u64> {
    if writable && executable {
        return None;
    }
    Some(
        PRESENT
            | USER
            | if writable { WRITE } else { 0 }
            | if executable { 0 } else { NX },
    )
}

/// Entry for an intermediate user page table (PDPT/PD/PT) pointing at `physical`.
pub fn user_table_entry(physical: u64) -> Option<u64> {
    if !aligned_frame(physical) {
        return None;
    }
    Some(physical | PRESENT | WRITE | USER)
}

/// PML4[0] entry of a user root: the process's copy of the kernel PDPT. Ring 3
/// needs U/S=1 on this entry to walk the user window in PML4[1], while the
/// kernel leaves below stay U/S=0.
pub fn user_kernel_root_entry(kernel_pdpt: u64) -> Option<u64> {
    if !aligned_frame(kernel_pdpt) {
        return None;
    }
    Some(kernel_pdpt | PRESENT | WRITE | USER)
}

/// Clone the kernel low-half PDPT into a process's private PDPT frame. Entries
/// are copied verbatim: no user bit is invented on a kernel leaf.
pub fn copy_kernel_pdpt(kernel: &[u64; PAGE_ENTRIES], out: &mut [u64; PAGE_ENTRIES]) {
    out.copy_from_slice(kernel);
}

/// True when a leaf entry is present, user-visible and grants the requested
/// access. `writable` requires WRITE; `executable` requires NX to be clear.
pub fn user_entry_allows(entry: u64, writable: bool, executable: bool) -> bool {
    if entry & PRESENT == 0 || entry & USER == 0 {
        return false;
    }
    if writable && entry & WRITE == 0 {
        return false;
    }
    if executable && entry & NX != 0 {
        return false;
    }
    true
}

/// True when `[address, address+length)` stays inside `[base, limit)`. A zero
/// length is accepted, matching the Linux ABI bounds check. Addresses below the
/// window, at the limit, that wrap, or that cross the limit are refused.
pub fn user_range_in_window(address: u64, length: u64, base: u64, limit: u64) -> bool {
    if base >= limit {
        return false;
    }
    if length == 0 {
        return true;
    }
    let Some(end) = address.checked_add(length) else {
        return false;
    };
    address >= base && end <= limit && end >= address
}

/// Largest single copy a syscall accepts from or to user memory.
pub const USER_COPY_MAX: u64 = 1 << 20;

/// Syscall copy range check: inside the user window and no larger than the
/// per-call copy cap. The page-table check runs separately in `paging.rs`.
pub fn user_copy_range_ok(
    address: u64,
    length: u64,
    base: u64,
    limit: u64,
) -> bool {
    if length > USER_COPY_MAX {
        return false;
    }
    user_range_in_window(address, length, base, limit)
}

pub const MAX_STACK_ARGS: usize = 16;
pub const MAX_STACK_ARG_BYTES: usize = 256;
pub const STACK_BOOTSTRAP_BYTES: u64 = 32;
pub const STACK_BOOTSTRAP_MARGIN: u64 = 1024;

/// Absolute stack addresses for the native ring-3 bootstrap: argument strings,
/// environment strings, the two NULL-terminated pointer arrays and the three
/// bootstrap words (`argc`, `argv`, `envp`). Everything sits in the mapped
/// stack pages; the caller only has to write the bytes at these addresses.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NativeStackLayout {
    pub arg_pointers: [u64; MAX_STACK_ARGS],
    pub env_pointers: [u64; MAX_STACK_ARGS],
    pub arg_count: usize,
    pub env_count: usize,
    pub env_array: u64,
    pub arg_array: u64,
    pub bootstrap: u64,
    pub end: u64,
}

/// Lay out the native stack image for `arg_lengths` and `env_lengths` (byte
/// lengths without the NUL). Returns `None` for too many strings, a string at
/// or above the byte limit, a range overflow, or a result that comes within
/// 1 KiB of the bootstrap words at the top of the stack.
pub fn layout_native_stack(
    stack_bottom: u64,
    stack_top: u64,
    arg_lengths: &[usize],
    env_lengths: &[usize],
) -> Option<NativeStackLayout> {
    if arg_lengths.len() > MAX_STACK_ARGS || env_lengths.len() > MAX_STACK_ARGS {
        return None;
    }
    let bootstrap = stack_top.checked_sub(STACK_BOOTSTRAP_BYTES)?;
    if stack_bottom > bootstrap || bootstrap < STACK_BOOTSTRAP_MARGIN {
        return None;
    }
    let minimum_end = bootstrap - STACK_BOOTSTRAP_MARGIN;
    let mut pointers = NativeStackLayout {
        arg_pointers: [0; MAX_STACK_ARGS],
        env_pointers: [0; MAX_STACK_ARGS],
        arg_count: arg_lengths.len(),
        env_count: env_lengths.len(),
        env_array: 0,
        arg_array: 0,
        bootstrap,
        end: stack_bottom,
    };
    let mut cursor = stack_bottom;
    for (index, length) in arg_lengths.iter().enumerate() {
        if length.checked_add(1)? > MAX_STACK_ARG_BYTES {
            return None;
        }
        pointers.arg_pointers[index] = cursor;
        cursor = cursor.checked_add((length + 1) as u64)?;
    }
    for (index, length) in env_lengths.iter().enumerate() {
        if length.checked_add(1)? > MAX_STACK_ARG_BYTES {
            return None;
        }
        pointers.env_pointers[index] = cursor;
        cursor = cursor.checked_add((length + 1) as u64)?;
    }
    if cursor >= minimum_end {
        return None;
    }
    pointers.env_array = cursor;
    cursor = cursor.checked_add(((env_lengths.len() + 1) * 8) as u64)?;
    if cursor >= minimum_end {
        return None;
    }
    pointers.arg_array = cursor;
    cursor = cursor.checked_add(((arg_lengths.len() + 1) * 8) as u64)?;
    if cursor >= minimum_end {
        return None;
    }
    pointers.end = cursor;
    Some(pointers)
}
