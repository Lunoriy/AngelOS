# Booting on real hardware

AngelOS builds a UEFI disk image. Nothing in the boot path depends on the
emulator: the image has a GPT, a FAT32 EFI System Partition and the firmware
fallback path `/EFI/BOOT/BOOTX64.EFI`. The same image has been booted through
OVMF as a raw block device, not only through the `fat:rw:` directory shortcut.

It has not been booted on a physical machine. Read the last section before you
treat any of this as verified on a laptop or a USB stick.

## Two ways to get a disk

1. Write the ready-made image with `dd`.
2. Boot the installer image and let the UEFI installer write the target disk.

### Write the image with dd

```bash
make image
# prints path, size and SHA-256 of build/AngelOS-baremetal.img
lsblk
sudo dd if=build/AngelOS-baremetal.img of=/dev/sdX bs=4M status=progress oflag=sync
sync
```

Use the whole device (`/dev/sdX`), not a partition (`/dev/sdX1`). This destroys
what was on the stick. A raw-image writer in DD mode does the same job; a
filesystem-copy mode does not.

The image is 96 MiB by default and `ANGEL_IMAGE_MB=128 make image` enlarges it.
It holds a 64 MiB FAT32 ESP and an `AngelData` partition that ends before the
GPT backup area.

### Use the installer

The installer is its own UEFI application. It is not part of the kernel and the
kernel is not involved in installing.

```bash
make installer-image      # build/AngelOS-installer.img
sudo dd if=build/AngelOS-installer.img of=/dev/sdX bs=4M status=progress oflag=sync
sync
```

Boot the stick in UEFI mode. The installer lists whole disks and takes these
commands:

```text
list                 list the disks again
install <n>          select disk n as the target
ERASE                confirm the warning and start
reboot               cold reset through UEFI
```

`install 0` on the installer's own disk is rejected. A disk is also rejected if
it carries the installer volume label `ANGELINST`. The target must be at least
128 MiB, because a 64 MiB ESP and a usable data partition must both fit.

After a successful run the installer prints a verify line with the sizes of
both payloads and `PASS`, then `install disk <n>: PASS`. Detach the installer
medium and boot the target.

## What the installer writes

All writes go through the UEFI block I/O protocol and every result is read back
through the same protocol. There is no host `dd` step and no simulated success.

| Structure | Implementation |
| --- | --- |
| Protective MBR | LBA 0, partition type `0xEE`, signature `0x55AA` |
| Primary GPT | LBA 1, 128 entries of 128 bytes from LBA 2, header and entry CRC32 |
| Backup GPT | entries at `last_lba - 32`, header at `last_lba` |
| ESP | 64 MiB, LBA 2048 to 133119, type `C12A7328-F81F-11D2-BA4B-00A0C93EC93B`, name `AngelOS!` |
| AngelData | LBA 133120 to `last_lba - 33`, type `0FC63DAF-8483-4772-8E79-3D69D8477DE4`, name `AngelData` |
| FAT32 | 512-byte sectors, one sector per cluster, 32 reserved sectors, two FATs |
| Payload | `/EFI/BOOT/BOOTX64.EFI` (loader) and `/EFI/BOOT/KERNEL.ELF` (kernel) |

Both payloads are embedded in the installer binary and written as two separate
files. The loader reads `\EFI\BOOT\KERNEL.ELF` from the ESP at run time, so the
split is real, not a build detail.

The readback check covers the primary and backup GPT headers, the ESP type and
bounds, the `AngelData` type, name and bounds, the FAT32 boot sector and FAT
geometry, the directory chain `EFI` to `BOOT` to both files, both file sizes and
every byte of both payloads.

The installer replaces the partition table, the ESP and the `AngelData`
partition. It does not guarantee that sectors outside those partitions are
wiped. Old data can survive. There is no dual-boot support, no size choice and
no rollback.

## Firmware settings

1. UEFI boot on, CSM or legacy boot off.
2. Secure Boot off. AngelOS is unsigned and ships no shim.
3. Boot the stick, or keep the removable fallback path `/EFI/BOOT/BOOTX64.EFI`.
4. A GOP framebuffer is required for the banner and the framebuffer console. A
   Blt-only GOP still boots, and the serial console remains.
5. Keyboard input comes from a PS/2 keyboard or from COM1 at 115200 8N1. USB HID
   keyboards are not implemented.

The screen is black, with the AngelOS lockup at the top, a divider and the live
boot log. After boot the log stays above the prompt.

## What is not proven on real machines

- No physical hardware has booted AngelOS. All PASS results in this repository
  come from QEMU with OVMF, including the installer test that installs on an
  empty image and boots the target twice.
- The PS/2 driver polls from the shell thread and assumes the firmware left the
  8042 in translated scancode-set-1 mode. Firmware that does not may need the
  serial console.
- The framebuffer is remapped uncached after the kernel switches to its own page
  tables. A GOP surface that is not a normal MMIO BAR has not been tested.
- Only 512-byte logical blocks are supported. 4K-native disks are not offered.
- No USB keyboard, mouse, mass storage, network, GPU driver or sound. No ACPI
  power-off; `shutdown` stops the CPU.
- No Secure Boot, no signature check on the loader or the kernel, no ASLR.
- The installer has no hardware evidence behind it. "Boots after installation"
  describes the documented QEMU/OVMF run, not a specific laptop or stick.
