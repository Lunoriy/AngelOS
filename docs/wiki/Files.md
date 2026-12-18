# Files

There are two storage layers on the `AngelData` partition, and they have different jobs. The kernel VFS sits in front of both. The fixed-table store in `kernel/src/store.rs` is the older layer and still holds accounts, `/etc` files, home directories and system directories. The `libs/angelfs` crate is the block filesystem, mounted as a volume inside `AngelData`. Both are real and both are in use.

## AngelData and the GPT image

`scripts/make-image.sh` builds a GPT disk with an EFI System Partition first and an `AngelData` partition after it. The installer writes the same layout. The kernel parses GPT read-only; only the installer writes a partition table. The legacy store begins at the first sectors of `AngelData`, and the AngelFS volume begins at sector 2048 of the partition (1 MiB in). A disk with no `AngelData` partition, such as the directory ESP used by `make run`, has no persistent store.

## The legacy store

The store is a set of fixed tables with primary and backup superblocks:

| Table | Holds |
| --- | --- |
| `ANGELDIR` | Up to 64 directory records |
| `ANGELFIL` | Up to 16 files, each up to 4096 bytes |
| `ANGELUSR` | Up to 8 accounts, format version 2 |

Those are hard caps, not defaults. Writes go records first, then the superblock, then the backup copy, then a flush. A torn write fails the CRC32 and the backup is used or the table is treated as missing. The store holds `/etc/network.conf`, `/etc/settings.conf`, the account table and paths outside an AngelFS mount.

## AngelFS

`libs/angelfs` formats, allocates, commits and checks AngelFS. The kernel mounts it through `kernel/src/fs_mount.rs`. Version 2 uses 512-byte sectors and 4096-byte blocks:

| Item | Version 2 value |
| --- | --- |
| Superblocks | Two slots, blocks 0 and 1 |
| Metadata snapshot | 54 blocks: 1 header, 20 inode blocks, 32 directory blocks, 1 free-space bitmap |
| Data blocks start at | Block 110 |
| Inodes (including root) | 620, 31 per block |
| Directory blocks | 32 per directory, chained, 63 entries per block |
| Block map per file | 8 direct pointers plus one indirect block (1023 entries) |
| Maximum file size | 64 blocks = 256 KiB |
| Volume size | up to 4096 blocks (16 MiB) in the kernel mount, 32736 blocks format maximum |

Every metadata block, indirect block and inode carries a CRC-32. A write commits a complete new snapshot into the inactive half and flips the superblock slot last; data and indirect blocks are flushed first. Version 1 images still mount with their old geometry (124 inodes, 16 directory blocks, 16 direct pointers, 64 KiB per file) and stay version 1 on writes. There is no automatic migration.

The shell has `vfs` and `angelfs` commands. `angelfs test` runs the in-kernel self-test, `vfs self-test` does the VFS checks, and the mount path imports the volume at an empty directory. The host suite covers format, crash points, malformed images and self-test; `scripts/test-angelfs.sh` runs the crate tests and a QEMU boot. See [AngelFS](../ANGELFS.md) for the detailed format and [AngelFS architecture](../architecture/angelfs.md) for the storage layer around it.

## The VFS

`kernel/src/vfs.rs` is an in-memory tree of nodes with owner/group/other permissions. UID 0 bypasses permission checks. The tree is a mirror: mounting a volume imports it, and changes below the mount point are written to AngelFS first and then mirrored.

| VFS limit | Value |
| --- | --- |
| Nodes | 1024 |
| Files | 620 |
| Content per file | 256 KiB |
| Path | 255 bytes |

A mount point must already exist, must be an empty directory, and cannot be `/`. Ring-3 programs can open, read, write, stat and list files through the native syscalls described in [Ring 3](../RING3.md).

## The Files window

`kernel/src/files_ui.rs` and the `libs/files-view` crate draw one window over the compositor. It opens at boot after the login shell is set up, lists the mounted volume, views a text file, and can copy, rename and delete. Delete asks `y/n` first; F2 and F5 open a name line; one status line reports done or the error. Copy and rename are a host-tested tree walk over the calls AngelFS already has, with 32 tests in the library.

## Where the code is

| Path | Role |
| --- | --- |
| `libs/angelfs/src/lib.rs` | AngelFS format, inodes, blocks, directories, commit and checks |
| `libs/angelfs/tests/` | Host tests: format, crash, malformed, self-test |
| `kernel/src/fs_mount.rs` | Kernel side of AngelFS, superblock selection and commit glue |
| `kernel/src/vfs.rs` | In-memory tree, permissions, paths, mount mirror |
| `kernel/src/store.rs` | Legacy fixed-table store on `AngelData` |
| `kernel/src/gpt.rs`, `block.rs`, `ahci.rs`, `nvme.rs` | Block devices and partition parsing underneath |
| `libs/files-view/src/lib.rs`, `kernel/src/files_ui.rs` | Files window model and drawing |
| `docs/ANGELFS.md`, `docs/architecture/angelfs.md`, `docs/architecture/vfs.md` | Format and architecture pages |

## Limits

- AngelFS v2: 620 inodes, 32 directory blocks per directory, 256 KiB per file, 16 MiB mount cap in this kernel.
- Legacy tables: 64 dirs, 16 files of 4096 bytes, 8 accounts. Files outside an AngelFS mount use these slots.
- No journal, no rename inside AngelFS itself, no hard links, no sparse files, no symlinks.
- GPT is read-only in the kernel. Only the installer writes a partition table.
- Only AHCI carries the persistent store; an NVMe-only machine has no store.
- All filesystem boot tests ran under QEMU with OVMF only.
