//! Host tests for the pure ring-3 page-table flags and user-range helpers in
//! `kernel/src/ring3.rs`.
//!
//! The kernel is `no_std` and bare metal, so this test compiles the helper
//! module on the host and checks the same rules `paging.rs` uses for user
//! leaves, intermediate tables, kernel PDPT cloning and syscall pointers:
//!
//!   rustc --edition 2021 --test tests/ring3_userland.rs -o build/ring3-test
//!   ./build/ring3-test
//!
//! Existing host suites cover the other ring-3 pieces:
//! `tests/linux_syscall*.rs` (syscall dispatch and pointer checks),
//! `tests/linux_syscall_part3.rs` (ELF loader parsing) and
//! `tests/fault_recovery.rs` (ring-3 fault policy).

#![allow(dead_code)]

#[path = "../kernel/src/ring3.rs"]
mod ring3;

use ring3::{
    copy_kernel_pdpt, layout_native_stack, user_copy_range_ok, user_entry_allows,
    user_kernel_root_entry, user_leaf_flags, user_range_in_window, user_table_entry, ADDR_MASK,
    MAX_STACK_ARGS, MAX_STACK_ARG_BYTES, NX, PAGE_ENTRIES, PAGE_SIZE, PRESENT, STACK_BOOTSTRAP_BYTES,
    STACK_BOOTSTRAP_MARGIN, USER, USER_COPY_MAX, WRITE,
};

const USER_BASE: u64 = 0x0000_0080_0000_0000;
const USER_LIMIT: u64 = USER_BASE + (1 << 30);
const HUGE: u64 = 1 << 7;

#[test]
fn user_leaf_flags_set_user_nx_and_correct_access() {
    let rx = user_leaf_flags(false, true).expect("RX leaf");
    assert_eq!(rx & PRESENT, PRESENT);
    assert_eq!(rx & USER, USER, "ring 3 must be allowed to fetch the page");
    assert_eq!(rx & WRITE, 0, "text is read-only");
    assert_eq!(rx & NX, 0, "executable code must not be NX");
    assert_eq!(rx & ADDR_MASK, 0, "flags never leak into the frame address");

    let ro = user_leaf_flags(false, false).expect("RO leaf");
    assert_eq!(ro & USER, USER);
    assert_eq!(ro & WRITE, 0);
    assert_eq!(ro & NX, NX, "data and read-only pages are NX");

    let rw = user_leaf_flags(true, false).expect("RW leaf");
    assert_eq!(rw & USER, USER);
    assert_eq!(rw & WRITE, WRITE);
    assert_eq!(rw & NX, NX, "stack and data must never be executable");

    assert_eq!(
        user_leaf_flags(true, true),
        None,
        "W+X mappings are refused"
    );
}

#[test]
fn table_entries_require_aligned_physical_frames() {
    let frame = 0x0012_3450_0000u64;
    let table = user_table_entry(frame).expect("aligned table frame");
    assert_eq!(table & ADDR_MASK, frame);
    assert_eq!(table & PRESENT, PRESENT);
    assert_eq!(table & WRITE, WRITE);
    assert_eq!(table & USER, USER, "ring 3 must walk intermediate tables");

    let root = user_kernel_root_entry(frame).expect("aligned root frame");
    assert_eq!(root & ADDR_MASK, frame);
    assert_eq!(root & PRESENT, PRESENT);
    assert_eq!(root & WRITE, WRITE);
    assert_eq!(root & USER, USER, "PML4[0] is shared by the user walk");

    assert_eq!(user_table_entry(0), None, "no physical frame 0");
    assert_eq!(user_table_entry(frame + 1), None, "unaligned frame");
    assert_eq!(user_table_entry(0x0010_0000_0000_0000), None, "address above the PTE mask");
    assert_eq!(user_kernel_root_entry(frame + 0x800), None, "unaligned root");
}

