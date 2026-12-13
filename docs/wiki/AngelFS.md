# AngelFS

AngelFS is designed but not implemented. This page separates what runs today
from what `docs/FILESYSTEM_DESIGN.md` specifies, because the two are easy to
confuse.

## What runs today

The kernel has a VFS with paths, nodes and permissions, backed by three fixed
tables on the `AngelData` partition:

| Table | Magic | Content | Limit |
| --- | --- | --- | --- |
| directories | `ANGELDIR` | path, owner, group, mode | 64 records |
| files | `ANGELFIL` | path, owner, mode, size, content slot | 16 files, 4096 bytes each |
| accounts | `ANGELUSR` | user name, UID, GID, password tag | 8 accounts |

Code: `kernel/src/vfs.rs` for the tree and the permission check,
`kernel/src/store.rs` for the tables, `kernel/src/block.rs` for the 512-byte
sector layer, `kernel/src/ahci.rs` and `kernel/src/nvme.rs` for the disks, and
`kernel/src/gpt.rs` to find the partition.

Each table is written with a primary and a backup superblock and a CRC32 over
the payload. On a damaged table the VFS starts with the default tree or without
files; there is no recovery beyond choosing the other superblock.

Shell commands on this slice: `ls`, `mkdir`, `rmdir`, `write`, `cat`, `rm`,
`cd`, `pwd`. Accounts: `useradd`, `userdel`, `passwd`, `su`, `fly`.

Deliberate limits of the slice:

- fixed sizes, no extents and no block bitmap;
- no rename, no timestamps, no hard links;
- no journal, no crash consistency;
- no file I/O from user space: only the kernel shell can read and write files.

## What AngelFS plans

Copy-on-write, checksummed, without a journal. 4096-byte blocks.

```
Block 0   Superblock A
Block 1   Superblock B

Superblock {
    magic: [u8; 8]     "ANGELFS\0"
    version: u32
    generation: u64
    root: InodeRef     (block, offset)
    block_size: u32    (4096)
    total_blocks: u64
    checksum: u64      own code, no crate
}

Inode {
    kind, mode, uid, gid, size, times,
    extents: [ { logical, physical, length } ],
    checksum
}
```

Free blocks are tracked with a bitmap and a generation number, because copy-on-
write leaves old blocks alive until the commit.

### Commit protocol

1. Write and verify the new data blocks.
2. Write the new metadata blocks: inode and extent leaf.
3. Write the new root block.
4. Write the superblock with `generation + 1` and a checksum, first one copy,
   then the second. The second write is the commit.
5. Only then free the old blocks.

A crash before step 4 leaves the old superblock valid. A crash after step 4
leaves the new generation valid. There is no half-committed state.

### Mount and recovery

- Check both superblocks, use the highest valid generation.
- On a bad checksum use the other copy and log a warning.
- An offline `fsck` checks every reachable block, reports orphaned blocks and
  repairs a defined set of errors. No heuristic repair.

### Metadata

Unix-style mode bits with room for ACLs, permission checks in the VFS and not in
the filesystem, timestamps in UTC with nanoseconds, no implicit rights from path
ownership.

### Not planned for the first format

No journal, no snapshots (copy-on-write generations are not a snapshot API), no
encryption and no compression in the base format, no size limit that is only a
current limit.

## Tests

Today: `vfs test` in the kernel shell, `scripts/test.sh` and
`scripts/test-persistence.sh` (four boots, 21 checks).

For the format itself, the plan is a mount test after a simulated crash at each
step of the commit protocol, a bit-flip test for every checksum, a copy-on-write
test that the old blocks stay readable until the commit, a fuzz test where random
blocks must fail the mount without a panic, and a long run that creates and
deletes a million files without a leak.

See `docs/FILESYSTEM_DESIGN.md` and `docs/adr/0007-filesystem-strategy.md`.
