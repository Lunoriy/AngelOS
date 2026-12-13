# AngelFS on-disk format and commit protocol

AngelFS is the real filesystem of AngelOS!. It stores a versioned superblock in
two slots, a fixed inode table, directory-entry blocks, direct block pointers
for file data, and a free-space bitmap. Every metadata block carries a CRC-32.
A commit copies the whole metadata state into the region that the live
superblock does not point at and then flips the superblock slot, so a crash
leaves the old generation or the new one, never a mix.

The implementation is `libs/angelfs` (`no_std`, no external crates, no `unsafe`
block). The kernel adapter is `kernel/src/fs_mount.rs`; mount and unmount in the
VFS are `vfs::mount_angelfs` and `vfs::unmount_angelfs`. The offline checker is
`angelfs::check`, exposed as `angelfs fsck` and `vfs fsck`.

## 1. Fixed geometry

| Name | Value | Meaning |
| --- | --- | --- |
| Sector | 512 bytes | device transfer unit |
| Block | 4096 bytes | filesystem unit, 8 sectors |
| Superblock slots | blocks 0 and 1 | A and B |
| Snapshot | 22 blocks | header, inodes, directories, bitmap |
| Data area | block 46 .. total-1 | file content and nothing else |

Constants (all compile-time):

```
SECTOR_SIZE      512
BLOCK_SIZE       4096
SECTORS_PER_BLOCK 8
SUPERBLOCK_BLOCKS 2
INODE_BLOCKS      4
INODES_PER_BLOCK  31
INODE_COUNT       124          (4 x 31, index 0 is the root directory)
INODE_SIZE        128
DIR_BLOCKS        16
DIR_ENTRY_SIZE    64
DIR_ENTRIES       63
DIR_NAME_MAX      56
NAME_MAX          32           (API limit, matches the VFS)
MAX_FILE_BLOCKS   16           (direct pointers)
MAX_FILE_BYTES    65536
META_BLOCKS       22           (1 + 4 + 16 + 1)
SNAPSHOT_BLOCKS   44           (two snapshots)
DATA_FIRST_BLOCK  46
MIN_BLOCKS        54
MAX_BLOCKS        32736        (one bitmap block describes 4092 x 8 bits)
```

Block map:

```
block 0            superblock slot A
block 1            superblock slot B
block 2  .. 23     metadata snapshot 0  (belongs to slot A)
block 24 .. 45     metadata snapshot 1  (belongs to slot B)
block 46 .. N-1    data blocks
```

Snapshot layout, `base = SUPERBLOCK_BLOCKS + slot * META_BLOCKS` (2 or 24):

```
base + 0                 metadata header        (magic "ANGELMD\0")
base + 1 .. base + 4     inode table blocks 0..3
base + 5 .. base + 20    directory blocks 0..15
base + 21                free-space bitmap
```

The snapshot a superblock refers to is implied by the slot number. A superblock
in slot 0 always describes snapshot 0, a superblock in slot 1 always describes
snapshot 1. There is no pointer field that could disagree with the slot.

## 2. Checksums

Every metadata block (superblock, metadata header, inode block, directory block,
bitmap block) ends with a four-byte CRC-32:

* CRC-32/ISO-HDLC, polynomial `0xEDB88320`, initial value `0xFFFFFFFF`, final
  inversion — the same function GPT uses (`gpt::crc32`).
* The field is the last four bytes of the block (offset 4092..4096), stored
  little-endian.
* The CRC covers bytes 0..4092 of the block, that is the block with its own
  checksum field read as zero.

Each inode additionally carries its own CRC-32 in bytes 124..128, computed over
bytes 0..124. The inode checksum is redundant with the block checksum on
purpose: it lets the checker name the damaged inode and it catches a bad
generation field before the inode is used.

## 3. Superblock, 4096 bytes

