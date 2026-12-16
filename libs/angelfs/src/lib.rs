//! ANGELFS — a checksummed, crash-consistent filesystem on a block device.
//!
//! AngelFS is a small, self-describing filesystem with a versioned superblock
//! in two slots, a fixed inode table, directory-entry blocks, a block-pointer
//! file map (direct pointers plus single- and double-indirect blocks), a free-space
//! bitmap, and a CRC-32 checksum on every metadata block. Metadata is never
//! updated in place: a commit writes a complete new metadata snapshot into the
//! region that the live superblock does not reference, flushes, and then writes
//! the other superblock slot. A crash at any point therefore leaves the
//! previous state or the new state, never a mix. The exact ordering and the
//! argument are in `docs/ANGELFS.md`.
//!
//! Format version 2 extends the geometry: 620 inodes, 32 directory blocks that
//! a directory can chain, and files bounded by available volume blocks through
//! 8 direct pointers and single- and double-indirect maps. Version 1 images (124 inodes, 16
//! directory blocks, 16 direct pointers, 64 KiB files) still mount and keep
//! their old layout on writes.
//!
//! The crate is `no_std` and dependency-free. It does not know AHCI or NVMe;
//! callers implement [`BlockDevice`] over 512-byte sectors. The geometry and
//! every on-disk field are documented in `docs/ANGELFS.md`; the byte offsets
//! used by this file are the same offsets.
//!
//! The code contains no `unsafe` block.

#![no_std]
#![forbid(unsafe_code)]

extern crate alloc;

use alloc::format;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

include!("body_a.rs");
include!("body_b.rs");

pub mod selftest;
