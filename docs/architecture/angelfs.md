# AngelFS commit protocol, recovery and guarantees

This page describes the commit path as it is implemented in `libs/angelfs`, what
a power cut can leave on the media, and what mount does with it. The on-disk
field layout is in `docs/ANGELFS.md`; this page does not repeat the byte offsets.

The claims on this page are backed by host tests in `libs/angelfs/tests`. The
numbers in section 6 come from a real `cargo test` run, not from a plan.

## 1. The commit path

A metadata mutation (create, write, append, truncate, mkdir, unlink, rmdir)
touches the media in three steps, in this order:

| Step | What is written | Sector writes | Barrier after |
| --- | --- | --- | --- |
| 1 | file data into blocks that the live bitmap calls free | 8 per block | flush |
| 2 | a complete metadata snapshot into the inactive slot: header, 4 inode blocks, 16 directory blocks, bitmap | 176 | flush |
| 3 | the inactive superblock slot with `generation + 1` | 8 | flush |

Only after the third flush returns does the in-memory live slot flip. A commit
never writes the live snapshot region, the live superblock, or a data block that
the live generation references.

The two regions of the volume alternate. A commit always writes the region that
the live superblock does not point at, so the previous generation stays intact
while the new one is built.

## 2. What a power cut can leave behind

Every interruption point of a transaction falls into one of four cases. This is
the complete list; there is no fifth state.

| Cut during | Media after the power cut | Generation mount opens |
| --- | --- | --- |
| step 1, or between steps 1 and 2 | live generation untouched, some free blocks hold new bytes | previous (the live one) |
| step 2 | live generation untouched, the inactive snapshot is partial | previous; the inactive slot cannot serve as a fallback |
| step 3 | inactive superblock torn or absent, checksum fails | previous; the slot is reported as damaged |
| after the last superblock sector | new generation complete in both regions | new |

A torn superblock is rejected because its CRC-32 no longer matches. A partial
snapshot is rejected because its header generation does not match the
superblock, or because one of its own block checksums fails. In both cases a
complete previous generation is available.

## 3. Recovery rule

Mount runs this rule and nothing else:

1. Read both superblock slots. Check magic, CRC, format version, geometry, the
   slot byte against its physical block, and the total block count.
2. Sort the usable slots by generation, newest first.
3. Try the newest slot: read its snapshot, verify the header, every inode block,
   every inode, every directory block and the bitmap, then run the structural
   and free-space checks.
4. If that snapshot is unusable, try the other slot, which holds the previous
   complete generation.
5. If neither slot yields a usable snapshot, refuse the mount and report the
   reason. Nothing was written.
6. Mount never writes. The damaged slot stays on the media until the next
   successful commit, which writes that region and replaces it.

The result is visible as `VolumeInfo::recovered_from_previous`: true when mount
rolled back to an older generation or when a written slot failed its checks.
The generation mount actually opened is in `VolumeInfo::generation`, and
`VolumeInfo::slot` names the region it read.

Mount does not repair in place. That is deliberate: a repair writes a
superblock, and a crash during the repair would produce a state that is harder
to reason about than the one it found. A rollback is enough because the previous
generation is complete and the next commit has to write that region anyway.

## 4. What the checker reports after a crash

`angelfs::check` reads the volume the way mount does and reports:

* every superblock slot that carries the magic but fails its checks, as
  `superblock slot A damaged` or `superblock slot B damaged`;
* a newest snapshot that cannot be read, as `metadata snapshot unreadable` with
  the slot, the generation and the reason;
* every structural, checksum and accounting finding of the generation it did
  walk.

`CheckReport::clean()` is true only when there is no finding at all. It is the
right question for "is this volume exactly what the protocol promised".
`CheckReport::consistent()` is the wider question: true when a generation was
walked and the only findings are damaged superblock slots. A volume that mount
rolled back after media damage is reported as a finding, because the newest
generation on the media really is damaged; the mounted generation is still
sound, and the operator can see that from `recovered_from_previous` and from the
finding list.