| Offset | Size | Type | Field |
| --- | --- | --- | --- |
| 0 | 8 | bytes | magic `41 4E 47 45 4C 46 53 00` ("ANGELFS\0") |
| 8 | 4 | u32 LE | format version, `1` |
| 12 | 4 | u32 LE | block size, `4096` |
| 16 | 8 | u64 LE | total blocks on the volume |
| 24 | 1 | u8 | slot number: 0 = A, 1 = B |
| 25 | 3 | bytes | zero |
| 28 | 4 | u32 LE | generation, increases by one per commit |
| 32 | 4 | u32 LE | metadata blocks per snapshot, `22` |
| 36 | 4 | u32 LE | inode count, `124` |
| 40 | 4 | u32 LE | directory blocks per snapshot, `16` |
| 44 | 4 | u32 LE | first data block, `46` |
| 48 | 4 | u32 LE | free blocks, as counted when the snapshot was written |
| 52 | 4 | u32 LE | used inodes, as counted when the snapshot was written |
| 56 | 4036 | bytes | zero |
| 4092 | 4 | u32 LE | CRC-32 over bytes 0..4092 |

A slot that does not carry the magic at all was never written (a fresh
`format` clears the second slot) and counts as absent, not as damage. A slot is
accepted only when the magic matches, the CRC validates, the version
is `1`, the block size is `4096`, the geometry fields are exactly the constants
above, the slot byte matches the physical block, and `total_blocks` is within
`MIN_BLOCKS ..= MAX_BLOCKS`.

## 4. Metadata header, 4096 bytes

| Offset | Size | Type | Field |
| --- | --- | --- | --- |
| 0 | 8 | bytes | magic `41 4E 47 45 4C 4D 44 00` ("ANGELMD\0") |
| 8 | 4 | u32 LE | format version, `1` |
| 12 | 4 | u32 LE | generation, must equal the superblock generation |
| 16 | 4 | u32 LE | directory-slot bitmap, bit *n* = directory block *n* in use |
| 20 | 4 | u32 LE | free blocks in this snapshot |
| 24 | 4 | u32 LE | used inodes in this snapshot |
| 28 | 4064 | bytes | zero |
| 4092 | 4 | u32 LE | CRC-32 over bytes 0..4092 |

## 5. Inode, 128 bytes

Inode *n* lives in inode block `n / 31` at byte offset `(n % 31) * 128`.
Inode 0 is the root directory and is always a directory. Kind `0` means free.

| Offset | Size | Type | Field |
| --- | --- | --- | --- |
| 0 | 2 | u16 LE | POSIX mode bits |
| 2 | 2 | u16 LE | kind: 0 free, 1 regular file, 2 directory |
| 4 | 4 | u32 LE | uid |
| 8 | 4 | u32 LE | gid |
| 12 | 4 | u32 LE | size in bytes (files) or 0 (directories) |
| 16 | 4 | u32 LE | number of data blocks linked (directories: 1) |
| 20 | 4 | u32 LE | directory block index 0..15, or `0xFFFFFFFF` |
| 24 | 4 | u32 LE | parent inode number |
| 28 | 4 | bytes | zero |
| 32 | 64 | 16 x u32 LE | direct data block pointers, `0xFFFFFFFF` = none |
| 96 | 28 | bytes | zero |
| 124 | 4 | u32 LE | CRC-32 over bytes 0..124 |

An inode-table block holds 31 inodes at offsets 0..3968, zero padding at
3968..4092, and the block CRC at 4092..4096.

## 6. Directory block, 4096 bytes

A directory block holds 63 entries of 64 bytes; bytes 4032..4092 are zero and
4092..4096 holds the block CRC. Entry *i* starts at `i * 64`.

| Offset | Size | Type | Field |
| --- | --- | --- | --- |
| 0 | 4 | u32 LE | inode number |
| 4 | 1 | u8 | entry kind: 0 free, 1 file, 2 directory |
| 5 | 1 | u8 | name length, 1..56 |
| 6 | 2 | bytes | zero |
| 8 | 56 | bytes | name, zero padded |

