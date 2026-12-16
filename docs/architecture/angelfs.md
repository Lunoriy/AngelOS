# AngelFS

Read from commit `e091c09`. Line numbers refer to that tree.

> **Current status:** this page documents the legacy fixed-table store
> (`ANGELDIR`, `ANGELUSR`, `ANGELFIL`) on the `AngelData` partition. The
> current on-disk filesystem is AngelFS in `libs/angelfs`, documented in
> [`docs/ANGELFS.md`](../ANGELFS.md): format version 3 (version 2 images still
> mount and write), 620 inodes, 32 chained directory blocks, 8 direct pointers
> plus single- and double-indirect blocks per file,
> checksummed copy-on-write snapshots and an offline checker. The legacy tables
> remain the unmounted VFS fallback (16 files of 4096 bytes) and print a warning
> when a file does not fit them.

## WP-84 status

- **IMPLEMENTED:** Version 2 and 3 file maps use a reserved inode word for a
  double-indirect root. Old version 2 images have zero in that word and remain
  readable; version 3 keeps the same layout with inode timestamps at bytes
  64..96. Double-indirect allocation checks free space before writing and
  releases all fresh blocks on `NoSpace`. The one-block free-space bitmap
  describes at most 32,736 blocks; actual file capacity depends on free blocks,
  including pointer blocks.
- **BUILT:** The kernel and UEFI images build with the new AngelFS library.
- **TESTED IN QEMU:** Not yet tested in this work item.
- **PLANNED:** None for this work item.

The code does not call this AngelFS. `kernel/src/store.rs:1` calls it the
"Angel directory store", and that name is accurate: three fixed tables with
fixed record sizes on one GPT partition. `docs/wiki/AngelFS.md` describes a
copy-on-write format with inodes, extents and a block bitmap. None of that is
in the tree. This page documents the format that runs, byte by byte.

## Where the data lives

`store::init` (`kernel/src/store.rs:163`) asks GPT for the partition named
`AngelData` (`kernel/src/gpt.rs:173`) and keeps its `first_lba` as a base.
Every offset below is relative to that base. The partition must hold at least
`FILE_LAST_SECTOR + 1`, which is 166 sectors (`kernel/src/store.rs:60`);
a smaller partition leaves the store unavailable and the VFS in RAM only.

| Offset (LBA) | Sectors | Bytes | Content |
| --- | --- | --- | --- |
| +0 | 1 | 512 | `ANGELDIR` superblock, primary |
| +1 | 1 | 512 | `ANGELDIR` superblock, copy |
| +2 .. +25 | 24 | 12288 | 64 directory records of 192 bytes |
| +26 | 1 | 512 | `ANGELUSR` superblock, primary |
| +27 | 1 | 512 | `ANGELUSR` superblock, copy |
| +28 .. +29 | 2 | 1024 | 8 account records of 128 bytes |
| +30 | 1 | 512 | `ANGELFIL` superblock, primary |
| +31 | 1 | 512 | `ANGELFIL` superblock, copy |
| +32 .. +37 | 6 | 3072 | 16 file records of 192 bytes |
| +38 .. +165 | 128 | 65536 | 16 fixed content slots of 4096 bytes |

The three regions are independent: each has its own superblock pair, its own
generation (except accounts) and its own commit. The constants are at
`kernel/src/store.rs:24` to `kernel/src/store.rs:60`.

## Superblocks

All three superblocks start with an 8-byte magic, then a 32-bit version, then
two 32-bit numbers, then a CRC32. The three tables do not agree on what the two
numbers are:

| Table | 0..8 | 8..12 | 12..16 | 16..20 | 20..24 |
| --- | --- | --- | --- | --- | --- |
| `ANGELDIR` | magic | version 1 | generation | record count | CRC32 |
| `ANGELFIL` | magic | version 1 | generation | record count | CRC32 |
| `ANGELUSR` | magic | version 1 | record count | CRC32 | unused |

The parser for the first two is `parse_super` (`kernel/src/store.rs:225`) and
`parse_file_super` (`kernel/src/store.rs:382`). The account parser is
`parse_account_super` (`kernel/src/store.rs:601`) and it has no generation
field. That is a real asymmetry in the format, not a documentation slip.