The host tool `angelfs-fsck` adds one policy on top, because an operator needs a
single verdict: when a generation was walked and every finding names a slot the
checker did not mount, it prints `PASS WITH FINDINGS`. A script that accepts
that state passes `--consistent`. This is the tool's rule, not a change to the
library.

## 5. Guarantees

| Property | Guaranteed | Reason or limit |
| --- | --- | --- |
| A metadata transaction is atomic | yes | the superblock flip is the only visibility point |
| A crash never exposes half-written metadata | yes | metadata is copied to the inactive region and every block is CRC-32 protected |
| A directory never points at a free inode after a crash | yes | the directory block, the inode and the bitmap are one snapshot |
| A file holds the old or the new content, never a mix | yes | data goes to free blocks and is flushed before any pointer names it |
| A file that was already committed stays readable | yes | the previous generation is never written by the next commit |
| Free-space accounting is exact after a crash | yes | the live bitmap is not touched until the superblock flips |
| Blocks written by an interrupted commit are lost | no | they stay free in the live generation and are reused |
| The checker finds a changed data byte | no | data blocks carry no checksum, only metadata blocks do |
| Ordering survives a device that ignores flush | no | this is a property of the device, not of AngelFS |
| Format survives a power cut | no | format writes both slots and is explicitly destructive |
| Two slots never claim the same generation | yes | each commit writes one slot with `generation + 1`; a torn slot is unreadable |
| A crash during recovery loses data | no | recovery only reads |

Files are limited to 16 direct blocks (64 KiB), 124 inodes, 16 directories and
32 736 blocks per volume. Those limits come from the fixed geometry.

## 6. Test evidence

`libs/angelfs/tests/crash_matrix.rs` defines `FaultDisk`, a host-only device
that wraps the library RAM image and can be armed at a chosen sector write:

| Fault | Behaviour |
| --- | --- |
| `Fault::Stop(n)` | accept `n` writes, then drop every later write and report success: a power cut |
| `Fault::Fail(n)` | fail write `n` and every later write with an I/O error, change nothing |
| `Fault::Tear(n)` | store the first half of sector `n`, fail the write, then stop: a torn sector |

The same file runs seven transactions against these faults at every sector write
of the transaction, including after the last one, and checks three things at each
point: the media mounts, the mounted generation is consistent, and the visible
state is the old one or the new one.

Result of the last run (`cargo test -p angelfs --test crash_matrix`):

| Transaction | Writes per transaction | Injection points | Old state | New state |
| --- | --- | --- | --- | --- |
| write (3 blocks) | 208 | 627 | 624 | 3 |
| append | 192 | 579 | 576 | 3 |
| truncate | 184 | 555 | 552 | 3 |
| create | 184 | 555 | 552 | 3 |
| unlink | 184 | 555 | 552 | 3 |
| mkdir | 184 | 555 | 552 | 3 |
| rmdir | 184 | 555 | 552 | 3 |
| **total** | | **3981** | **3960** | **21** |

Twenty-one of the 3981 points show the new state: for each of the three faults,
the point after the last superblock sector. Every other point leaves the old
generation, which is the strict result the protocol promises.

`libs/angelfs/tests/fuzz.rs` feeds 1800 deterministic cases to the parser: 900
random images and 900 mutations of a valid image, including truncated images.
None panicked. The largest single allocation in the whole run was 1236 KiB and
the peak was 3712 KiB, against budgets of 8 MiB and 32 MiB.

`libs/angelfs/tests/fsck.rs` builds an image on disk, checks it, flips one
metadata byte, and checks again. It also pins the limit that matters: a changed
data byte is not a finding, because data blocks are not checksummed.

The whole suite is 45 host tests: the 37 that were already there, plus 4 crash
matrix tests, 1 fuzz test and 3 checker tests.

## 7. What is not here

There is no journal and no redo log. A rollback to the previous complete
generation is the whole recovery story. That is enough for metadata, and it is
why the filesystem stays small and auditable. It does not protect data blocks
from media errors, and it does not make a commit cheaper: every commit still
writes all 22 metadata blocks.