#[test]
fn cloned_kernel_pdpt_keeps_kernel_leaves_supervisor_only() {
    // Model the kernel low-half PDPT in PML4[0]. Index 0 is a 1 GiB leaf or a
    // PD pointer; either way its U/S bit is 0, so ring 3 cannot use it.
    let mut kernel_pdpt = [0u64; PAGE_ENTRIES];
    kernel_pdpt[0] = 0x0000_0000_4000_0000 | PRESENT | WRITE | HUGE;
    kernel_pdpt[1] = 0x0000_0000_4000_1000 | PRESENT | WRITE | USER; // hypothetical user entry
    let mut cloned = [0u64; PAGE_ENTRIES];
    copy_kernel_pdpt(&kernel_pdpt, &mut cloned);

    assert_eq!(cloned, kernel_pdpt, "entries are copied verbatim");
    // A kernel leaf stays supervisor-only: walking PML4[0] with these flags
    // needs U/S=0 at every level of the kernel mapping.
    let kernel_pdpt_leaf = cloned[0];
    assert_eq!(kernel_pdpt_leaf & PRESENT, PRESENT);
    assert_eq!(
        kernel_pdpt_leaf & USER,
        0,
        "the clone must not invent a user bit on a kernel leaf"
    );

    // Model the user root: PML4[0] points at the cloned PDPT, PML4[1] is
    // reserved for the user window and starts empty until a user page is added.
    let pdpt_frame = 0x0000_0000_4100_0000u64;
    let user_root_entry = user_kernel_root_entry(pdpt_frame).expect("root entry");
    let mut root = [0u64; PAGE_ENTRIES];
    root[0] = user_root_entry;
    assert_eq!(root[1], 0, "the user window (PML4[1]) starts empty");
    assert_eq!(root[0] & ADDR_MASK, pdpt_frame);
    assert_eq!(root[0] & USER, USER);

    // A user leaf created by the user-window mapper carries U/S=1 and can be
    // distinguished from every kernel leaf by the same U/S bit.
    let user_leaf = 0x0000_0000_5000_0000u64 | user_leaf_flags(true, false).unwrap();
    assert_eq!(user_leaf & USER, USER);
    assert_ne!(user_leaf & USER, kernel_pdpt_leaf & USER);
}

#[test]
fn user_entry_allows_checks_present_user_write_and_nx() {
    let frame = 0x2000_0000u64;
    let rx = frame | user_leaf_flags(false, true).unwrap();
    let rw = frame | user_leaf_flags(true, false).unwrap();
    let ro = frame | user_leaf_flags(false, false).unwrap();
    let supervisor = frame | PRESENT | WRITE | NX;

    assert!(user_entry_allows(rx, false, true));
    assert!(!user_entry_allows(rx, true, false), "text is not writable");
    assert!(user_entry_allows(rx, false, false), "read access is allowed");
    assert!(user_entry_allows(rw, true, false));
    assert!(!user_entry_allows(rw, false, true), "data is NX");
    assert!(!user_entry_allows(ro, true, false));
    assert!(!user_entry_allows(supervisor, false, false), "kernel page");
    assert!(!user_entry_allows(0, false, false), "not present");
    assert!(
        !user_entry_allows(frame | USER | WRITE | NX, false, true),
        "NX blocks instruction fetch"
    );
}

#[test]
fn user_range_window_refuses_outside_and_wrapped_ranges() {
    assert!(user_range_in_window(USER_BASE, 1, USER_BASE, USER_LIMIT));
    assert!(user_range_in_window(USER_LIMIT - 1, 1, USER_BASE, USER_LIMIT));
    assert!(user_range_in_window(USER_BASE, 4096, USER_BASE, USER_LIMIT));
    assert_eq!(user_range_in_window(USER_BASE, 0, USER_BASE, USER_LIMIT), true);

    assert!(!user_range_in_window(USER_BASE - 1, 1, USER_BASE, USER_LIMIT));
    assert!(!user_range_in_window(0, 8, USER_BASE, USER_LIMIT));
    assert!(!user_range_in_window(USER_LIMIT, 1, USER_BASE, USER_LIMIT));
    assert!(!user_range_in_window(
        USER_LIMIT - 1,
        2,
        USER_BASE,
        USER_LIMIT
    ));
    assert!(!user_range_in_window(
        u64::MAX - 3,
        8,
        USER_BASE,
        USER_LIMIT
    ));
    assert!(!user_range_in_window(USER_BASE, u64::MAX, USER_BASE, USER_LIMIT));

    // An inverted or empty window never accepts a memory access.
    assert!(!user_range_in_window(USER_BASE, 1, USER_BASE, USER_BASE));
    assert!(!user_range_in_window(USER_BASE, 1, USER_LIMIT, USER_BASE));
    assert_eq!(PAGE_SIZE, 4096);
}