Names are compared byte for byte. `.` and `..` are not stored; the parent of a
directory is the inode's parent field, and `..` is resolved from it.

## 7. Free-space bitmap block, 4096 bytes

Bytes 0..4092 are the bitmap: bit *b* of byte `b / 8` (mask `1 << (b % 8)`) is
set when block *b* is in use. Bytes 4092..4096 hold the block CRC. Superblocks,
both snapshots and the data blocks of every live file are all represented.
Blocks 0..45 are always marked used, so the allocator can only return data
blocks.

## 8. Commit protocol and why a crash is safe

A metadata mutation (create, write, append, mkdir, unlink, rmdir) runs these
steps in this exact order:

1. **Data first, into free space.** The new file content is written to blocks
   that the *live* bitmap marks free. Old data blocks are not reused by the same
   commit. Then `flush` is issued, so the data reaches the media before any
   pointer can name it.
2. **Complete metadata snapshot into the inactive region.** The in-memory
   model is serialised as all 22 blocks (header, 4 inode blocks, 16 directory
   blocks, bitmap) and written to the snapshot region of the *inactive* slot.
   Then `flush` is issued.
3. **Superblock write and flip.** The inactive superblock slot is written with
   `generation + 1`, the new free-block and inode counts, and a fresh CRC. Then
   `flush` is issued. Only after this flush returns does the in-memory live slot
   flip.
4. On any I/O error the handle is poisoned: further mutations are refused with
   "volume is poisoned by an earlier I/O error; remount". The media still holds
   the last committed generation.

Why no mix can be observed:

* A commit never writes the live snapshot region, never writes the live
  superblock, and never writes a data block that the live generation references.
* A crash during step 1 or step 2 leaves the live superblock and its snapshot
  untouched. Mount reads exactly the previous generation.
* A crash during step 3 can tear the inactive superblock. Its CRC then fails and
  mount ignores the slot, again using the previous generation. Because only one
  slot is written per commit, the other slot is never torn by the same commit.
* A crash after step 3 completed leaves the new generation, whose snapshot was
  fully written and flushed before the superblock was written.
* Generations strictly increase, so mount always has one unambiguous newest
  valid slot. Two slots can never claim the same generation.

Consequences and limits:

* Every commit rewrites all 22 metadata blocks (88 KiB). The filesystem is
  bounded: 124 inodes, 16 directories, 16 direct pointers (64 KiB) per file,
  and at most 32736 blocks (~128 MiB) per volume. That is the price for a simple,
  auditable commit path with no journal.
* Blocks written by an interrupted commit stay free in the live generation;
  they are reused by a later commit. No space is lost permanently, but the
  checker reports data blocks that are marked used while nothing references
  them.
* `flush` must reach the device cache. On AHCI that is FLUSH CACHE (EXT), on
  NVMe that is Flush. A device that ignores the flush cannot make the ordering
  durable; this is a hardware property, not a property of AngelFS.
* `Volume::format` is the only operation that writes both slots. It writes
  snapshot 0 and superblock slot 0 with generation 1 and clears slot 1, and it is
  explicitly destructive.

## 9. Mount

`Volume::mount` reads both superblock slots and keeps the valid slot with the
highest generation. It then reads that slot's snapshot and checks:

1. the metadata header magic, version, CRC, and that its generation equals the
   superblock generation;
2. every inode-block and directory-block CRC, and every inode CRC;
3. the bitmap CRC;
4. structural rules: inode kinds, pointer ranges, a pointer is not claimed
   twice, directory slots are allocated, every entry names a live inode, every
   parent pointer matches, no inode is reachable twice, the root is a directory;
5. free-space accounting: each used block is marked, each marked block is used,
   the bitmap free count matches the header, the inode count matches the header.

If the newest generation fails any check, mount tries the other slot. A single
damaged generation is therefore survivable and the mount reports
`recovered_from_previous`. If neither slot yields a valid generation, mount is
refused with the reason from the library, for example:

