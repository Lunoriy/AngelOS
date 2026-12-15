# AngelOS! v0.1.0

The first public snapshot of AngelOS!: a small x86_64 operating system kernel in
Rust that boots from UEFI, owns the machine, and gives you a shell.

**Download:** `AngelOS-0.1.0-x86_64.img`
**SHA-256:** `<paste the value from AngelOS-0.1.0-x86_64.img.sha256>`

## What it is

AngelOS! is a hobby kernel with its own on-disk filesystem (AngelFS), its own VFS,
a ring-3 user runtime and its own shell. No Linux and no libc below the user
boundary: the firmware hands over the machine, and every layer above it is code
in this repository.

## Highlights

- **Boot:** UEFI loader, versioned `BootInfo` handoff, separate kernel ELF, own
  GDT/TSS/IDT, 4-level paging, SMEP/SMAP, NX/W^X.
- **SMP:** application processors started through a trampoline, per-CPU state,
  IPIs for reschedule, wake and TLB shootdown.
- **Scheduler:** kernel threads with per-CPU queues, work stealing and benchmark
  commands.
- **Storage:** AHCI and NVMe drivers, GPT parsing, a synchronous block layer.
- **Filesystem:** AngelFS with directories, files, permissions, inode numbers,
  account records and a backup superblock, behind a real kernel VFS.
- **Users and ring 3:** persistent accounts, `su`, `sudo`, home directories, an
  ELF64 loader with W^X validation and per-process address spaces.
- **Shells:** the kernel shell `angel` and the ring-3 shell `ush`.

## Try it

```bash
make run      # boot in QEMU + OVMF, console on your terminal
make smoke    # 30 second headless boot test
make test     # full end-to-end run (needs parted, mtools, dosfstools)
```

At the prompt, `help` lists the commands. `vfs test` runs forty filesystem
checks, `heap test` fifty allocator checks, `user run ush` starts the ring-3
shell.

## Installing the image

1. Verify the download: `sha256sum -c AngelOS-0.1.0-x86_64.img.sha256`
2. Write it to a USB stick:
   `sudo dd if=AngelOS-0.1.0-x86_64.img of=/dev/sdX bs=4M status=progress oflag=sync`
3. Boot with **Secure Boot disabled**. AngelOS! is not signed.

The image uses a GPT layout: an EFI System Partition with the loader and the
kernel, and an `AngelData` partition that the kernel formats for AngelFS.

## Known limitations

At the 0.1.0 release files were limited to 4096 bytes and AngelFS had no journal
or `fsck`. Later work raises the AngelFS/VFS limits to 256 KiB per file and 620
files, adds the offline checker and keeps version 1 images readable; see
`docs/ANGELFS.md`. The remaining limits: AngelFS has no journal, a ring-3 fault
ends the session, Bluetooth is a protocol test double over COM2, and only
x86_64 UEFI is supported.

## Thanks

Built by Lunoriy. See [the README](https://github.com/Lunoriy/AngelOS#readme)
for the full architecture description.

---

*After publishing, add the artifact from `make release` to this release and
replace the checksum placeholder above.*
