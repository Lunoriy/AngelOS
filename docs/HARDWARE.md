# Hardware bring-up: what runs, and what is unproven

This page covers PC bring-up for the CPU, bus, graphics and storage.
It does not repeat the feature table in `docs/HARDWARE_SUPPORT.md`; it says what
was implemented, where it was observed to run, and what has never run on a real
machine.

The short version: **AngelOS has never booted on physical hardware.** Every run
below happened in QEMU with OVMF. Code that has no QEMU path at all is marked as
unproven, not as working.

## Status key

| Mark | Meaning |
| --- | --- |
| `QEMU` | Implemented and observed in QEMU/OVMF. |
| `BUILD` | Implemented and compiles; no run was observed. |
| `UNPROVEN` | Implemented from the specification; never executed anywhere. |

## 1. Early serial output and the debug log

| Item | Status | Notes |
| --- | --- | --- |
| COM1 (16550) programming | `QEMU` | 115200 8N1, FIFO on, interrupts off, DTR+RTS raised. |
| UART presence probe | `QEMU` | Scratch register (offset 7) probed with two patterns; reports `present=yes` in every run. The "no UART" branch itself never ran, because every test machine had COM1. |
| Bounded transmit wait | `QEMU` | A missing or stuck UART cannot hang the kernel; the wait is bounded and the byte is dropped. |
| Debug log (`kernel/src/dlog.rs`) | `QEMU` | Four levels (error, warn, info, debug), tag prefix `[ tag ]`, runtime sink selection for serial and screen, no allocation and no locks. |
| Serial output before anything else | `QEMU` | `serial::init()` is the first call in both entry paths. |

`kprint!`/`kprintln!` keep working and use the same two sinks. The debug log adds
filtering and a uniform prefix; it does not replace them.

## 2. ACPI

| Item | Status | Notes |
| --- | --- | --- |
| RSDP from the boot handoff | `QEMU` | The loader passes the pointer captured from the UEFI configuration table. |
| RSDP from the EBDA | `BUILD` | Pointer at 0x40E, first KiB scanned in 16-byte steps; only used when the handoff pointer is missing or invalid. |
| RSDP from the firmware area | `BUILD` | 0xE0000-0xFFFFF scanned in 16-byte steps with signature and checksum checks. |
| RSDP from `\EFI` | not implemented | Reading a file from the ESP needs the file protocols. The loader owns that path; this kernel accepts the resulting pointer through the handoff. |
| RSDT/XSDT walk, table checksums | `QEMU` | A table that fails its checksum is skipped and counted, never parsed. |
| MADT (CPUs, LAPIC, IOAPIC, ISA overrides) | `QEMU` | 32-bit and x2APIC entries, LAPIC address override, interrupt source overrides. |
| MCFG (ECAM) | `QEMU` | First allocation entry: base, segment, bus range. |
| HPET | `QEMU` | Base from the table GAS, period/timers read back from MMIO. |
| FADT: PM timer, SCI, PM1 event/control blocks | `QEMU` | Bounds checked against the table length. |
| FADT: reset register | `QEMU` | ACPI 2.0 GAS at offset 116 plus reset value at 128. QEMU/OVMF advertises the 0xCF9 I/O reset register; `reboot` reset the machine and no fallback step was reached. |
| FADT: power button | `QEMU` (read only) | `power_button_pending()` reads PWRBTN_STS (bit 8 of PM1a status) without clearing it; it reported `idle` on every boot. A real button press was not simulated, and no SCI handler consumes the event yet. |
| S5 power off | `QEMU` | `acpi::power_off()` writes SLP_TYP from the DSDT `_S5` object, which is not parsed, so two candidates are tried: 5 (usual ACPI) then 0 (QEMU/older chipsets). In QEMU the first write was ignored and the second powered the machine off; other PM1_CNT bits are preserved. The function is not yet called by the shipped shell `poweroff` command, which still halts. |

## 3. Interrupts, clock and NMI