* `no valid AngelFS superblock` (neither slot passes magic, version or CRC),
* `both superblock slots failed their checksum`,
* `metadata header checksum mismatch`,
* `free-space accounting: free count mismatch`.

The VFS prints the reason verbatim: `[angelfs] error mount /mnt: <reason>`.

## 10. Offline checker

`angelfs::check(&mut device)` never writes and never needs a mounted volume. It
reads both superblock slots, validates the newest readable snapshot block by
block, walks every directory from the root, and recomputes the block and inode
accounting. It returns `CheckReport` with the slot states, generation, block and
inode counts, maximum depth, and a bounded list of issues (`kind`, `block`,
`ino`, `detail`). It is exposed as:

```
angelfs fsck        # AngelFS partition, mounted or not
vfs fsck            # same routine
```

`result: PASS (0 issues)` means every checksum, every pointer, the directory
graph and the free-space accounting are consistent. If the only findings are
damaged superblock slots — the normal trace of an interrupted commit, which the
next commit replaces — the command reports `PASS (mounted state consistent,
stale superblock slot)`. Anything else is `FAIL` with one `issue` line per
finding. `CheckReport::clean()` is the strict form; `CheckReport::consistent()`
ignores stale-slot findings only.

## 11. Where the volume lives

AngelFS occupies the `AngelData` GPT partition from sector 2048 (1 MiB). Sectors
0..165 stay reserved for the legacy `ANGELDIR`, `ANGELUSR` and `ANGELFIL` store,
which keeps working unchanged as the fallback for the VFS. The volume is capped
at 4096 blocks (16 MiB) and truncated to the partition size.

## 12. VFS mount and unmount

```
mkdir /mnt          # already present in the default tree
angelfs format      # explicit, destructive, root only
angelfs mount /mnt  # or: vfs mount /mnt
ls /mnt
angelfs unmount     # or: vfs unmount /mnt
```

* `angelfs format` leaves the fresh volume unmounted; it mounts it once to
  validate the result and drops it again, so `format` followed by `mount` is
  the normal sequence and a formatted volume is never implicitly writable.
* The mount point must exist, be a directory, be empty, and not be `/`.
* Mount mirrors the volume into the VFS tree. The mirror holds files up to 4096
  bytes and at most 16 files, because those are the existing VFS limits; a
  volume that exceeds them is refused with a clear reason instead of a partial
  tree.
* Mutations below the mount point are committed to AngelFS first and applied to
  the tree only if the volume accepted them. The tree is then authoritative for
  reads.
* The legacy store does not record nodes below the mount point, so a mount never
  duplicates data into `ANGELDIR`/`ANGELFIL`.
* Unmount refuses while the shell's current directory is inside the mount. It
  flushes the volume, drops it, and removes the mirrored nodes; the mount point
  stays as an empty directory.
* Without a mount, every VFS path behaves exactly as before.

## 13. Tests

* `libs/angelfs/tests/format.rs` — format, geometry, superblock slots,
  create/read/write/append/delete/list, nested directories, many files, limits,
  checker counts, file-backed image across unmount/remount.
* `libs/angelfs/tests/crash.rs` — one power loss after every possible sector
  write of a commit, for write, create, append, unlink, mkdir and rmdir. The
  volume must mount, pass the checker, and show the old or the new state.
* `libs/angelfs/tests/malformed.rs` — junk image, truncated device, damaged
  superblock slot, both superblocks, torn superblock, damaged inode block,
  damaged directory block, lying bitmap, pointer into the metadata area, block
  claimed twice, entry naming a free inode, wrong parent, free-space leak.
* `angelfs test` — the same library self-test in kernel memory: format,
  operations, crash matrix at every defined write, malformed metadata. It never
  touches the disk.
* `scripts/test-angelfs.sh` — runs the host suite and, when QEMU is available,
  the in-kernel `angelfs test`.
