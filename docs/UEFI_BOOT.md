# UEFI boot path

This document describes the UEFI boot path of AngelOS! and the artifacts built
from it. The target is firmware on real x86-64 machines. QEMU with OVMF is the
test bed, not the target.

## Status

- Loader, disk image and ISO build from one script and start under OVMF.
- The kernel takes the framebuffer, the ACPI root and the memory map from the
  loader. No BIOS interrupt, VGA text mode or E820 call is used.
- No physical machine has run this path yet. See "What is not proven" at the
  end.

## Boot flow

```
platform firmware
  -> \EFI\BOOT\BOOTX64.EFI          (UEFI application, PE/COFF, x86_64)
     1. read \EFI\BOOT\KERNEL.ELF from its own volume
     2. copy every PT_LOAD segment to physical 0x0400_0000
     3. read the GOP framebuffer geometry
     4. read the ACPI RSDP from the configuration table
     5. copy the firmware memory map into loader memory
     6. seal BootInfo (magic, version, size, checksum)
     7. ExitBootServices with the memory-map key
     8. jump to the ELF entry with RDI = BootInfo
  -> kernel _start(BootInfo *)
     validate -> adopt map -> own page tables -> framebuffer console -> shell
```

The loader is a separate binary (`boot/angel-boot`,
target `x86_64-unknown-uefi`). The kernel is a separate ELF
(`kernel`, target `x86_64-unknown-none`) linked at `0x0400_0000`. The loader
does not embed the kernel: it reads the file from the same FAT volume that
holds `BOOTX64.EFI`. This keeps the kernel out of PE/COFF and out of the
firmware address space.

`efi_main` in the kernel still exists behind `cfg(target_os = "uefi")` for
diagnosis. It is not part of any artifact built here, and it is not the tested
path. Nothing that worked before is removed: `scripts/build.sh`,
`scripts/make-image.sh` and `scripts/run.sh` keep their behaviour.

### Firmware phase (loader)

| Step | Action | Failure mode |
| --- | --- | --- |
| 1 | `LocateProtocol` for the Loaded Image protocol, then the Simple File System protocol on the boot device | stop with a serial message |
| 2 | open and read `/EFI/BOOT/KERNEL.ELF` with `EFI_FILE_INFO` size | stop if missing, empty or above 64 MiB |
| 3 | validate `ET_EXEC`, `EM_X86_64`, `PT_LOAD` bounds, and that the first segment starts at `0x0400_0000` | stop on any mismatch |
| 4 | `AllocatePages(AllocateAddress)` at `0x0400_0000` for the whole image | stop if the address is taken |
| 5 | copy segments, zero the difference between file size and memory size | - |
| 6 | `LocateProtocol` for GOP; take resolution, stride, pixel format, base and size from the active mode | continue with no framebuffer if GOP is absent |
| 7 | scan the configuration table for the ACPI 2.0 or 1.0 RSDP GUID | continue with `rsdp = 0` |
| 8 | `GetMemoryMap` into a static loader buffer | stop on error |
| 9 | build and seal `BootInfo`, copy it to a static so it survives the handoff | - |
| 10 | `ExitBootServices(image, key)` with the key from step 8 | stop with a serial message on any status |
| 11 | `mov rdi, BootInfo; jmp entry` | - |

After step 10 no firmware service is called. The loader prints to COM1 with
port I/O only, which stays valid after the handoff.

### Kernel phase

`_start` copies `BootInfo` into kernel storage, checks magic, version, size,
checksum, kernel entry range, framebuffer range, RSDP alignment and map
metadata. It then rebuilds its memory map from the loader copy with UEFI
descriptor types (no E820), builds its own page tables, maps the framebuffer
read/write and draws the console with its own font. The console is a
framebuffer renderer; VGA text mode is not used anywhere on this path.

## Handoff structure

Both sides compile `libs/angel-bootinfo`. The structure is `repr(C)`, version
3, 168 bytes on x86-64. Offsets are bytes from the start of the structure.

