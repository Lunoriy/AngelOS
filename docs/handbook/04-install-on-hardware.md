# 04 Install on hardware

This path is not proven. No physical machine has booted AngelOS. Every recorded
boot, including the installer test, ran in QEMU with OVMF. Read the last section
before you write anything to a disk.

Two routes exist: write the ready-made image with `dd`, or boot the installer
from one stick and let it write another disk. Both produce the same layout.

## Before you start

| Need | Why |
| --- | --- |
| a stick of 96 MiB or more | the default image is 96 MiB; the rest stays unused |
| UEFI firmware with Secure Boot off | the loader is unsigned |
| a GOP framebuffer | the screen is drawn through the firmware framebuffer |
| a PS/2 keyboard, a serial terminal, or a USB keyboard the xHCI path can drive | the USB keyboard code is written but has never run on a controller |

The image is a complete GPT disk with a protective MBR. The stick stops being
usable for files while the image is on it.

## Route 1: write the image with dd

```bash
$ make image
$ lsblk
```

Find the stick by its size and model, not by its letter. Then unmount it and
write the whole device:

```bash
$ sudo umount /dev/sdX* 2>/dev/null
$ sudo dd if=build/AngelOS-baremetal.img of=/dev/sdX bs=4M status=progress oflag=sync
$ sync
```

Write `/dev/sdX`, not `/dev/sdX1`. The image carries its own partition table, and
writing it to a partition produces a disk inside a partition.

`scripts/make-image.sh` prints the SHA-256 of the image. A graphical raw-image
writer in DD mode does the same job; a filesystem-copy mode does not, because it
never writes the partition table.

## Route 1b: keep an existing ESP

If the stick already has a FAT32 EFI System Partition you want to keep:

```bash
$ sudo mount /dev/sdX1 /mnt
$ sudo mkdir -p /mnt/EFI/BOOT
$ sudo cp build/esp/EFI/BOOT/BOOTX64.EFI /mnt/EFI/BOOT/BOOTX64.EFI
$ sudo cp build/esp/EFI/BOOT/KERNEL.ELF  /mnt/EFI/BOOT/KERNEL.ELF
$ sync
$ sudo umount /mnt
```

The loader reads `\EFI\BOOT\KERNEL.ELF` from the volume it was started from, so
both files must be on the same volume.

## Route 2: the installer

```bash
$ make installer-image
$ sudo dd if=build/AngelOS-installer.img of=/dev/sdX bs=4M status=progress oflag=sync
$ sync
```

Boot that stick in UEFI mode. The installer draws its own screen and takes four
commands:

```text
list                 list the disks again
install <n>          select disk n, then ask for confirmation
ERASE                confirm and start writing
reboot               cold reset through UEFI
```

A target must be at least 128 MiB, and the installer refuses its own disk. It
writes the protective MBR, both GPT copies, the ESP and the `AngelData`
partition through the UEFI block I/O protocol, then reads everything back. A
successful run ends with a verify line and `install disk <n>: PASS`. Sectors
outside those partitions are not wiped; old data can survive.

## Firmware settings

| Setting | Value | Why |
| --- | --- | --- |
| Boot mode | UEFI only, CSM off | there is no BIOS path |
| Secure Boot | off | no signature and no shim |
| Boot order | the stick, or the removable fallback | the image ships no NVRAM entry |
| Graphics | the firmware default GOP mode | the kernel takes the mode the firmware set |

When the firmware has a boot-from-file picker, choose
`\EFI\BOOT\BOOTX64.EFI` on the stick.

## What you should see

A black screen with the AngelOS lockup at the top, a divider, and the boot log
running underneath. The prompt appears after the last boot line, as
`root@angelos:/#`. The log stays above the prompt. On a machine with a serial
port, the same text arrives on COM1 at 115200 8N1.

## When the screen stays black

| Check | What to look for |
| --- | --- |
| Secure Boot | a security violation, or the firmware refusing the file; turn it off |
| Boot mode | CSM or legacy boot selected; the loader is a PE32+ EFI application |
| Medium | the firmware booted another device; pick the stick by name |
| Path | `BOOTX64.EFI` not under `\EFI\BOOT\`; the fallback path is literal |
| Kernel file | `KERNEL.ELF` missing from the same volume |
| Display mode | a 24-bit or palette framebuffer; only 32-bit direct colour is handled |
| Keyboard | USB only, and the boot log never reaches `[ xhci ] keyboard`; attach a serial terminal |
| Firmware quirk | the loader makes one `ExitBootServices` attempt |

If the machine has COM1, attach a terminal before you conclude anything.

## What is not proven

- No physical machine has booted this image. The installer test that installs on
  an empty image and boots the target twice runs in QEMU.
- The PS/2 driver polls and assumes the firmware left the 8042 in translated
  scancode-set-1 mode.
- The framebuffer is remapped uncached after the kernel switches page tables; a
  surface that is not an MMIO BAR has not been tested.
- The USB keyboard path has no controller behind it in any recorded run.
- Only 512-byte logical sectors are supported, there is no USB storage driver,
  and there is no Secure Boot support.
- An NVMe-only machine boots but keeps no persistent data.

## See also

- [Run in QEMU](03-run-in-qemu.md): test the image before you write it.
- [Troubleshooting](05-troubleshooting.md): messages and what they mean.
- [Boot guide](../guides/boot.md): the USB steps with file references.
