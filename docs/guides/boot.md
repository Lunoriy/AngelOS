# Boot

Read from commit `e091c09`. Line numbers refer to that tree.

Two ways to see the kernel run: an emulator on this machine, or a USB stick on a
real one. Neither is a firmware install: the loader is unsigned, there is no
NVRAM boot entry, and the only entry point is the removable-media fallback
`\EFI\BOOT\BOOTX64.EFI`.

## QEMU with a directory as the ESP

```bash
make build
make run
```

`scripts/run.sh` builds first, copies `OVMF_VARS.fd` into `build/`, and starts
QEMU with the ESP exposed as a directory (`scripts/run.sh:29`,
`scripts/run.sh:34`):

| Setting | Default | Change it with |
| --- | --- | --- |
| machine | `q35` | edit the script |
| RAM | 512M | `ANGEL_MEM=1G` |
| CPU model | `max` | `ANGEL_CPU=Skylake-Client` |
| vCPUs | 4 | `ANGEL_CPUS=2` |
| display | none | edit the script; add `-display gtk` to see the framebuffer |
| console | COM1 on stdio | — |
| reboot | disabled (`-no-reboot`) | — |

With `-display none` the framebuffer is still set up but nothing shows it. The
terminal carries the text. Ctrl+A then X quits QEMU; `shutdown` in the shell
stops the kernel (`kernel/src/shell.rs:2631`).

A directory-backed ESP is convenient and not realistic: there is no GPT and no
`AngelData` partition, so the persistent store is unavailable and the shell runs
without it.

## QEMU with the real disk image

```bash
make image          # build/AngelOS-baremetal.img, 96 MiB
qemu-system-x86_64 -machine q35 -m 512 -cpu max -smp 2 \
  -display none -serial stdio -no-reboot \
  -drive if=pflash,format=raw,readonly=on,file=/usr/share/OVMF/OVMF_CODE.fd \
  -drive if=pflash,format=raw,file=build/OVMF_VARS.fd \
  -drive format=raw,file=build/AngelOS-baremetal.img
```

This is the path `scripts/test.sh` uses, so the GPT parser, AHCI and the
persistent store all run against a block device rather than a directory
(`scripts/test.sh:22`, `scripts/test.sh:307`).

The image is 96 MiB unless `ANGEL_IMAGE_MB` says otherwise
(`scripts/make-image.sh:33`); 69 MiB is the minimum, because a 64 MiB ESP and an
`AngelData` partition must both fit (`scripts/make-image.sh:46`). Layout: ESP at
1 MiB..64 MiB, `AngelData` from 64 MiB to 95% of the image
(`scripts/make-image.sh:74`, `scripts/make-image.sh:78`).

## A USB stick

Secure Boot must be off. There is no signature.

```bash
make image
lsblk                                    # find the stick, for example /dev/sdX
sudo umount /dev/sdX* 2>/dev/null
sudo dd if=build/AngelOS-baremetal.img of=/dev/sdX bs=4M status=progress oflag=sync
sync
```

Write the device, not a partition. The image is a complete GPT disk with a
protective MBR, so the stick stops being usable for anything else while the
image is on it. A raw-image writer in DD mode does the same job; a
filesystem-copy mode does not.

Keep the ESP that is already on a stick instead:

```bash
sudo mount /dev/sdX1 /mnt
sudo mkdir -p /mnt/EFI/BOOT
sudo cp build/esp/EFI/BOOT/BOOTX64.EFI /mnt/EFI/BOOT/BOOTX64.EFI
sudo cp build/esp/EFI/BOOT/KERNEL.ELF  /mnt/EFI/BOOT/KERNEL.ELF
sync
```

Then select the stick in the firmware boot menu, or let the removable-media
fallback find `\EFI\BOOT\BOOTX64.EFI`. The kernel needs the framebuffer the
firmware provides: on a laptop the display is the panel, and the serial log is
not available unless the board exposes COM1.

