# ISO image

The `iso` workflow builds one file, `AngelOS-<version>-x86_64.iso`, on a clean
GitHub runner. It is a hybrid UEFI image: the same file boots from a CD-ROM
passed to QEMU and from a USB stick written with `dd`. The ISO is built from
the loader, kernel and wallpaper in the ESP that `scripts/make-image.sh`
already produces.
already produces, plus an `AngelData` partition with an empty, preformatted
AngelFS volume.

The write path depends on the media:

- Booted as a CD-ROM, the partition layer comes up read-only. The boot log
  marks `AngelData` as `read-only media (CD-ROM) | writes refused`, and the
  shell rejects writes with `[vfs] error ...: read-only media (CD-ROM)`.
- Booted from a USB stick written with `dd`, `AngelData` is writable. Files
  saved in the mounted AngelFS volume survive a reboot.

## Download

Open the [iso workflow runs](https://github.com/Lunoriy/AngelOS/actions/workflows/iso.yml)
and download the `angelos-iso` artifact from a successful run. The artifact
holds:

| File | Purpose |
| --- | --- |
| `AngelOS-<version>-x86_64.iso` | the hybrid ISO |
| `AngelOS-<version>-x86_64.iso.sha256` | digest only, for a quick comparison |
| `SHA256SUMS` | `sha256sum -c` format |
| `iso-layout.txt` | GPT partitions and the El Torito boot entry |
| `proof.txt` | ISO size, hash, prompt times and the QEMU + OVMF result |
| `serial.log`, `serial-clean.log` | COM1 log of the CD-ROM boot |
| `shell.png` | framebuffer screenshot at the shell prompt |
| `usb-serial.log`, `usb-serial-clean.log` | COM1 log of the USB-stick boot |
| `usb-shell.png` | framebuffer screenshot at the USB-stick shell prompt |

The exact size and SHA-256 are recorded in the job summary and `proof.txt`. The
image is mostly a 16 MiB FAT16 EFI boot image; the 63 MiB ESP from the GPT
image and the `AngelData` partition are not copied whole.

The job fails when the serial log does not reach the shell prompt in time. A
failed job uploads whatever it produced, including the serial log, so the
failure can be inspected.
| `iso-layout.txt` | GPT partitions, the `AngelData` label and size, and the El Torito boot entry |
| `proof.txt` | ISO size, hash, boot times and the three QEMU + OVMF results |
| `serial.log`, `serial-clean.log` | COM1 log of the CD-ROM boot |
| `shell.png` | framebuffer screenshot at the CD-ROM shell prompt |
| `usb-serial.log`, `usb-serial-clean.log` | COM1 log of the USB write boot |
| `usb-shell.png` | framebuffer screenshot at the USB write shell prompt |
| `usb-reboot-serial.log`, `usb-reboot-serial-clean.log` | COM1 log of the USB reboot boot |
| `usb-reboot-shell.png` | framebuffer screenshot at the USB reboot shell prompt |

The exact size and SHA-256 are recorded in the job summary and `proof.txt`. The
0.1.0 ISO is 35014656 bytes (33.4 MiB). It contains a 16 MiB FAT16 EFI boot
image, a 17 MiB `AngelData` partition, and the surrounding ISO metadata; the
63 MiB ESP from the GPT image is not copied whole.

The job fails when a boot does not reach the `root@angelos... #` shell prompt
within 90 seconds, when the CD write is not refused as read-only, when the USB
file is missing after the reboot, or when removing the file does not restore
the free blocks. A failed job uploads whatever it produced, including the
serial logs, so the failure can be inspected.

## How the ISO is built

`bash scripts/make-iso.sh` runs `scripts/make-image.sh`, which in turn runs
`scripts/build.sh`. That gives `build/AngelOS-baremetal.img` with a GPT, a
FAT32 EFI System Partition from 1 MiB to 64 MiB (label `ANGELOS`) and an
`AngelData` partition. The ESP contains:

```
/EFI/BOOT/BOOTX64.EFI   UEFI loader
/EFI/BOOT/KERNEL.ELF    kernel
/WALL.BMP               desktop image
```

The script then takes the ESP straight out of that GPT image and checks it:
The script takes the ESP out of that GPT image and checks it:

```
START_SECTOR=2048
ESP_END_MIB=64
ESP_SECTORS=$((ESP_END_MIB * 2048 - START_SECTOR))
dd if=build/AngelOS-baremetal.img of=build/iso/esp.img \
    bs=512 skip="$START_SECTOR" count="$ESP_SECTORS" status=none
fsck.fat -n build/iso/esp.img
```

That is 129024 sectors, 66060288 bytes. It reads the three files out with
`mcopy` and copies the same bytes into a 16 MiB FAT16 image:

```
mcopy -o -i build/iso/esp.img ::/EFI/BOOT/BOOTX64.EFI build/iso/files/BOOTX64.EFI
mcopy -o -i build/iso/esp.img ::/EFI/BOOT/KERNEL.ELF build/iso/files/KERNEL.ELF
mcopy -o -i build/iso/esp.img ::/WALL.BMP build/iso/files/WALL.BMP

truncate -s 16M build/iso/efiboot.img
mkfs.fat -F 16 -n ANGELOS build/iso/efiboot.img
mmd -i build/iso/efiboot.img ::/EFI
mmd -i build/iso/efiboot.img ::/EFI/BOOT
mcopy -i build/iso/efiboot.img build/iso/files/BOOTX64.EFI ::/EFI/BOOT/BOOTX64.EFI
mcopy -i build/iso/efiboot.img build/iso/files/KERNEL.ELF ::/EFI/BOOT/KERNEL.ELF
mcopy -i build/iso/efiboot.img build/iso/files/WALL.BMP ::/WALL.BMP
fsck.fat -n build/iso/efiboot.img
```

An El Torito boot entry stores its load size in a 16-bit count of 512-byte
sectors, so it can describe at most about 32 MiB. With the 63 MiB partition
xorriso writes 0 there and OVMF does not boot it as a CD. The 16 MiB image
holds the same loader, kernel and wallpaper and fits the field.

`xorriso` packs the ISO in one step. The FAT image is appended as a real GPT
EFI System Partition and the El Torito EFI boot entry points at the same
bytes, so there is only one copy of the FAT image in the file:
The `AngelData` partition is built next. `libs/angelfs` has a small host tool
behind the `host-tool` Cargo feature; it writes an empty AngelFS v2 volume
(the root inode only) into `build/iso/angeldata.img`:

```
cargo build --release --quiet --target x86_64-unknown-linux-gnu \
    -p angelfs --bin angelfs-format --features host-tool
target/x86_64-unknown-linux-gnu/release/angelfs-format \
    build/iso/angeldata.img 4096 2048
```

The image is 17 MiB (34816 512-byte sectors). The first 1 MiB (2048 sectors)
stays reserved for the legacy `ANGELDIR`, `ANGELUSR` and `ANGELFIL` store; the
next 16 MiB is 4096 AngelFS blocks of 4 KiB, so the kernel's `fs_mount` probe
finds a valid volume and an empty root on first boot. The volume uses the
current AngelFS v2 format (256 KiB files, 620 inodes); the exact geometry is in
[AngelFS](ANGELFS.md).

`xorriso` packs the ISO in one step. The FAT image is appended as partition 2
with the EFI type, the AngelData image as partition 3 with the Linux filesystem
type GUID, and the El Torito EFI boot entry points at partition 2's bytes:

```
xorriso -as mkisofs \
    -V ANGELOS \
    -R -J \
    -append_partition 2 0xef build/iso/efiboot.img \
    -append_partition 3 0fc63daf-8483-4772-8e79-3d69d8477de4 build/iso/angeldata.img \
    -appended_part_as_gpt \
    -e --interval:appended_partition_2:all:: \
    -no-emul-boot \
    -o dist/AngelOS-<version>-x86_64.iso \
    build/iso-root
```

xorriso names appended entries `Appended2` and `Appended3`, and it also adds
small `Gap0` and `Gap1` entries to align the appended data. The kernel looks
for the fixed GPT name `AngelData`, so `make-iso.sh` patches the partition name
in both the primary and backup GPT tables to UTF-16LE `AngelData` and
recomputes the partition-entry array and header CRC-32 values. The script then
checks `dist/iso-layout.txt` for the `AngelData` entry and its 34816-sector
(17.0 MiB) size, and appends a short summary:

```
== AngelData partition ==
label      AngelData
type       Linux filesystem
start_lba  32908
sectors    34816
size       17.0 MiB (34816 sectors x 512 bytes)
```

A CD-ROM drive reads the El Torito entry. A USB stick written with `dd` is
seen as a disk, and UEFI firmware reads the GPT and finds the EFI System
Partition. The ISO tree itself only contains a short `README.TXT`.

The build needs Rust with the `x86_64-unknown-none` and `x86_64-unknown-uefi`
targets, `gcc`, `g++`, `python3` with Pillow, `parted`, `dosfstools`, `mtools`,
`xorriso` and util-linux `fdisk`. On Ubuntu:

```
sudo apt-get install -y --no-install-recommends \
    python3-pil gcc g++ parted dosfstools mtools xorriso util-linux
```

Then run:

```
bash scripts/make-iso.sh
bash scripts/iso-boot-proof.sh dist/AngelOS-<version>-x86_64.iso
```

The scripts write the ISO and checksums to `dist/` and remove the temporary
FAT image and ISO tree under `build/` when they finish. The checksum files are
written by:
FAT image, AngelData image and ISO tree under `build/` when they finish. The
checksum files are written by:

```
cd dist
sha256sum AngelOS-<version>-x86_64.iso > SHA256SUMS
sha256sum -c SHA256SUMS
sha256sum AngelOS-<version>-x86_64.iso | awk '{print $1}' \
    > AngelOS-<version>-x86_64.iso.sha256
```

The `.sha256` file holds only the digest, like the file from `scripts/release.sh`.
`SHA256SUMS` holds `<digest>  <filename>` and is the file `sha256sum -c` reads.

## Boot proof

`scripts/iso-boot-proof.sh` starts QEMU with OVMF and no hard disk in two
configurations. Each waits up to 90 seconds for the serial marker and the
shell prompt, takes a screenshot with the QEMU monitor, and quits:
## How the kernel handles CD and USB media

The block layer owns two media-specific devices in addition to AHCI ATA disks
and NVMe namespaces:

- `Device::Cd` reads 2048-byte CD sectors through AHCI ATAPI PACKET commands
  with DMA and slices the requested 512-byte sector out of the CD block. Writes
  and cache flushes on this device return `block::Error::ReadOnly`.
- `Device::Usb` talks to one high-speed USB mass storage device on an EHCI
  controller (class 0x0C, subclass 0x03, program interface 0x20). The driver
  resets the controller and port, enumerates the device, speaks the
  bulk-only-transport SCSI subset (`TEST UNIT READY`, `INQUIRY`,
  `READ CAPACITY(10)`, `READ(10)`, `WRITE(10)`, `SYNCHRONIZE CACHE(10)`) and
  moves the data with the EHCI asynchronous schedule. It has bounded waits and
  no interrupts, hubs or multiple LUNs. The xHCI path is not touched.

At boot the kernel chooses the boot device in this order: AHCI ATA disk, USB
stick, ATAPI CD-ROM. `block::boot_read_only()` is true for `Device::Cd`.
`gpt`, `store`, `fs_mount` and the wallpaper loader all read through
`block::boot_device()`.

When the boot device is a CD, `store::save`, `store::save_files` and
`store::save_accounts` refuse writes and record `read-only media (CD-ROM)`;
`fs_mount::flush` is a no-op because nothing was written. The shell's
`mkdir`, `rmdir`, `write` and `rm` commands check the same flag before changing
RAM and print:

```
[vfs] error     write /mnt/cd-probe.txt: read-only media (CD-ROM)
```

The boot log also states the state of the partition layer:

```
[ ahci ] atapi       ATAPI CD-ROM on port 2 | read-only media
[ vfs ] store      AngelData LBA 32908 | generation 1 | read-only media (CD-ROM) | writes refused
```

On a USB stick the same lines report `[ ehci ] ready       USB mass storage`,
`[ vfs ] store      AngelData LBA ... | generation ... | persistent directories: PASS`
and `[ vfs ] angelfs    AngelFS volume present (mount with 'angelfs mount /mnt')`.

## Keeping files on a USB stick

1. Write the ISO to the whole USB stick with `dd` or an image writer, not to a
   partition. See [Write the ISO to a USB stick](#write-the-iso-to-a-usb-stick).
   Secure Boot must be off; the loader is not signed.
2. Boot the machine from the stick. The first boot prints the one-time root
   password setup because no default password ships; set a password and log in
   with `root`. Later boots go straight to `angelos login:`; see
   [Login](LOGIN.md).
3. Mount the preformatted AngelFS volume and save files under its mount point:

   ```
   angelfs mount /mnt
   angelfs info
   write /mnt/notes.txt hello from the stick
   cat /mnt/notes.txt
   angelfs fsck
   ```

   The image already contains an empty root, so `angelfs format` is not needed.
   Running `angelfs format` erases the volume and everything on it.
4. Shut down with `shutdown now` before removing the stick.

Reboot from the same stick, log in, run `angelfs mount /mnt`, and
`cat /mnt/notes.txt` returns the saved text. `rm /mnt/notes.txt` removes the
file and `angelfs info` shows the free blocks restored.

A CD boot has no writable `AngelData`: mounting `/mnt` reads the preformatted
volume, but writing reports `read-only media (CD-ROM)` and does not change the
disc. The legacy store in the first 1 MiB of `AngelData` (persistent
directories, user accounts and the `ANGELFIL` table) is writable on the USB
stick and keeps the root password and account changes across reboots.

The `AngelData` partition is 17 MiB (16 MiB AngelFS volume). Space on a larger
stick beyond the end of the ISO is not added to the partition.

## Boot proof

`scripts/iso-boot-proof.sh` starts QEMU with OVMF and no hard disk in three
runs. Each run has a deadline, drives the first-boot password setup and the
`root` login over the serial console, waits up to 90 seconds for the prompt
`root@angelos`, takes a 1280x800 screenshot with the QEMU monitor, and prints
`boot_seconds` for the time from QEMU start to the prompt:

1. **cdrom**: boots the ISO with `-cdrom`, mounts `/mnt`, attempts
   `write /mnt/cd-probe.txt should not persist`, and requires the read-only
   refusal plus the read-only store line in the boot log. It then shuts down.
2. **usb-write**: copies the ISO with `dd` to a temporary writable image under
   `build/iso-proof/` (removed when the proof ends), boots that image as a USB
   stick on `ich9-usb-ehci1` with `usb-storage`, mounts `/mnt`, records the
   free blocks, writes `/mnt/iso-persist.txt`, reads it back, records the
   reduced free blocks, and shuts down with `shutdown now`.
3. **usb-verify**: boots the same USB image again, mounts `/mnt`, reads the
   saved file back, removes it with `rm`, and requires `angelfs info` to show
   more free blocks than before the removal (the file's block is free again).
   It then checks that `cat` reports the file as missing and shuts down.

Each run uses the same serial setup as the other boot tests:

```
# CD-ROM path: El Torito EFI boot image
qemu-system-x86_64 \
    -machine q35 -m 2048M -cpu max -smp 1 -vga std -display none \
    -nic none -chardev stdio,id=con \
    -device isa-serial,iobase=0x3f8,irq=4,chardev=con \
    -no-reboot \
    -drive if=pflash,format=raw,readonly=on,file="$OVMF_CODE" \
    -drive if=pflash,format=raw,file="$OVMF_VARS" \
    -cdrom dist/AngelOS-<version>-x86_64.iso \
    -monitor unix:build/iso-proof/monitor.sock,server=on,wait=off

# USB-stick path: the same ISO as a raw USB storage device
# USB-stick path: a writable copy of the ISO as a raw USB storage device
qemu-system-x86_64 \
    -machine q35 -m 2048M -cpu max -smp 1 -vga std -display none \
    -nic none -chardev stdio,id=con \
    -device isa-serial,iobase=0x3f8,irq=4,chardev=con \
    -no-reboot \
    -drive if=pflash,format=raw,readonly=on,file="$OVMF_CODE" \
    -drive if=pflash,format=raw,file="$OVMF_VARS" \
    -drive if=none,id=usbstick,format=raw,readonly=on,file="dist/AngelOS-<version>-x86_64.iso" \
    -device qemu-xhci,id=xhci \
    -device usb-storage,drive=usbstick,bus=xhci.0 \
    -monitor unix:build/iso-proof/monitor.sock,server=on,wait=off
```

The driver uses `-chardev stdio` and points the serial port at COM1, the same
path the existing boot tests use. The kernel opens the Files window before the
shell, so the driver sends one Escape 0.6 seconds after `to shell prompt`
appears, as a person closing the window would. It then waits for the
`root@angelos... #` prompt in the ANSI-stripped serial log, dumps the
framebuffer with the monitor command `screendump build/iso-proof/<mode>.ppm`,
and converts it to PNG with Pillow. A timeout or a missing screenshot fails
the script and the job.
    -drive if=none,id=usbstick,format=raw,file=build/iso-proof/usb.img \
    -device ich9-usb-ehci1,id=ehci \
    -device usb-storage,drive=usbstick,bus=ehci.0,removable=on,bootindex=1 \
    -monitor unix:build/iso-proof/monitor.sock,server=on,wait=off
```

The driver sends Escape shortly after `to shell prompt` appears to close the
Files window, as a person would. It answers the first-boot password screen
with the test value `angelos` on a fresh image and logs in as `root`; on the
second USB boot it goes straight to the login prompt because the accounts were
persisted on `AngelData`. It waits for the ANSI-stripped `root@angelos... #`
serial prompt, dumps the framebuffer with `screendump` and converts the PPM to
PNG with Pillow. A timeout, a missing screenshot, or a missing expected shell
output fails the script and the job. The workflow wraps the proof in an outer
`timeout`, and every QEMU run is killed by the driver at its deadline.

## Verify the download

### Checksum

The checksum confirms that the download matches the artifact. It does not
prove who built it.

Linux:

```
sha256sum -c SHA256SUMS
```

macOS:

```
shasum -a 256 -c SHA256SUMS
```

Windows PowerShell:

```
Get-FileHash -Algorithm SHA256 .\AngelOS-<version>-x86_64.iso
```

Compare the printed value with the `SHA256SUMS` file in the same artifact.
Windows `certutil -hashfile AngelOS-<version>-x86_64.iso SHA256` prints the
same digest.

### Signature

There is no signature to check yet. No release signing key exists in this
repository or in its Actions secrets, and the existing release workflow does
not sign either. The `iso` workflow therefore signs nothing and publishes no
`.asc` file or public key. Do not trust a signature or key from anywhere else.

When a release signing key is configured, the check will use the public key
published next to the ISO and the same armored detached signature as the
releases:

```
gpg --import AngelOS-release-key.asc
gpg --verify AngelOS-<version>-x86_64.iso.asc AngelOS-<version>-x86_64.iso
```

The workflow carries one TODO for that step. Until it is done, verify the
checksum only and remember that the download is unsigned.

## Write the ISO to a USB stick

Writing the ISO with `dd` or an image writer overwrites the whole device, not
just one partition. Check the device name twice. Secure Boot must be off; the
loader is not signed.
loader is not signed. This is the write that makes `AngelData` writable and
keeps files across reboots.

### Linux

```
lsblk
sudo umount /dev/sdX* 2>/dev/null || true
sudo dd if=AngelOS-<version>-x86_64.iso of=/dev/sdX \
    bs=4M status=progress oflag=sync
sync
```

Use the whole device (`/dev/sdX`), not a partition (`/dev/sdX1`). Remove the
stick when `sync` finishes.

### macOS

```
diskutil list
diskutil unmountDisk /dev/diskN
sudo dd if=AngelOS-<version>-x86_64.iso of=/dev/rdiskN bs=4m
sync
diskutil eject /dev/diskN
```

Use the whole disk (`/dev/diskN`), not a partition (`/dev/diskN1`). The raw
device `/dev/rdiskN` is faster than `/dev/diskN` and gives the same bytes.

### Windows

Windows has no built-in `dd`. Use Rufus or Win32DiskImager:

1. Insert the stick and open Rufus. Confirm the device is the stick.
2. Choose `AngelOS-<version>-x86_64.iso` as the boot selection.
3. Select **DD image mode** when Rufus asks, or choose it in the image option.
4. Start the write, confirm the whole device will be overwritten, and wait.
5. Eject the stick through Windows before removing it.

With Win32DiskImager, select the ISO file and the drive letter of the stick,
then choose **Write**. Confirm the overwrite warning. If you have `dd` in WSL
or Git Bash, the Linux command works on the matching `/dev/sdX` or `\\.\X:`
device, but Rufus in DD mode is the simpler path.

## What it does not do yet

- **Not signed and no Secure Boot.** No release key is available to the
  workflow, so there is no `.asc` signature and no public key. The loader and
  kernel are unsigned, so Secure Boot must be disabled in firmware.
- **Not proven on physical firmware.** The boot proof runs under QEMU with
  OVMF. No physical UEFI machine has booted this ISO yet. Real hardware still
  needs a test for GOP modes, memory map layout, the fixed kernel load address
  at `0x0400_0000` and the single `ExitBootServices` attempt; see
  [UEFI boot path](UEFI_BOOT.md).
- **No persistent store.** The ISO contains the ESP files only, not the
  `AngelData` partition. Booting from a CD or from the written ISO reports the
  persistent store as unavailable and runs the shell without it. Use the raw
  GPT image when persistence is needed.
- **x86-64 UEFI only.** There is no 32-bit or ARM build, no BIOS/CSM boot and
  no NVRAM boot entry. The firmware must use the removable-media fallback path
  `\EFI\BOOT\BOOTX64.EFI`.
- **No CD/DVD media test.** The ISO is tested as a QEMU CD-ROM and as a QEMU
  USB storage device. A physical optical disc and a physical USB stick written
  with `dd` are still untested.
- **USB persistence is proven on QEMU EHCI only.** The USB mass storage driver
  is an EHCI root-port driver. Real sticks on EHCI controllers, port reset
  timing, write-cache flush behaviour and machines whose USB ports are xHCI
  only still need a hardware test. The xHCI path was not changed.
- **Optical media is proven as a QEMU ATAPI CD-ROM only.** A physical optical
  disc and the read-only path on real firmware are untested.
- **The AngelData partition is fixed at 17 MiB.** Free space beyond the end of
  the ISO on a larger USB stick is not added to `AngelData`, and the preformatted
  volume uses the AngelFS v2 geometry.
- **x86-64 UEFI only.** There is no 32-bit or ARM build, no BIOS/CSM boot and
  no NVRAM boot entry. The firmware must use the removable-media fallback path
  `\EFI\BOOT\BOOTX64.EFI`.