The CRC32 is `gpt::crc32` (`kernel/src/gpt.rs:110`), a bitwise
CRC-32/ISO-HDLC. It covers the record area only, never the superblock itself,
so a corrupted superblock fails on magic or version, not on CRC.

Both copies of a superblock receive identical bytes in the same commit. The
second sector protects against a torn write of the first sector. It is not an
older generation, so there is no pair of generations to choose from at mount
time.

## Directory table (`ANGELDIR`)

Magic at `kernel/src/store.rs:29`, record size 192 at
`kernel/src/store.rs:26`. One record:

| Offset | Size | Field |
| --- | --- | --- |
| 0 | 1 | in-use flag, always written as 1 |
| 1 | 1 | path length in bytes, 1..159 |
| 2 | 2 | zero |
| 4 | 4 | uid, little endian u32 |
| 8 | 4 | gid, little endian u32 |
| 12 | 2 | mode, little endian u16 |
| 14 | 2 | zero |
| 16 | up to 143 | path, UTF-8, absolute, no NUL |

The writer is `save` (`kernel/src/store.rs:325`), the reader is `load`
(`kernel/src/store.rs:248`). Facts that matter:

- Paths are absolute. A record whose path does not start with `/` rejects the
  whole table.
- The in-use byte at offset 0 is written but never read. Records are read by
  count, in order, from a zeroed buffer.
- The root path `/` is skipped on load (`kernel/src/store.rs:248`). The root
  node is created by the VFS, not stored.
- The mode is whatever the VFS node holds. There is no separate type field:
  everything in this table is a directory.

## File table (`ANGELFIL`)

Magic at `kernel/src/store.rs:52`. The record layout differs from the
directory record even though both are 192 bytes:

| Offset | Size | Field |
| --- | --- | --- |
| 0 | 2 | path length, little endian u16 |
| 2 | 2 | mode, little endian u16 |
| 4 | 4 | uid |
| 8 | 4 | gid |
| 12 | 4 | content size, 0..4096 |
| 16 | 16 | zero |
| 32 | up to 160 | path, UTF-8, absolute |

Writer: `save_files` (`kernel/src/store.rs:529`). Reader: `load_files`
(`kernel/src/store.rs:424`). Content is not in the record. Record `i` owns the
content slot at `+38 + 8 * i`, always eight full sectors, zero padded by
`write_file_content` (`kernel/src/store.rs:500`).

The mapping is positional. `snapshot_files` in the VFS
(`kernel/src/vfs.rs:406`) walks live nodes in node order, and the slot number
is the index in that walk. Deleting one file therefore moves every later file
to a different slot; there is no key, no extent and no free list.

## Account table (`ANGELUSR`)

Magic at `kernel/src/store.rs:35`, 128-byte records, at most 8
(`kernel/src/store.rs:41`). Layout, as written by `save_accounts`
(`kernel/src/store.rs:696`) and read by `load_accounts`
(`kernel/src/store.rs:630`):

| Offset | Size | Field |
| --- | --- | --- |
| 0 | 16 | name, NUL padded |
| 16 | 4 | uid |
| 20 | 4 | gid |
| 24 | 36 | home path |
| 60 | 20 | shell path |
| 80 | 8 | salt |
| 88 | 8 | credential tag |
| 96 | 1 | bit 0 locked, bit 1 password set |
| 97 | 31 | zero |

Text fields are NUL terminated and parsed by `fixed_text`
(`kernel/src/store.rs:596`). The tag is a salted FNV-1a value
(`kernel/src/users.rs:122`), not a password hash; see
[security](security.md).

## Commit order

All three `save` functions use the same order: data, CRC, superblock, flush.

Directory commit, `save` (`kernel/src/store.rs:325`):

1. Reject more than 64 records or any path of 160 bytes or more.
2. Zero the 12 KiB record buffer and fill every record.
3. Write the 24 record sectors at `+2`, in ascending order.
4. Compute CRC32 over the whole 12288-byte buffer.
5. Fill the superblock: magic, version 1, `generation + 1`, count, CRC.
6. Write the superblock at `+0`, then the same bytes at `+1`.
7. `block::flush`. Only after the flush succeeds does the in-memory
   generation change.

