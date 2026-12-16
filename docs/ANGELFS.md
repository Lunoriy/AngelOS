# AngelFS on-disk format and commit protocol

AngelFS is the real filesystem of AngelOS!. It stores a versioned superblock in
two slots, an inode table, chained directory-entry blocks, direct and indirect
block pointers for file data, and a free-space bitmap. Every metadata block and
every indirect block carries a CRC-32. A commit copies the whole metadata state
into the region that the live superblock does not point at, flushes, and then
flips the superblock slot, so a crash leaves the old generation or the new one,
never a mix.

Format version 3 is the current format. Version 2 images still mount, read and
write with the same geometry and double-indirect file maps; version 2 keeps
zero timestamps and stays version 2 until formatted again. Version 1 images
still mount, read and write with their original geometry and stay version 1;
there is no automatic upgrade.

The implementation is `libs/angelfs` (`no_std`, no external crates, no `unsafe`
block). The kernel adapter is `kernel/src/fs_mount.rs`; mount and unmount in the
VFS are `vfs::mount_angelfs` and `vfs::unmount_angelfs`. The offline checker is
`angelfs::check`, exposed as `angelfs fsck` and `vfs fsck`.

## 1. Geometry

Versions 2 and 3 (version 3 is written by `Volume::format`):

| Name | Value | Meaning |
| --- | --- | --- |
| Sector | 512 bytes | device transfer unit |
| Block | 4096 bytes | filesystem unit, 8 sectors |
| Superblock slots | blocks 0 and 1 | A and B |
| Snapshot | 54 blocks | metadata header, 20 inode blocks, 32 directory blocks, bitmap |
| Data area | block 110 .. total-1 | file content, indirect blocks and nothing else |

Constants (all compile-time):

```
SECTOR_SIZE       512
BLOCK_SIZE        4096
SECTORS_PER_BLOCK 8
SUPERBLOCK_BLOCKS 2
INODE_BLOCKS      20
INODES_PER_BLOCK  31
INODE_COUNT       620          (20 x 31, index 0 is the root directory)
INODE_SIZE        128
DIR_BLOCKS        32
DIR_ENTRY_SIZE    64
DIR_ENTRIES       63
DIR_NAME_MAX      56
NAME_MAX          56           (API limit, matches the VFS)
DIRECT_BLOCKS     8
INDIRECT_POINTERS 1023         ((4096 - 4) / 4)
MAX_FILE_BLOCKS   32736        (limited by the volume bitmap, not by the map)
MAX_FILE_BYTES    134086656    (32736 x 4096; actual size is bounded by free blocks)
META_BLOCKS       54           (1 + 20 + 32 + 1)
SNAPSHOT_BLOCKS   108          (two snapshots)
DATA_FIRST_BLOCK  110
MIN_BLOCKS        118
MAX_BLOCKS        32736        (one bitmap block describes 4092 x 8 bits)
```

Version 1 keeps its original numbers and layout:

| Name | Version 1 value |
| --- | --- |
| `V1_INODE_BLOCKS` | 4 |
| `V1_INODE_COUNT` | 124 |
| `V1_DIR_BLOCKS` | 16 |
| `V1_DIRECT_BLOCKS` | 16 |
| `V1_MAX_FILE_BLOCKS` | 16 |
| `V1_MAX_FILE_BYTES` | 65536 (64 KiB) |
| `V1_META_BLOCKS` | 22 |
| `V1_DATA_FIRST_BLOCK` | 46 |
| `V1_MIN_BLOCKS` | 54 |

Version 2 block map:

```
block 0             superblock slot A
block 1             superblock slot B
block 2  .. 55      metadata snapshot 0  (belongs to slot A)
block 56 .. 109     metadata snapshot 1  (belongs to slot B)
block 110 .. N-1    data blocks and indirect blocks
```

Snapshot layout, `base = SUPERBLOCK_BLOCKS + slot * META_BLOCKS` (2 or 56):

```
base + 0                 metadata header        (magic "ANGELMD\0")
base + 1 .. base + 20    inode table blocks 0..19
base + 21 .. base + 52   directory blocks 0..31
base + 53                free-space bitmap
```

The snapshot a superblock refers to is implied by the slot number. A superblock
in slot 0 always describes snapshot 0, a superblock in slot 1 always describes
snapshot 1. There is no pointer field that could disagree with the slot. The
version 1 snapshot base is still `2` or `24` with 22 blocks per snapshot
(`snapshot_base_for(1, slot)`).

## 2. Checksums

Every metadata block (superblock, metadata header, inode block, directory block,
bitmap block) and every indirect block ends with a four-byte CRC-32:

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

