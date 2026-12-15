# Files

There are two storage layers on the `AngelData` partition, and they have different jobs. The kernel VFS sits in front of both. This surprises people, so it is worth stating plainly: the fixed-table store in `kernel/src/store.rs` is the older layer and still holds accounts, `/etc` files, home directories and system directories. The `libs/angelfs` crate is the block filesystem, mounted as a volume inside `AngelData`. Both are real and both are in use.

## AngelData and the GPT image

`scripts/make-image.sh` builds a GPT disk with an EFI System Partition first and an `AngelData` partition after it. The installer writes the same layout. The kernel parses GPT read-only; only the installer writes a partition table. The legacy store begins at the first sectors of `AngelData`, and the AngelFS volume begins at sector 2048 of the partition (1 MiB in). A disk with no `AngelData` partition, such as the directory ESP used by `make run`, has no persistent store.

## The legacy store

The store is a set of fixed tables with primary and backup superblocks:

| Table | Holds |
| --- | --- |
| `ANGELDIR` | Up to 64 directory records |
| `ANGELFIL` | Up to 16 files, each up to 4096 bytes |
| `ANGELUSR` | Up to 8 accounts, format version 2 |

Those are hard caps, not defaults. A directory record and a file record have fixed sizes, so the smallest useful `AngelData` layout needs at least 166 sectors. Writes go records first, then the superblock, then the backup copy, then a flush. A torn write fails the CRC32 and the backup is used or the table is treated as missing. The store is what `vfs::read_file`, `vfs::write_file`, `/etc/network.conf`, `/etc/settings.conf` (on the settings branch) and the password table talk to.

## AngelFS

`libs/angelfs` formats, allocates, commits and checks version 1 of AngelFS. The kernel mounts it through `kernel/src/fs_mount.rs`. The on-disk layout uses 512-byte sectors and 4096-byte blocks:

| Item | Value |
| --- | --- |
| Superblocks | Two slots, blocks 0 and 1 |
| Metadata snapshots | Two slots of 22 blocks each |
| Data blocks start at | Block 46 |
| Inode size | 128 bytes, 31 per block, 4 inode blocks |
| Inode count | 124 |
| Directory blocks | 16 blocks, 63 entries per block |
| Name limits | 56 bytes on disk (`DIR_NAME_MAX`), 32 bytes through the API (`NAME_MAX`) |
| File blocks | 16 direct pointers per inode, so 64 KiB max file |
| Addressable volume | `MAX_BLOCKS` 32736 blocks, about 128 MiB; minimum 54 blocks |
| Path limits | 160 bytes, 32 directory levels |

The kernel currently caps a mounted volume at 4096 blocks (16 MiB) through `VOLUME_BLOCKS`, even though the format can address more. There is one allocation bitmap and no indirect blocks, no extents, no journal and no file larger than 64 KiB on disk. Metadata blocks are protected by CRC32.

Commit order is fixed: new data goes into free blocks and is flushed; a new metadata snapshot is written to the inactive slot and flushed; the inactive superblock is written and flushed; then the active slot is flipped. An error during the commit poisons the volume instead of flipping, so the next mount does not see half a change. At mount the kernel picks the valid superblock with the higher generation and falls back to the other slot if the first is damaged.

The shell has `vfs` and `angelfs` commands. `angelfs test` runs the in-kernel self-test, `vfs self-test` does the VFS checks, and the mount path imports the volume at an empty directory. The host suite covers format, crash points, malformed images and self-test; `scripts/test-angelfs.sh` runs the crate tests and a QEMU boot. See [AngelFS](../ANGELFS.md) for the detailed format and [AngelFS architecture](../architecture/angelfs.md) for the storage layer around it.

## The VFS

`kernel/src/vfs.rs` is an in-memory tree of nodes with owner/group/other permissions. Modes are fixed to 0755 for directories and 0644 for files; UID 0 bypasses permission checks. The tree is a mirror: mounting a volume imports it, and changes below the mount point are written to AngelFS first and then mirrored. The mirror ceilings are the ones packages run into:

| VFS limit | Value |
| --- | --- |
| Nodes | 64 |
| Files | 16 |
| Content per file | 4096 bytes |
| Name | 32 bytes |
| Path | 160 bytes |

A mount point must already exist, must be an empty directory, and cannot be `/`. Because the mirror is capped at 16 files and 4096 bytes per file, a mounted AngelFS volume exposes only that much through the VFS even though the on-disk format has more room. This is a real limit and the reason the package format's example archives are 3584 bytes. The VFS also keeps deleted nodes counted until the volume is dropped or remounted.

## The Files window

`kernel/src/files_ui.rs` and the `libs/files-view` crate draw one window over the splash grid. It opens at boot after the login shell is set up, lists the mounted volume, views a text file, and can copy, rename and delete. Delete asks `y/n` first; F2 and F5 open a name line; one status line reports done or the error. Copy and rename are a host-tested tree walk over the calls AngelFS already has, with 32 tests in the library. The window itself has no recorded real boot yet; the tests cover the model and the walk, not a photographed screen.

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

- VFS: 64 nodes, 16 files, 4096 bytes per file. Legacy tables: 64 dirs, 16 files, 8 accounts.
- AngelFS: 124 inodes, 16 directory blocks, 64 KiB max file, 16 MiB mount cap in this kernel.
- No journal, no `fsck` on a live mount, no sparse files, no symlinks, no file ownership change commands.
- GPT is read-only in the kernel. Only the installer writes a partition table.
- No guest has run with an NVMe-only disk and persisted: only AHCI carries the store.
- All filesystem boot tests ran under QEMU with OVMF only.