## The installer route

```bash
make installer-image     # build/AngelOS-installer.img
sudo dd if=build/AngelOS-installer.img of=/dev/sdX bs=4M status=progress oflag=sync
sync
```

Boot the installer stick in UEFI mode. It is its own UEFI application with its
own UI on the framebuffer:

| Command | Effect | Where |
| --- | --- | --- |
| `list` | list the whole disks again | `boot/angel-installer/src/main.rs:1362` |
| `install <n>` | select disk n as the target, then ask for confirmation | `boot/angel-installer/src/main.rs:1376` |
| `ERASE` | confirm and start writing | `boot/angel-installer/src/main.rs:1388` |
| `reboot` | cold reset through UEFI | `boot/angel-installer/src/main.rs:1366` |

A target must be at least 128 MiB and must not be the installer's own disk
(`boot/angel-installer/src/main.rs:1320`). The installer writes the protective
MBR, both GPT copies, the ESP and the data partition through the UEFI block I/O
protocol and reads everything back before it reports `PASS`.

## The ISO

`scripts/build-uefi.sh` also builds an El Torito EFI ISO with a 16 MiB FAT16
boot image holding both `BOOTX64.EFI` and `KERNEL.ELF`. A CD or DVD written from
it has no `AngelData` partition, so the persistent store reports unavailable.

## What you should see

On COM1 and on the framebuffer, in this order:

```
AngelOS! UEFI loader
[loader] framebuffer ...
[loader] kernel     ... at 0x4000000
[loader] handoff    ExitBootServices
[loader] jump       bootinfo ...
[ core ] loader       UEFI loader released firmware; kernel entry reached
[ mem  ] bootinfo     memory map re-parsed from handoff
[ boot ] ready        ... ms to shell prompt | profile ANGEL MAX PERFORMANCE
```

The exact lines are in `docs/UEFI_BOOT.md`; addresses, region counts and
timings change per run. Then the shell prompt appears and `help` lists the
commands.

## Pick the console you will actually see

| Need | Use |
| --- | --- |
| Text, scriptable, headless | `-display none -serial stdio`, as the scripts do |
| The real screen, no serial | the disk image on hardware, or `-display gtk` in QEMU |
| Both | `-serial stdio` plus a display; the kernel writes to both |

The keyboard works over PS/2 (`kernel/src/input.rs:238`), so a graphical QEMU
session is usable without a serial terminal.

## Invariants

- Firmware calls end at `ExitBootServices`. The loader prints to COM1 with port
  I/O only after that (`docs/UEFI_BOOT.md`).
- The kernel demands its linked address `0x0400_0000`. A firmware that owns that
  range stops the loader with `AllocateAddress for kernel failed`.
- Both payload files must be on the same volume: the loader resolves
  `KERNEL.ELF` on its own device handle.

## Limits

- **No physical machine has run this.** Every recorded boot is QEMU with OVMF
  (`docs/HARDWARE.md`).
- **Secure Boot off, unsigned, no boot entry.** The stick must be chosen in the
  firmware menu or found by the fallback path.
- **x86-64 UEFI only.** No BIOS/CSM, no 32-bit firmware, no ARM.
- **96 MiB image.** The rest of a larger stick stays unused.
- **No display mode choice.** The kernel takes the mode the firmware already
  set, and only 32-bit direct-colour modes are handled.
- **One `ExitBootServices` attempt.** Real firmware that allocates in that
  window makes the loader stop.

## See also

- [Build](build.md) — the artifacts this page boots.
- [Test](test.md) — the scripted boots.
- [Debug](debug.md) — serial log and GDB.
- [Release](release.md) — the versioned image.
- [Architecture: boot](../architecture/boot.md) — the loader and `BootInfo`.
- [Architecture: graphics](../architecture/graphics.md) — the console.
- [Support matrix](../hardware/support-matrix.md)
- [Documentation index](../README.md)
