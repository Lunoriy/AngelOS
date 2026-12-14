# Running the AngelFS checker on an image

`angelfs-fsck` reads an AngelFS image on a plain machine. It needs no kernel, no
QEMU and no root, and it never writes to the image. Use it to answer one
question: is this volume still the one the commit protocol promised?

## Build

The tool is a small std package next to the library, with its own lockfile. The
kernel workspace builds for UEFI, so name the host target explicitly:

```
cargo build --manifest-path libs/angelfs/tools/fsck/Cargo.toml \
    --target x86_64-unknown-linux-gnu
```

The binary lands in
`libs/angelfs/tools/fsck/target/x86_64-unknown-linux-gnu/debug/angelfs-fsck`.

## Get an image

Any copy of the `AngelData` partition works. AngelFS starts at sector 2048 of
that partition, so the image must begin at the volume:

```
dd if=/dev/sda of=angelfs.img bs=512 skip=2048 count=262144
```

`count` covers the largest volume AngelFS allows, 128 MiB; a bigger disk gives
a bigger image, which is harmless.

The host tests also build images: `libs/angelfs/tests/fsck.rs` writes one,
checks it and removes it again on every run.

## Run

```
angelfs-fsck angelfs.img
```

```
angelfs-fsck: angelfs.img
  device: 1024 sectors, 512 KiB
  superblock slot A: valid, generation 7, 128 blocks, 80 free, 5 inodes used
  superblock slot B: valid, generation 6, 128 blocks, 81 free, 5 inodes used
  mounted state: slot 0, generation 7
  files 2, directories 3, inodes 5 used of 124, 5 reachable, depth 1
  blocks: 128 total, 46 metadata, 2 data, 80 free declared, 80 free in bitmap
  result: PASS (0 findings)
```

`--list` adds the directory walk:

```
  tree:
    /etc/
    /etc/hostname (7 bytes)
    /home/
    /home/readme (13 bytes)
```

The same image with one byte damaged in the newest snapshot:

```
  mounted state: slot 1, generation 6
  mount fell back to an older generation
  finding: metadata snapshot unreadable block 2 inode 0: slot 0 generation 7: inode block checksum mismatch
  result: PASS WITH FINDINGS (1 finding, the mounted generation is sound, the findings are about the slot it did not use; --consistent accepts this)
```

## Read the result

| Result | Exit | Meaning |
| --- | --- | --- |
| `PASS` | 0 | every checksum, every pointer, every directory entry and the free-space accounting agree |
| `PASS WITH FINDINGS` | 1 | a generation was walked with no findings of its own; every finding names the slot the checker did not mount, which is what an interrupted commit or a damaged older copy leaves |
| `FAIL` | 1 | the walked generation has a finding of its own, or no generation could be read at all |

Exit code 2 means the tool could not read the image or the arguments were wrong.

The middle row is what a power cut during a commit usually produces: mount
rolled back, the data is the last committed state, and the next commit writes
over the damaged slot. A script that accepts that state passes `--consistent`,
which turns the exit code into 0 for exactly that row and nothing else.

## What it checks

* the magic, CRC-32, version and geometry of both superblock slots;
* the metadata header of the walked snapshot, and that its generation matches
  the superblock;
* the CRC-32 of every inode block, directory block and bitmap block, and the
  checksum inside every inode;
* every file's size against its block pointers and the 16-block limit;
* every directory entry: the target inode exists, the type matches, the parent
  pointer agrees, and no inode is reachable twice;
* that every reachable inode is accounted for, and that no inode is in use
  without being reachable from the root;
* that every block is either free or referenced by exactly one entry;
* that the free-block and used-inode counts in the header match the media.

## What it does not check

* data block contents: only metadata carries a checksum, so a changed byte in a
  file's data is invisible to the checker;
* the flush behaviour of the device the image came from;
* the contents of the generation that mount did not use, beyond whether it could
  serve as a fallback. `--list` and `ls` show the mounted generation.

The rules behind these results are in `docs/architecture/angelfs.md`.
