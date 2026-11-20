# AngelOS! on real hardware

AngelOS! now has a boot path that does not depend on the emulator:

- the inverted AngelOS! banner is painted by the UEFI GOP before firmware is
  released;
- the boot log is mirrored into the framebuffer and stays visible above the
  shell prompt;
- the shell accepts input from the PS/2 keyboard as well as COM1;
- `scripts/make-image.sh` writes a GPT disk image with a FAT32 EFI System
  Partition containing `/EFI/BOOT/BOOTX64.EFI` and `/EFI/BOOT/KERNEL.ELF`.

The image has been booted through OVMF as a **raw disk** (virtio block device),
not only through the `fat:rw:` directory shortcut. It has **not** been tested on
physical hardware. Treat the hardware result as unverified until a machine has
actually booted it.

There are two ways to get a disk:

1. write the ready-made image with `dd` (below), or
2. boot `build/AngelOS-installer.img` and let the UEFI installer create the GPT,
   FAT32-ESP and copy the loader onto a selected target disk. See
   [INSTALLER.md](INSTALLER.md) for the interactive installer and its
   `scripts/test-installer.sh` end-to-end test.

## Build and write

Install `parted`, `dosfstools` and `mtools` on the build host, then:

```bash
bash scripts/make-image.sh
# output, size and SHA-256 are printed
```

Write the raw image to a USB stick. **This destroys the stick's contents.**

```bash
lsblk
sudo dd if=build/AngelOS-baremetal.img of=/dev/sdX bs=4M status=progress oflag=sync
sync
```

Use the whole device (`/dev/sdX`), not a partition (`/dev/sdX1`). Alternatively
use a raw-image writer such as Balena Etcher or Rufus in DD mode.

The image is 96 MiB by default. `ANGEL_IMAGE_MB=128` enlarges it. It contains a
FAT32 ESP and the `AngelData` partition used for persistent directories and
accounts; the FAT filesystem ends before the GPT backup area and the data
partition is not the whole disk. The current build is 100 663 296 bytes with
SHA-256
`83058581856aeeedbed87c414d3e24d678ecb4bee2a07f1cbb9eec2ebe5ad9c0`.
`fsck.fat -n` on the extracted partition reports no errors.

## Firmware settings

1. Enable UEFI boot (disable Legacy/CSM).
2. Disable Secure Boot. AngelOS! is unsigned and has no shim.
3. Select the USB device as the boot device, or keep the UEFI fallback path
   `/EFI/BOOT/BOOTX64.EFI`; the loader then reads `/EFI/BOOT/KERNEL.ELF` from
   the same ESP and starts it.
4. A GOP framebuffer is required. A machine that exposes only a Blt-only GOP
   still boots, but the banner and framebuffer console are unavailable; the
   serial console remains the fallback.
5. A PS/2 keyboard is needed for the local shell. USB HID keyboards are not
   implemented yet; if the machine has a serial port, COM1 115200 8N1 works.

## What is visible

The screen is black. The wide AngelOS! lockup is drawn in white across the top
(about 68% of the screen height at most), followed by a thin divider and the
live boot log. After boot, the same log remains above the `angelos:max>` prompt.
The banner is not a wallpaper behind text in the middle of the logo; the console
uses the reserved black area below it so every line stays readable.

## Remaining hardware limits

- No USB keyboard/mouse, network, GPU driver, sound or USB mass storage.
  NVMe supports synchronous 512-byte read/write/flush on one queue (polling);
  the write test is explicit and destructive on LBA 1.
- No Secure Boot, no ACPI power-off (`shutdown` halts the CPU).
- No general filesystem or file-content persistence yet: the shell and its
  embedded ELF images are the current user environment. The `AngelData`
  partition only holds the persistent directory and account metadata stores.
- No physical-hardware verification. The only evidence is OVMF booting the same
  GPT/FAT image through a block device.
- The PS/2 driver is polled from the shell thread and assumes the firmware left
  the 8042 in translated scancode-set-1 mode. A machine whose firmware does not
  do that may need the serial console.
- Framebuffer writes are mapped uncached after the kernel switches to its own
  page tables; a machine whose GOP surface is not a normal MMIO BAR should be
  tested explicitly.