| Item | Status | Notes |
| --- | --- | --- |
| Own IDT, exception gates | `QEMU` | 32 exception gates; faults report and halt (no fault recovery by design). |
| Legacy 8259 PIC + 8254 PIT | `QEMU` | Bootstrap and fallback clock source. |
| LAPIC timer calibration | `QEMU` | One-shot down-count measured against the TSC, which is itself calibrated against the PIT. |
| LAPIC timer rate check | `QEMU` | The timer only becomes the clock source after real deliveries inside +/-10 % of the requested rate. Otherwise the PIT stays active. |
| HPET as a second timebase | `QEMU` | One-shot diagnostics report the HPET delta next to the TSC delta. The HPET is not yet the primary calibration source; a TSC/HPET cross-check on hardware is open. |
| IOAPIC redirection | `QEMU` | Every entry masked at boot and read back; ISA IRQ0 routed through its MADT GSI as a bounded test, then masked again. |
| NMI gate | `BUILD` | Vector 2 has its own stub: `lock inc` on a counter and `iretq`. No lock, no log, no allocation, no EOI. Never triggered in a run, so the path is unproven in practice. |
| `legacy-pic` build flag | `QEMU` | `cargo build -p angelos-kernel --features legacy-pic` keeps the PIC/PIT clock source and leaves the LAPIC timer and the IOAPIC untouched; the boot log says so. The flag is read in `main.rs`, so the LAPIC code itself is unchanged. |

## 4. PCI / PCIe enumeration

| Item | Status | Notes |
| --- | --- | --- |
| ECAM enumeration from MCFG | `QEMU` | One uncached 4 KiB page mapped per function. |
| Legacy 0xCF8/0xCFC enumeration | `QEMU` | Used when MCFG is absent or ACPI failed. Observed on `-machine pc`, where the firmware exposes no MCFG: 6 devices and 11 functions found, 0 ECAM pages. |
| Header fields | `QEMU` | Bus/device/function, vendor, device, class/subclass/prog-if, header type, subsystem IDs, BARs (32- and 64-bit), interrupt line and pin, MSI/MSI-X/PCIe capability flags. |
| Writes to configuration space | none | Enumeration is read-only. No BAR is programmed and no device is enabled. |

## 5. Storage

| Item | Status | Notes |
| --- | --- | --- |
| AHCI controller bring-up | `QEMU` | BAR5, version, implemented ports, port reset and detection. |
| AHCI read path | `QEMU` | READ DMA EXT through a command list, command table and PRDT in DMA memory; `PRDBC` and payload are checked. |
| AHCI write path and flush | `QEMU` | WRITE DMA EXT and FLUSH CACHE EXT, used by the persistent store. |
| NVMe controller bring-up | `QEMU` | PCI function, BAR0 mapping, controller reset and enable. |
| NVMe admin queue | `QEMU` | Admin submission/completion queues, Identify Controller and Identify Namespace. |
| NVMe one read | `QEMU` | LBA 0 read through the I/O queue, 512-byte LBA assumed. |
| Block-device interface | `QEMU` | `kernel/src/block.rs`: one explicit request at a time, typed errors, 512-byte sectors, bounded write-through cache. AHCI and NVMe are behind the same interface. |
| AngelFS on top of a real disk | partial | The store uses the block layer for its metadata areas; it is not a full filesystem mount. |

## 6. What was actually run

Every run below used QEMU 7.2 with OVMF, the `q35` machine unless stated, a
28-second cap, `-display none` and the serial line as the only console.