| Offset | Size | Type | Field | Version 2 value |
| --- | --- | --- | --- | --- |
| 0 | 8 | bytes | magic `41 4E 47 45 4C 46 53 00` ("ANGELFS\0") | |
| 8 | 4 | u32 LE | format version | `3` (version 2 image: `2`; version 1: `1`) |
| 12 | 4 | u32 LE | block size, `4096` | |
| 16 | 8 | u64 LE | total blocks on the volume | |
| 24 | 1 | u8 | slot number: 0 = A, 1 = B | |
| 25 | 3 | bytes | zero | |
| 28 | 4 | u32 LE | generation, increases by one per commit | |
| 32 | 4 | u32 LE | metadata blocks per snapshot | `54` (v1: `22`) |
| 36 | 4 | u32 LE | inode count | `620` (v1: `124`) |
| 40 | 4 | u32 LE | directory blocks per snapshot | `32` (v1: `16`) |
| 44 | 4 | u32 LE | first data block | `110` (v1: `46`) |
| 48 | 4 | u32 LE | free blocks, as counted when the snapshot was written | |
| 52 | 4 | u32 LE | used inodes, as counted when the snapshot was written | |
| 56 | 4036 | bytes | zero | |
| 4092 | 4 | u32 LE | CRC-32 over bytes 0..4092 | |

A slot that does not carry the magic at all was never written (a fresh
`format` clears the second slot) and counts as absent, not as damage. A slot is
accepted only when the magic matches, the CRC validates, the version is `1`,
`2` or `3`, the block size is `4096`, the geometry fields equal that version's
constants above, the slot byte matches the physical block, and `total_blocks` is
within that version's `MIN_BLOCKS ..= MAX_BLOCKS`.

## 4. Metadata header, 4096 bytes

| Offset | Size | Type | Field |
| --- | --- | --- | --- |
| 0 | 8 | bytes | magic `41 4E 47 45 4C 4D 44 00` ("ANGELMD\0") |
| 8 | 4 | u32 LE | format version, must equal the superblock version |
| 12 | 4 | u32 LE | generation, must equal the superblock generation |
| 16 | 4 | u32 LE | version 1 only: directory-slot bitmap, bit *n* = directory block *n* in use |
| 20 | 4 | u32 LE | free blocks in this snapshot |
| 24 | 4 | u32 LE | used inodes in this snapshot |
| 28 | 8 | u64 LE | versions 2 and 3: directory-slot bitmap, bit *n* = directory block *n* in use (32 bits used) |
| 36 | 4056 | bytes | zero |
| 4092 | 4 | u32 LE | CRC-32 over bytes 0..4092 |

Versions 2 and 3 use 32 directory slots so the bitmap fits in a `u32`; it is
stored in a 64-bit field at offset 28 so the header can grow to 64 directory
blocks without moving another field. Offsets 16..20 are zero in versions 2 and
3.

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
| 16 | 4 | u32 LE | number of data blocks linked (directories: number of chained blocks) |
| 20 | 4 | u32 LE | directory slot index 0..31 (v1 0..15), or `0xFFFFFFFF` |
| 24 | 4 | u32 LE | parent inode number |
| 28 | 4 | bytes | zero |
| 32 | 32 | 8 x u32 LE | versions 2 and 3 direct data block pointers 0..7, `0xFFFFFFFF` = none |
| 64 | 8 | u64 LE | version 3 only: created time; zero in version 2 |
| 72 | 8 | u64 LE | version 3 only: modified time; zero in version 2 |
| 80 | 8 | u64 LE | version 3 only: accessed time; zero in version 2 |
| 88 | 8 | bytes | reserved, zero |
| 96 | 4 | u32 LE | versions 2 and 3 single-indirect block pointer, or `0xFFFFFFFF` = none |
| 100 | 4 | u32 LE | versions 2 and 3 double-indirect root pointer; `0` or `0xFFFFFFFF` = none (old version 2 images store zero here) |
| 104 | 20 | bytes | reserved, zero |
| 124 | 4 | u32 LE | CRC-32 over bytes 0..124 |

In a version 1 inode, bytes 32..96 hold 16 direct data block pointers and the
indirect pointer does not exist; bytes 96..124 are zero. Versions 2 and 3 use 8
direct pointers (bytes 32..64), one single-indirect pointer at byte 96 and one
double-indirect root at byte 100. Version 3 uses bytes 64..88 for nanosecond
timestamps; version 2 keeps those bytes zero. The same 128-byte record serves
all three versions.

