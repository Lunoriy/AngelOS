# 04 Install on hardware

This path is not proven. No physical machine has booted AngelOS. Every recorded
boot, including the installer test, ran in QEMU with OVMF. Read the last section
before you write anything to a disk.

Two routes exist. The installer runs inside AngelOS and copies the boot loader
and the kernel to a second disk; the manual route writes a prepared image or an
existing ESP from another machine. The installer is the intended route. The
manual route is the fallback and the way to produce the stick you boot first.

## Before you start

| Need | Why |
| --- | --- |
| a stick of 96 MiB or more | the default image is 96 MiB; the rest stays unused |
| a second disk of 128 MiB or more, empty | the installer refuses anything smaller |
| UEFI firmware with Secure Boot off | the loader is unsigned |
| a GOP framebuffer | the screen is drawn through the firmware framebuffer |
| a PS/2 keyboard, and a serial terminal for the installer | USB keyboards are not implemented, and the installer reads its commands from COM1 |
| a PS/2 keyboard, a serial terminal, or a USB keyboard the xHCI path can drive | the USB keyboard code is written but has never run on a controller |

The image is a complete GPT disk with a protective MBR. The stick stops being
usable for files while the image is on it.

## Route 1: the installer inside AngelOS

**Status: wired in the shell, never booted.** `installer::run()` lives in
`kernel/src/installer.rs`, its plan is host-tested, and the shell command
`install` starts it. No recorded boot has used that path. The standalone
installer image from Route 2c is the one the proof below boots. Read
[the installer architecture](../architecture/installer.md) before you write to
a real disk.

The installer copies `EFI/BOOT/BOOTX64.EFI` and `EFI/BOOT/KERNEL.ELF` from the
ESP the machine booted from onto one other AHCI disk. It writes a protective
MBR, a primary and a backup GPT, one 64 MiB FAT32 ESP and one AngelData
partition, then flushes and reads both files back with a CRC-32 check.

1. Produce a boot stick with Route 2a or 2c, because the installer has to run
   from something.
2. Boot the machine in UEFI mode with the second, empty disk attached. Keep the
   boot stick attached; it is the source.
3. Type `install` at the shell. It starts `installer::run()` and prints the
   disk list.
4. Type `list`. Every AHCI port with a disk is shown with its model, its size
   and its capacity in sectors. A disk that carries the AngelOS boot files is
   marked `BOOT DISK`. So is every other disk with the same signature, because
   the check is the content, not a device letter.
5. Type `install <n>` for a target that is not marked `BOOT DISK`. The prompt
   shows the model and the size of the disk you picked and asks for the word
   `ERASE`. Nothing is written before that word.
6. Wait for the `verify` line and `install disk <n>: PASS`. Remove the source
   stick and boot the target. The two-partition layout is ready when the shell
   prompt appears.

The target must have 128 MiB or more and use 512-byte logical sectors. The
installer refuses its own boot medium, a read-only disk, a disk without a
capacity from IDENTIFY DEVICE, and any disk below the minimum. It does not
preserve partitions. Sectors outside the new GPT, the ESP and AngelData are not
wiped, so old data can remain there. There is no rollback.

The confirmation is a typed word on purpose: the install destroys the target
disk, and a stray keypress must not do that.

### The proof that the installer works

`scripts/installer-boot-proof.sh` drives the standalone installer image from
Route 2c. That image boots straight into its own `installer>` prompt, so the
script needs no shell. Four QEMU runs share one empty 128 MiB target disk, and
each run keeps its own serial log in `build/installer-boot/`:

| Run | What it proves |
| --- | --- |
| `01-refuse-boot-disk` | `install 0` is refused; disk 0 is a writable 160 MiB disk, so only its boot signature can explain the refusal, and the target is unchanged |
| `02-refuse-no-erase` | `install 1` followed by a word that is not `ERASE` aborts, and the target is unchanged |
| `03-install` | `install 1` then `ERASE` writes the disk, and the readback verify reports PASS |
| `04-boot-installed` | only the target is attached; the log shows `[loader] file KERNEL.ELF`, `[loader] handoff ExitBootServices`, `[ boot ] ready`, `[ vfs ] store AngelData` and the `root@angelos:` prompt |

Every run compares the SHA-256 of the target before and after, so a refused run
that wrote anyway fails the script. The job `.github/workflows/installer-boot.yml`
runs the same script on a runner and uploads those logs as the
`installer-boot-logs` artifact, so you can read the proof without a machine of
your own. To repeat it locally: `bash scripts/installer-boot-proof.sh`. It needs
QEMU, OVMF, parted, dosfstools and mtools, like the other test scripts.

## Route 2: the manual way

These steps run on another machine and do not need the AngelOS installer. They
are also the way to make the stick Route 1 starts from.

### 2a: write the image with dd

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

### 2b: keep an existing ESP

If the disk already has a FAT32 EFI System Partition you want to keep:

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

### 2c: the standalone installer image

```bash
$ make installer-image
$ sudo dd if=build/AngelOS-installer.img of=/dev/sdX bs=4M status=progress oflag=sync
$ sync
```

This is a separate UEFI program, not the kernel installer from Route 1. Boot the
stick in UEFI mode. It takes `list`, `install <n>`, `ERASE` and `reboot`. It
writes the same layout through the UEFI block I/O protocol and reads it back.
The test that installs on an empty image and boots the target twice runs in
QEMU.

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

The installer prints its own lines with the `[installer]` prefix on the same
console. Its commands and its confirmation are read from COM1 only.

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
- The kernel installer in Route 1 has not been booted. Its plan has host tests;
  no run has typed `install` at the shell. The proof above boots the standalone
  installer image, which writes the same GPT, ESP and AngelData layout.
- No real AHCI controller and no USB stick has been written: the proof uses raw
  image files in QEMU.
- The kernel installer reads its commands from COM1. A machine without a serial
  port can boot, but cannot use Route 1.
- The PS/2 driver polls and assumes the firmware left the 8042 in translated
  scancode-set-1 mode.
- The framebuffer is remapped uncached after the kernel switches page tables; a
  surface that is not an MMIO BAR has not been tested.
- Only 512-byte logical sectors are supported, there is no USB stack, and there
  is no Secure Boot support.
- An NVMe-only machine boots but keeps no persistent data, and the installer
  does not offer an NVMe target.
- The USB keyboard path has no controller behind it in any recorded run.
- Only 512-byte logical sectors are supported, there is no USB storage driver,
  and there is no Secure Boot support.
- An NVMe-only machine boots but keeps no persistent data.

## See also

- [The installer architecture](../architecture/installer.md): what is written,
  in which order, and what can go wrong.
- [Run in QEMU](03-run-in-qemu.md): test the image before you write it.
- [Troubleshooting](05-troubleshooting.md): messages and what they mean.
- [Boot guide](../guides/boot.md): the USB steps with file references.
