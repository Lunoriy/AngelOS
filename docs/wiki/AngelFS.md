# AngelFS

AngelFS is the on-disk filesystem of AngelOS!, implemented in `libs/angelfs`
and mounted into the VFS through `kernel/src/fs_mount.rs`. The exact byte layout
is in [`docs/ANGELFS.md`](../ANGELFS.md).

## What runs today

Format version 2 uses 4096-byte blocks and two superblock slots. A metadata
snapshot has 54 blocks: one header, 20 inode blocks (620 inodes, 31 per block),
32 directory blocks and one free-space bitmap. The data area starts at block
110. Every metadata block, every indirect block and every inode carries a
CRC-32.

| Limit | Version 2 value |
| --- | --- |
| Inodes (including root) | 620 |
| Directory blocks | 32, chained per directory (63 entries per block) |
| Block map per file | 8 direct pointers plus one indirect block (1023 entries) |
| Maximum file size | 64 blocks = 256 KiB |
| Volume size | up to 4096 blocks (16 MiB) in the kernel mount, 32736 blocks format maximum |

A write commits a complete new snapshot into the inactive half and flips the
superblock slot last. Data and indirect blocks go to free blocks first and are
flushed before the superblock points at them. A power cut therefore leaves the
old file or the new file, never a half-written one. `write_file` commits the
whole content in one call; `write_at`, `write_range` and `append_file` touch only
the changed blocks, and each call is still old-or-new across a crash. A
sequence of calls is not one transaction; that would need a journal.

Version 1 images still mount with their old geometry (124 inodes, 16 directory
blocks, 16 direct pointers, 64 KiB per file) and stay version 1 on writes.
There is no automatic migration; format a volume again to get version 2.

## Tools

- `angelfs format`, `angelfs mount [path]`, `angelfs unmount [path]`,
  `angelfs info`, `angelfs fsck`, `angelfs test`.
- The VFS can also mount the volume: `vfs mount /mnt`, `vfs unmount /mnt`.
- The mounted subtree keeps names, owners, modes and sizes in the VFS mirror.
  File content stays on the volume and is read block-wise with `read_at`.
- The VFS accepts 1024 nodes, 620 files and 256 KiB per file.

## Legacy fallback

`kernel/src/store.rs` still keeps the old fixed tables on the `AngelData`
partition: `ANGELDIR` (64 directory records), `ANGELFIL` (16 files of 4096 bytes)
and `ANGELUSR` (8 accounts). They are used for paths outside an AngelFS mount.
A file that exceeds the legacy slots stays in RAM for the boot and the shell
prints the store warning. Keep normal files on a mounted AngelFS volume for
persistence.

## Limits of the current slice

- No journal, no multi-call transactions, no rename inside AngelFS itself
  (the Files window implements copy and rename with existing calls).
- No hard links, no timestamps, no permissions beyond mode/uid/gid.
- Ring-3 programs reach files through the native open/read/write/readdir calls
  ([Ring 3](../RING3.md)); the kernel shell also owns the VFS commands.
- The VFS still keeps a whole-file buffer for `edit` and the Files viewer; the
  limit is 256 KiB.