An inode-table block holds 31 inodes at offsets 0..3968, zero padding at
3968..4092, and the block CRC at 4092..4096.

## 6. Directory block, 4096 bytes

A directory block holds 63 entries of 64 bytes. Entry *i* starts at `i * 64`.
The block ends with:

| Offset | Size | Type | Field |
| --- | --- | --- | --- |
| 4032 | 4 | u32 LE | version 2 next directory block slot, or `0xFFFFFFFF` = none |
| 4036 | 56 | bytes | zero |
| 4092 | 4 | u32 LE | block CRC over bytes 0..4092 |

In version 1, bytes 4032..4092 are zero and a directory is always one block.
In version 2 a directory inode points at the first slot and each block's `next`
field chains the next slot; the list of entries is the concatenation of the
chain in slot order. A directory can use up to `DIR_BLOCKS` = 32 slots in total,
shared across all directories in the snapshot; there is no per-directory fixed
limit beyond that shared pool. A new slot is appended to the chain only when
the existing blocks are full, and directory slots are returned to the pool on
`rmdir`.

Entry format:

| Offset | Size | Type | Field |
| --- | --- | --- | --- |
| 0 | 4 | u32 LE | inode number |
| 4 | 1 | u8 | entry kind: 0 free, 1 file, 2 directory |
| 5 | 1 | u8 | name length, 1..56 |
| 6 | 2 | bytes | zero |
| 8 | 56 | bytes | name, zero padded |

Names are compared byte for byte. `.` and `..` are not stored; the parent of a
directory is the inode's parent field, and `..` is resolved from it. The API
limits a name to `NAME_MAX` = 56 bytes, equal to the on-disk field, so a
38-character Git loose object name fits
for future callers.

## 7. File block map and indirect block

Logical file block `i` maps as follows in versions 2 and 3:

* `i < 8`: `inode.pointers[i]` (direct entry).
* `8 <= i < 8 + 1023`: entry `i - 8` of the block named by `inode.indirect`.
* `i >= 8 + 1023`: group `(i - 8 - 1023) / 1023`, entry
  `(i - 8 - 1023) % 1023` of the child indirect block named by entry `group`
  of the double-indirect root named by `inode.pointers[8]` (on-disk word 100).

An indirect block (single or double root, and every double child) is a normal
4096-byte block in the data area:

```
offset 0 .. 4092   1023 x u32 LE block pointers, 0xFFFFFFFF = none
offset 4092 .. 4096 CRC-32 over bytes 0..4092
```

Only entries needed for the file length are used; the remaining pointers are
written as `0xFFFFFFFF`. Reading, writing and the checker validate every
indirect block checksum. The single-indirect and double-indirect root and child
blocks are allocated with the file and released on unlink or rewrite. A
failed allocation returns `NoSpace`, releases every fresh block from that
attempt and leaves the old inode and bitmap intact. The bitmap limit
`MAX_BLOCKS` (32736 blocks) bounds `MAX_FILE_BLOCKS` and `MAX_FILE_BYTES`
(134086656 bytes); the actual file size is bounded further by free blocks.
Reading a file whose pointer is missing reports damage instead of zero-filling;
a version 2 image with zero in word 100 predates double indirection and maps no
blocks beyond the single-indirect range.

`write_file` replaces the whole file content in one commit and keeps the old
blocks until the new generation commits. `write_at`, `write_range` and
`append_file` rewrite or append only the touched logical blocks: blocks outside
the changed range keep their old physical pointers, and only new or changed
blocks (plus a fresh indirect block when the file uses one) consume free space.
The data path uses one 4096-byte buffer per block; it does not hold a second
copy of the whole file in memory and a partial write does not require free
space for the whole file.

## 8. Free-space bitmap block, 4096 bytes

Bytes 0..4092 are the bitmap: bit *b* of byte `b / 8` (mask `1 << (b % 8)`) is
set when block *b* is in use. Bytes 4092..4096 hold the block CRC. Superblocks,
both snapshots, every data block and every indirect block of live files are all
represented. Blocks `0 .. DATA_FIRST_BLOCK` are always marked used (0..45 in
version 1, 0..109 in version 2), so the allocator can only return data blocks.

## 9. Commit protocol and why a crash is safe

A metadata mutation (create, write, write_at, append, mkdir, unlink, rmdir) runs
these steps in this exact order:

1. **Data first, into free space.** New or changed file content and any new
   indirect block are written to blocks that the *live* bitmap marks free. Old
   data blocks are not overwritten by the same commit. Then `flush` is issued,
   so the data reaches the media before any pointer can name it.
