# ADR-0007: A fixed-table store instead of a journaled filesystem

- Status: Accepted, temporary
- Date: 2026-12-13
- Read from commit `e091c09`

## Context

Persistence had to arrive before a real filesystem: the shell needed a directory
tree, the account model needed records on disk, and the block layer had just
learned to write. A copy-on-write filesystem with a block allocator, an inode
tree and a commit protocol is a project of its own.

## Decision

Three fixed tables on the `AngelData` partition, each with a superblock, a
backup copy and a CRC32.

| Table | Magic | Records | Limit | Where |
| --- | --- | --- | --- | --- |
| directories | `ANGELDIR` | path, owner, group, mode | 64 | `kernel/src/store.rs:25` |
| files | `ANGELFIL` | path, owner, mode, size, 4096-byte slot | 16 | `kernel/src/store.rs:47` |
| accounts | `ANGELUSR` | name, uid, gid, salt, tag, flags | 8 | `kernel/src/store.rs:41` |

Writes go through the block layer one 512-byte sector at a time, with the CRC
computed over the whole table before it is written, and the backup written in the
same commit (`kernel/src/store.rs`).

This ADR records the fixed-table store as it was chosen. The current filesystem
is AngelFS format version 2 in `libs/angelfs`, documented in `docs/ANGELFS.md`;
the fixed tables remain only as the unmounted VFS fallback.

## Alternatives rejected

| Alternative | Why not |
| --- | --- |
| FAT32 | the firmware can read it, but it has no owners, modes or CRC, and a driver is a project |
| A journaled design with a log | needs a block allocator, a replay path and a checker before it is safer than this |
| `include_bytes!` read-only images | no accounts, no persistence |
| Store everything in the installer | the installed system would be read-only |

## Consequences

- The legacy store's limits are visible to the user: 64 directories, 16 files,
  4096 bytes each, 8 accounts. The VFS now accepts 1024 nodes, 620 files and
  256 KiB per file, backed by AngelFS version 2 on a mounted volume; the legacy
  table warns when an unmounted file does not fit it.
- No rename, no timestamps, no hard links, no block reuse, no file growth.
- The backup superblock guards a torn write, not a record corruption: the load
  falls back to the copy only when the primary fails to parse.
- There is no `fsck`. `scripts/test-recovery.sh` zeroes the primary superblock
  and requires the copy to take over.
- Every write rewrites a whole table, so a write is O(table), not O(record).
- Replacing this store with a real format is the largest open item in the tree.

## Limits

- This record does not specify the copy-on-write format. That design is separate
  and unimplemented.
- It does not decide the file limit or permission model of the later AngelFS
  format; version 2 now uses 256 KiB files and 620 inodes while keeping the same
  permission model.

## See also

- [Architecture: angelfs](../architecture/angelfs.md)
- [Architecture: vfs](../architecture/vfs.md)
- [Architecture: storage](../architecture/storage.md)
- [ADR-0005](0005-kernel-shell-owns-storage.md)
- [Decision index](README.md)