| Offset | Size | Field | Meaning |
| --- | --- | --- | --- |
| 0 | 8 | `magic` | `0x414E47454C424F4F` ("ANGELBOO") |
| 8 | 4 | `version` | 3 |
| 12 | 4 | `size` | `size_of::<BootInfo>()`, 168 |
| 16 | 56 | `framebuffer` | `Screen`, see below |
| 72 | 8 | `rsdp` | physical RSDP address, 0 when the firmware table has none |
| 80 | 8 | `memory_map_addr` | physical address of the loader copy of the UEFI map |
| 88 | 8 | `memory_map_bytes` | length of that copy |
| 96 | 8 | `memory_map_key` | map key of the last `GetMemoryMap` |
| 104 | 8 | `descriptor_size` | size of one UEFI descriptor (48 or 40 depending on firmware) |
| 112 | 4 | `regions` | descriptors with a non-zero page count |
| 116 | 4 | `descriptors` | total descriptors in the copy |
| 120 | 8 | `usable_bytes` | sum of `EfiConventionalMemory` bytes |
| 128 | 8 | `kernel_base` | physical load base, `0x0400_0000` |
| 136 | 8 | `kernel_size` | bytes covered by the loaded segments |
| 144 | 8 | `kernel_entry` | ELF `e_entry`, the address the loader jumps to |
| 152 | 4 | `boot_medium` | 0 unknown, 1 disk, 2 CD-ROM, 3 USB |
| 160 | 8 | `checksum` | over the scalar fields, padding excluded |

`Screen` (offset 16, 56 bytes):

| Offset | Size | Field | Meaning |
| --- | --- | --- | --- |
| 16 | 1 | `valid` | geometry usable |
| 24 | 8 | `base` | physical framebuffer base |
| 32 | 4 | `width` | pixels per line |
| 36 | 4 | `height` | lines |
| 40 | 4 | `stride` | pixels per line in memory, `>= width` |
| 44 | 4 | `format` | 0 = RGB, 1 = BGR, 2 = bitmask |
| 48 | 12 | `mask` | red, green, blue masks when `format = 2` |
| 64 | 8 | `bytes` | size of the mapped surface |

`memory_map_key` is informational: the map is already released by the time the
kernel validates it. The kernel reads descriptors from `memory_map_addr`, so
that buffer must stay mapped. The loader allocates it as `EfiLoaderData`, and
the kernel does not reuse that memory for its frame bitmap.

## Build

Requirements: `rustup` with the `x86_64-unknown-uefi` and
`x86_64-unknown-none` targets, plus `parted`, `dosfstools`, `mtools` and
`xorriso` for the image and the ISO.

```
rustup target add x86_64-unknown-uefi x86_64-unknown-none
scripts/build-uefi.sh
```

Output, with the version read from `kernel/src/main.rs`:

```
build/artifacts/AngelOS-0.1.0-BOOTX64.EFI        loader, PE/COFF
build/artifacts/AngelOS-0.1.0-x86_64-uefi.img    GPT disk image, FAT32 ESP
build/artifacts/AngelOS-0.1.0-x86_64-uefi.iso    El Torito EFI ISO
```

Notes:

- The disk image is 96 MiB by default. `ANGEL_IMAGE_MB=256` changes the size.
  Partition 1 is the ESP (FAT32, 1 MiB to 64 MiB, type `EFI System`), partition
  2 is `AngelData` and holds the kernel's persistent metadata.
- The ISO holds a 16 MiB FAT16 boot image at `EFI/BOOT/EFIBOOT.IMG` with
  `BOOTX64.EFI` and `KERNEL.ELF`. The loader resolves `KERNEL.ELF` on the
  volume it was started from, so both files must be in the same FAT image.
- Every artifact name carries the version, and the script prints size and
  SHA-256 for each one.
- `scripts/build.sh` still builds the kernel, the loader, the installer and
  `build/esp`. The new script only adds layout and packaging.

## Put it on a USB stick

The disk image is a complete GPT disk. Secure Boot must be off: there is no
signature.

```
lsblk                                   # find the stick, for example /dev/sdX
sudo umount /dev/sdX* 2>/dev/null
sudo dd if=build/artifacts/AngelOS-0.1.0-x86_64-uefi.img of=/dev/sdX \
        bs=4M status=progress oflag=sync
sync
```

This overwrites the whole stick. The image is 96 MiB, so the rest of the stick
stays unused.

Alternative, when the stick already has an ESP and must keep it:

```
sudo mount /dev/sdX1 /mnt
sudo mkdir -p /mnt/EFI/BOOT
sudo cp build/artifacts/AngelOS-0.1.0-BOOTX64.EFI /mnt/EFI/BOOT/BOOTX64.EFI
sudo cp build/esp/EFI/BOOT/KERNEL.ELF /mnt/EFI/BOOT/KERNEL.ELF
sync
```