2. **Complete metadata snapshot into the inactive region.** The in-memory
   model is serialised as all 54 blocks (header, 20 inode blocks, 32 directory
   blocks, bitmap; 22 blocks for version 1) and written to the snapshot region
   of the *inactive* slot. Then `flush` is issued.
3. **Superblock write and flip.** The inactive superblock slot is written with
   `generation + 1`, the new free-block and inode counts, and a fresh CRC. Then
   `flush` is issued. Only after this flush returns does the in-memory live slot
   flip.
4. On any I/O error the handle is poisoned: further mutations are refused with
   "volume is poisoned by an earlier I/O error; remount". The media still holds
   the last committed generation.

If free blocks run out during step 1, the call returns `NoSpace` (reported in the
shell as "no free data block"), releases every block it allocated for the
attempt, leaves the old inode and bitmap intact, and the volume stays usable
and clean. A failed write never marks a block used in the live generation.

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

* Every commit rewrites all 54 metadata blocks (216 KiB; 88 KiB in version 1).
  Versions 2 and 3 are bounded at 620 inodes, 32 directory blocks (chained, 63
  entries per block), at most 32736 blocks (~128 MiB) per file and per volume.
  That is the price for a simple, auditable commit path with no journal.
* Blocks written by an interrupted commit stay free in the live generation;
  they are reused by a later commit. No space is lost permanently, but the
  checker reports data blocks that are marked used while nothing references
  them.
* `flush` must reach the device cache. On AHCI that is FLUSH CACHE (EXT), on
  NVMe that is Flush. A device that ignores the flush cannot make the ordering
  durable; this is a hardware property, not a property of AngelFS.
* A single API call is atomic across a power cut: the old content or the new
  content, never half of either. That covers whole-file `write_file` and the
  block-wise `write_at`, `write_range` and `append_file` calls. It does not make
  a sequence of several calls atomic, and there is no multi-block transaction
  that commits two files or a file and a directory entry together; covering
  that would need a journal.
* `Volume::format` is the only operation that writes both slots. It writes
  snapshot 0 and superblock slot 0 with generation 1 and clears slot 1, and it is
  explicitly destructive. `Volume::format_legacy` exists for version 1 test
  images.

## 10. Mount

`Volume::mount` reads both superblock slots and keeps the valid slot with the
highest generation. Version 1 images use the version 1 geometry (4 inode blocks,
16 directory blocks, 16 direct pointers, 46-block data start, one directory
block per directory) and stay version 1 on every write; versions 2 and 3 use
the geometry above, and version 3 reads and writes inode timestamps. Formatting
a mounted volume is not available from the shell. It then reads that slot's snapshot and checks:

1. the metadata header magic, version, CRC, and that its generation equals the
   superblock generation;
2. every inode-block and directory-block CRC, every inode CRC, and every
   indirect-block CRC when a file uses one;
3. the bitmap CRC;
4. structural rules: inode kinds, pointer ranges, a pointer is not claimed
   twice, directory slots are allocated, directory chains do not loop or share
   slots, every entry names a live inode, every parent pointer matches, no inode
   is reachable twice, the root is a directory;
5. free-space accounting: each used block is marked, each marked block is used,
   the bitmap free count matches the header, the inode count matches the header.

If the newest generation fails any check, mount tries the other slot. A single
damaged generation is therefore survivable and the mount reports
`recovered_from_previous`. If neither slot yields a valid generation, mount is
refused with the reason from the library, for example:

* `no valid AngelFS superblock` (neither slot passes magic, version or CRC),
* `both superblock slots failed their checksum`,
* `metadata header checksum mismatch`,
* `unsupported AngelFS format version` (a version other than 1, 2 or 3),
* `free-space accounting: free count mismatch`.

Mount also refuses a known geometry whose superblock fields disagree with the
constants for that version; a version 1 superblock with version 2 numbers is
invalid, and a version 2 superblock with version 1 numbers is invalid.

The VFS prints the reason verbatim: `[angelfs] error mount /mnt: <reason>`.

## 11. Offline checker

`angelfs::check(&mut device)` never writes and never needs a mounted volume. It
reads both superblock slots, validates the newest readable snapshot block by
block, walks every directory chain from the root, and recomputes the block and
inode accounting, including indirect blocks. It returns `CheckReport` with the
slot states, generation, block and inode counts, maximum depth, and a bounded
list of issues (`kind`, `block`, `ino`, `detail`). It is exposed as:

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

## 12. Where the volume lives