#[test]
fn copy_range_checks_window_and_per_call_cap() {
    assert!(user_copy_range_ok(USER_BASE, 64, USER_BASE, USER_LIMIT));
    assert!(user_copy_range_ok(USER_BASE, USER_COPY_MAX, USER_BASE, USER_LIMIT));
    assert!(user_copy_range_ok(0, 0, USER_BASE, USER_LIMIT));
    assert!(!user_copy_range_ok(
        USER_BASE,
        USER_COPY_MAX + 1,
        USER_BASE,
        USER_LIMIT
    ));
    assert!(!user_copy_range_ok(USER_BASE - 1, 1, USER_BASE, USER_LIMIT));
    assert!(!user_copy_range_ok(USER_LIMIT - 1, 2, USER_BASE, USER_LIMIT));
    assert!(!user_copy_range_ok(u64::MAX - 3, 8, USER_BASE, USER_LIMIT));
    assert!(!user_copy_range_ok(USER_BASE, 1, USER_LIMIT, USER_BASE));
    assert!(!user_copy_range_ok(0, 8, USER_BASE, USER_BASE));
}

#[test]
fn native_stack_layout_places_strings_arrays_and_bootstrap() {
    let bottom = USER_BASE + 0x2000;
    let top = USER_BASE + 0x9000;
    let layout = layout_native_stack(bottom, top, &[5, 0, 3], &[2, 1]).expect("layout");
    assert_eq!(layout.bootstrap, top - STACK_BOOTSTRAP_BYTES);
    assert_eq!(layout.arg_count, 3);
    assert_eq!(layout.env_count, 2);
    assert_eq!(layout.arg_pointers[0], bottom);
    assert_eq!(layout.arg_pointers[1], bottom + 6);
    assert_eq!(layout.arg_pointers[2], bottom + 7);
    assert_eq!(layout.env_pointers[0], bottom + 11);
    assert_eq!(layout.env_pointers[1], bottom + 14);
    assert_eq!(layout.env_array, bottom + 16);
    // envp: 2 pointers + NULL (24 bytes), then argv: 3 pointers + NULL (32).
    assert_eq!(layout.arg_array, layout.env_array + 24);
    assert_eq!(layout.end, layout.arg_array + 32);
    assert!(layout.end < layout.bootstrap - STACK_BOOTSTRAP_MARGIN);
}

#[test]
fn native_stack_layout_accepts_empty_args_and_env() {
    let bottom = USER_BASE + 0x4000;
    let top = USER_BASE + 0xa000;
    let layout = layout_native_stack(bottom, top, &[], &[]).expect("empty layout");
    assert_eq!(layout.arg_count, 0);
    assert_eq!(layout.env_count, 0);
    assert_eq!(layout.arg_pointers[0], 0);
    assert_eq!(layout.env_pointers[0], 0);
    assert_eq!(layout.env_array, bottom);
    assert_eq!(layout.arg_array, bottom + 8);
    assert_eq!(layout.end, bottom + 16);
    assert_eq!(layout.bootstrap, top - STACK_BOOTSTRAP_BYTES);
}

#[test]
fn native_stack_layout_rejects_limits_overflow_and_crowding() {
    let bottom = USER_BASE + 0x2000;
    let top = USER_BASE + 0x9000;
    let limit = MAX_STACK_ARG_BYTES;
    assert!(layout_native_stack(bottom, top, &[limit - 1], &[]).is_some());
    assert!(layout_native_stack(bottom, top, &[limit], &[]).is_none());
    assert!(layout_native_stack(bottom, top, &[], &[limit]).is_none());
    assert!(layout_native_stack(bottom, top, &vec![1; MAX_STACK_ARGS + 1], &[]).is_none());
    assert!(layout_native_stack(bottom, top, &[], &vec![1; MAX_STACK_ARGS + 1]).is_none());
    assert!(layout_native_stack(u64::MAX - 8, top, &[1], &[]).is_none());
    assert!(layout_native_stack(bottom, 16, &[], &[]).is_none());
    let small_top = bottom + 512;
    assert!(layout_native_stack(bottom, small_top, &[16], &[]).is_none());
    assert!(layout_native_stack(bottom, bottom, &[], &[]).is_none());
}