| Run | Command line (short) | Observed |
| --- | --- | --- |
| Base boot | `q35`, 4 vCPU, 512 MiB | `[ uart ] present=yes`; RSDP via boot handoff; `[ acpi ] reset reg 0xcf9 (space 1, width 8)`; ECAM with 8199 config pages; AHCI sector 0 read; NMI gate armed, 0 NMIs; LAPIC timer measured 250 Hz. |
| NVMe attached | base plus `-device nvme` with a 16 MiB image | `[ nvme ]` controller, 32768 x 512 B namespace, LBA 0 read of 512 bytes. |
| Legacy PCI | `-machine pc`, 2 vCPU, no MCFG | `[ pci ] legacy ... 6 devices, 11 functions` through 0xCF8/0xCFC. |
| Power off | base, `poweroff` typed at the shell with a temporary local hook from the shell to `acpi::power_off()` | QEMU exited by itself after the second SLP_TYP write; no shell message, which is what a real power-off looks like. The hook is not part of the committed tree. |
| Reboot | base, `reboot` typed at the shell | Machine reset through the ACPI reset register; QEMU exited because of `-no-reboot`. |

Not exercised in any run: NMI delivery, a board without COM1, the EBDA and
firmware-area RSDP scans, the memory-space reset register, and any physical
device.

## 7. What has never run on real hardware

Everything in the list below is written from the specification. No physical
board was available, so none of it has been observed:

- boot on any real UEFI board (the loader path, the memory map, the handoff);
- the UART presence probe returning "absent" (every test machine had COM1);
- the EBDA and firmware-area RSDP scans (the handoff pointer was always valid);
- the ACPI reset register, the S5 power-off request and the power-button read;
- the legacy 0xCF8/0xCFC enumeration path;
- NMI delivery;
- AHCI and NVMe on real controllers with real firmware quirks, hotplug or
  timeouts;
- any SMP behaviour on hardware with more than the emulated CPUs.

## 8. Deliberately left out

- Parsing the DSDT/SSDT, and therefore a correct SLP_TYP for S5 and general
  power management.
- An SCI handler: power-button events are readable but not consumed.
- MSI/MSI-X programming; the capabilities are recorded, nothing is enabled.
- BAR sizing and programming; enumeration stays read-only.
- AHCI command queueing, error recovery and port multipliers.
- NVMe multiple I/O queues, interrupts (MSI/MSI-X), admin abort and reset
  recovery.
- The `\EFI` RSDP file: it belongs to the loader, which another change owns.
- SMP bring-up changes; the existing trampoline path is untouched here.
- The two-line shell wiring for S5: `shell.rs` still halts on `poweroff`. The
  function is implemented, tested and documented, but the command that would use
  it was left alone to keep this change out of a 2600-line file.

## 7. GPU scanout

The `gpu` command lists PCI display controllers by vendor and device ID. In
QEMU, PCI device `1af4:1050` uses the modern virtio PCI transport with either
ECAM or the legacy PCI configuration ports. The driver reads the display
mode, attaches guest memory to a 2D resource, and transfers and flushes
changed regions to the host scanout. Systems without a usable virtio GPU keep
the UEFI framebuffer path.

The baseline virtio-gpu 2D commands handle scanout and framebuffer transfers.
The compositor still draws and blends on the CPU. Intel, AMD and NVIDIA
controllers are listed by PCI ID and keep the firmware display path.

To reproduce the [1280×800 desktop capture](images/latest/gpu-virtio-desktop.png)
with QEMU and OVMF, build the system and run the probe.

```sh
bash scripts/build.sh
source scripts/emulator-env.sh
python3 scripts/test-virtio-gpu.py
```

The probe writes a screenshot and serial log under `build/`. The checked-in
[serial capture](images/gpu-virtio-serial.log) shows resource setup at boot and
an active scanout after login. Pass
`--fallback` to run the same probe with standard VGA and firmware scanout,
or `--machine pc` to exercise the legacy PCI configuration ports.

For the 1920×1080 VirGL compositor path, pass the mode and the clear flag:

```sh
python3 scripts/test-virtio-gpu.py --virgl --width 1920 --height 1080 \
    --clear-shot --screenshot docs/images/latest/gpu-virgl-1920x1080.png
```

The [1920×1080 desktop capture](images/latest/gpu-virgl-1920x1080.png) shows
the tiled shell at that mode.