File commit, `save_files` (`kernel/src/store.rs:529`): every content slot, then
the 6 record sectors at `+32`, then CRC, then `+30`, `+31`, flush.

Account commit, `save_accounts` (`kernel/src/store.rs:696`): the 2 record
sectors at `+28`, then CRC, then `+26`, `+27`, flush. The account superblock
has no generation to increment.

What a power loss between steps leaves behind:

| Stop after | On-disk state | Mount result |
| --- | --- | --- |
| 3 (records) | new records, old superblock | CRC mismatch, table rejected |
| 6, first copy | new records, new primary, old copy | primary parses and matches |
| 6, second copy | both copies new | consistent |
| before flush | depends on the drive cache | not defined |

The last row is the honest one. `block::flush` (`kernel/src/block.rs:332`)
issues a device cache flush and invalidates the software cache, but a drive
that reorders writes below that flush can still leave a mix. The format has no
journal and no checksum per record.

## Mount path

`store::init` only validates geometry: the partition exists and is large
enough (`kernel/src/store.rs:163`). Nothing is read there. The reads happen in
`vfs::init` (`kernel/src/vfs.rs:446`), in this order:

1. `store::load`: read `+0`, parse; if that fails, read `+1` and parse; then
   read the 24 record sectors and compare CRC32 with the value from the chosen
   superblock (`kernel/src/store.rs:248`).
2. `store::load_files`: the same sequence with `+30` / `+31` and the 6 record
   sectors (`kernel/src/store.rs:424`).
3. `store::load_accounts`: `+26` / `+27` and the 2 record sectors
   (`kernel/src/store.rs:630`).

The fallback rule is narrow: the copy is read only when the primary fails to
parse. If the primary parses but the record CRC does not match the CRC field,
`load` returns `None` and never looks at the copy. In that case the VFS starts
with the default tree and, on the next mutation, overwrites the table.

Each parser rejects the table on the first bad record: path length 0 or above
`PATH_MAX`, a path that is not UTF-8, or a path without a leading `/`.

## Checker

There is no `fsck` and no offline checker. What exists:

| Tool | What it proves |
| --- | --- |
| load-time validation | magic, version, count, record CRC |
| `vfs test` | 40 in-RAM tree and file checks, `kernel/src/vfs.rs:780` |
| `vfs info` | store readiness, base LBA, generation, every node |
| `vfs format` | the three format versions, plus "migration no" |
| `make test-recovery` | two boots, superblock and table recovery |
| `make test-persistence` | files and accounts across four boots |

`vfs format` is `command_vfs` in `kernel/src/shell.rs:1090`, case `"format"`
at `kernel/src/shell.rs:1127`. It prints `dir v1 | files v1 | accounts v1 |
backup superblocks yes | migration no`. A reader accepts only its own version;
there is no upgrade path.

## Limits

- Legacy store limits: 64 directory records, 16 files, 8 accounts, 4096 bytes
  per file. These caps apply to its unmounted fallback. Mounted AngelFS
  version 2 volumes use their free blocks for file data and pointer maps.
- No journal, no copy-on-write, no per-record checksum, no rename, no
  timestamps, no links, no permissions beyond a 16-bit mode.
- The whole table is rewritten on every change. A directory create rewrites
  12 KiB; a file write rewrites every file slot.
- Both superblock copies are identical, so "recovery from the backup" means one
  sector, written when the first copy is unreadable but the second is intact.
- The store always talks to `block::Device::Ahci` (`kernel/src/store.rs:214`).
  An NVMe-only machine has no persistent store.
- The legacy store has no 4096-byte blocks, inode table, extents, free-block
  bitmap, generation-based metadata commit or `fsck`. Those pieces exist in the
  separate AngelFS version 2 implementation in `libs/angelfs`; see
  `docs/ANGELFS.md`.
- A file table commit is not atomic with the directory table. Two separate
  commits can disagree after a crash.

## See also

- [VFS](vfs.md)
- [Storage](storage.md)
- [Boot](boot.md)
- [Security](security.md)
- [Build guide](../guides/build.md)
- [Test guide](../guides/test.md)
- [Support matrix](../hardware/support-matrix.md)
- [Documentation index](../README.md)