AngelFS occupies the `AngelData` GPT partition from sector 2048 (1 MiB). Sectors
0..165 stay reserved for the legacy `ANGELDIR`, `ANGELUSR` and `ANGELFIL` store,
which keeps working unchanged as the fallback for the VFS. The volume is capped
at 4096 blocks (16 MiB) and truncated to the partition size. A version 2 volume
needs at least `MIN_BLOCKS` = 118 blocks (472 KiB) after that offset.

## 13. VFS mount and unmount

```
mkdir /mnt          # already present in the default tree
angelfs format      # explicit, destructive, root only
angelfs mount /mnt  # or: vfs mount /mnt
ls /mnt
angelfs unmount     # or: vfs unmount /mnt
```

* `angelfs format` writes version 2 and leaves the fresh volume unmounted; it
  mounts it once to validate the result and drops it again, so `format` followed
  by `mount` is the normal sequence and a formatted volume is never implicitly
  writable.
* The mount point must exist, be a directory, be empty, and not be `/`.
* Mount mirrors the volume into the VFS tree. The mirror keeps names, owners,
  modes and sizes; it does not load file content into memory. The VFS has no
  fixed node or file-content caps; the volume's 620 inodes, 32 directory blocks
  and free data blocks determine what fits.
* Reads of mounted files go through AngelFS: `cat` and `vfs::read_at` read one
  4 KiB block at a time, and `vfs::read_file` is the convenience call for
  callers that want a buffer. Mutations below the mount point are committed to
  AngelFS first and applied to the tree only if the volume accepted them.
* The legacy store does not record nodes below the mount point, so a mount never
  duplicates data into `ANGELDIR`/`ANGELFIL`.
* Unmount refuses while the shell's current directory is inside the mount. It
  flushes the volume, drops it, and removes the mirrored nodes; the mount point
  stays as an empty directory.
* Without a mount, VFS files live in RAM and the legacy `ANGELFIL` table persists
  at most 16 files of 4096 bytes each. Larger or more numerous unmounted files
  stay usable for the boot but the shell prints the store warning; keep normal
  files on a mounted AngelFS volume for persistence. The legacy table is kept
  as a fallback and is not a version 2 feature.

## 14. Tests

* `libs/angelfs/tests/format.rs` — format, geometry, superblock slots,
  create/read/write/append/delete/list, nested directories, many files, limits,
  checker counts, file-backed image across unmount/remount.
* `libs/angelfs/tests/size.rs` — direct, single-indirect and double-indirect
  block map inspection, large files read back in pieces with
  `read_at`/`read_range`, a file at `MAX_FILE_BYTES` and one byte over, 512
  files created and removed in one directory with free-block accounting, a
  version 1 image mounted and read, a version 2 image with a double-indirect
  file, recovery from `NoSpace` during double-indirect allocation with the
  volume still clean, and a full-disk write that leaves the file and free list
  consistent.
* `libs/angelfs/tests/crash.rs` — one power loss after every possible sector
  write of a commit, for whole-file write, `write_at`, append, create, unlink,
  mkdir and rmdir. The volume must mount, pass the checker, and show the old or
  the new state.
* `libs/angelfs/tests/malformed.rs` — junk image, truncated device, damaged
  superblock slot, both superblocks, torn superblock, damaged inode block,
  damaged directory block, lying bitmap, pointer into the metadata area, block
  claimed twice, entry naming a free inode, wrong parent, free-space leak.
* `angelfs test` — the same library self-test in kernel memory: format,
  operations, crash matrix at every defined write, malformed metadata. It never
  touches the disk.
* `scripts/test-angelfs.sh` — runs the host suite and, when QEMU is available,
  the in-kernel `angelfs test`.

## 15. What still needs a real boot

The host tests and `cargo check` prove the library, the host tools and the
kernel code paths; they do not run on real hardware or under QEMU in this
change. Still to verify with a real boot (`make test`, `angelfs test`,
`scripts/test-angelfs.sh`, `scripts/screenshot.sh`):

* the in-kernel `angelfs test` self-test and `angelfs format` / `angelfs mount`
  on a fresh QEMU AngelData partition with the version 2 geometry;
* a shell `write`/`cat`/`ls` of a file larger than 4 KiB on `/mnt` and a VFS
  `ls` of a directory with more than 63 entries;
* `angelfs fsck` after format, mount, large-write and unmount on a real disk
  image, including a power cut during a write if the test harness supports it;
* the boot log sink writing a file larger than the old 256 KiB cap and
  surviving a remount;
* AHCI and NVMe flush behaviour on real hardware, which is the property the
  commit ordering relies on;
* the legacy unmounted store warning when more than 16 files or a file over
  4096 bytes is written outside a mount.