There is no NVRAM boot entry and no signed binary. The firmware fallback path
`\EFI\BOOT\BOOTX64.EFI` is the only entry point, so the machine must boot
removable media or that path must be selected in the firmware menu.

For the ISO: write it with `dd` to a stick, or use it as a virtual CD. A CD or
DVD written from the ISO has no `AngelData` partition, so the persistent store
is reported as unavailable and the shell runs without it.

## Test with QEMU and OVMF

```
scripts/fetch-emulator.py           # root-less QEMU + OVMF into ~/.angel-tools
. $HOME/.angel-tools/env.sh
qemu-system-x86_64 \
    -machine q35 -m 512 -cpu max -smp 2 -display none \
    -serial stdio -no-reboot \
    -drive if=pflash,format=raw,readonly=on,file="$ANGEL_OVMF_DIR/OVMF_CODE.fd" \
    -drive if=pflash,format=raw,file=build/OVMF_VARS.fd \
    -drive format=raw,file=build/artifacts/AngelOS-0.1.0-x86_64-uefi.img
```

Copy `OVMF_VARS.fd` first: OVMF writes to it.

Observed on 13 December 2026 with OVMF from Debian bookworm, q35, 512 MiB, 2
CPUs, serial console:

```
AngelOS! UEFI loader
[loader] framebuffer 1280x800 stride 1280 base 0xc0000000
[loader] rsdp       0x1fb7e000
[loader] file       KERNEL.ELF (753992 bytes)
[loader] kernel     12189 KiB at 0x4000000, entry 0x4000000
[loader] handoff    ExitBootServices
[loader] bootinfo   v3 168 bytes, 125 regions, 125 descriptors, 455 MiB usable
[loader] jump       bootinfo 0x1e047000, magic 0x414e47454c424f4f, size 168
[ core ] loader       UEFI loader released firmware; kernel entry reached
[ mem  ] bootinfo     memory map re-parsed from handoff | 125 regions / 125 descriptors
[ gop  ] runtime      framebuffer mapped for live console: yes
[ boot ] ready        310 ms to shell prompt | profile ANGEL MAX PERFORMANCE
```

From the disk image the kernel also reads the GPT and finds the persistent
store:

```
[ gpt ] partition 0  2048-131071 | EFI system | name 'ESP'
[ gpt ] partition 1  131072-186367 | Linux filesystem | name 'AngelData'
[ vfs ] store      AngelData LBA 131072 | generation 1 | persistent directories: PASS
```

From the ISO (`-cdrom ...iso`) the same loader lines appear and the kernel
reaches the shell; AHCI reports no disk, which is correct for a machine with
only a CD drive.

Addresses, region counts and the checksum change per run. The test checks the
loader path and the kernel state, not fixed numbers.

## What is not proven

- **No physical hardware.** Everything above ran under OVMF in QEMU. Real
  firmware differs in GOP modes, map layout, memory above 4 GiB, and timing.
- **Fixed load address.** The kernel is linked at `0x0400_0000` and the loader
  demands exactly that address with `AllocateAddress`. If a real firmware
  places a reserved region or an ACPI buffer there, the loader stops with
  `AllocateAddress for kernel failed`. It does not relocate.
- **Secure Boot.** The loader is not signed. The path only works with Secure
  Boot disabled or with the binary added to the firmware's own database.
- **No NVRAM entry.** Nothing calls `SetVariable` to create a boot entry. The
  machine must use removable-media fallback or a manually added entry.
- **Framebuffer assumptions.** The console assumes a linear framebuffer with
  32 bits per pixel and the formats the loader accepts. A firmware that only
  offers 24-bit or palette modes is not handled; the loader reports no
  framebuffer and the kernel then uses serial only.
- **ACPI.** Only the RSDP pointer is handed over. Table parsing after the
  handoff is the existing kernel code and is not changed here.
- **32-bit firmware and ARM.** Not supported. The artifacts are x86-64 only.
- **ISO persistence.** A CD or DVD image has no writable store.
- **One `ExitBootServices` attempt.** The loader reads the map and calls
  `ExitBootServices` once, with no allocation in between. If real firmware
  allocates in that window, the call fails with `EFI_INVALID_PARAMETER` and the
  loader stops. A retry loop that rebuilds the map and `BootInfo` is the next
  step and is not implemented yet.
- **Long-run stability.** Every test ran for about 25 seconds. No soak test
  was done, and no test tried suspend/resume or a firmware update.
