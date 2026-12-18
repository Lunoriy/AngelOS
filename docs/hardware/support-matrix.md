# Hardware support matrix

The line numbers are a snapshot of the tree at commit `e091c09`. The USB,
compositor and network rows were updated later, when that code landed.

Status words have one meaning each and are taken from the code, not from the
README:

| Word | Meaning |
| --- | --- |
| `works` | implemented and observed in QEMU/OVMF |
| `partial` | implemented, with a stated limit that the code enforces |
| `untested` | implemented from the specification, never observed |
| `missing` | no code in the tree |

No row is `works` on physical hardware. AngelOS has never booted on a real
machine (`docs/HARDWARE.md`).

## Firmware and platform

| Item | Status | Evidence |
| --- | --- | --- |
| UEFI, x86-64 | `works` | `boot/angel-boot/src/main.rs` loads `KERNEL.ELF` and hands off; observed under OVMF |
| BIOS / CSM | `missing` | no 16-bit path, no E820, no VGA text; artifacts are PE32+ only (`boot/angel-boot/Cargo.toml`) |
| Security: Secure Boot | `missing` | unsigned loader; `SECURITY.md` |
| UEFI installer | `works` | `boot/angel-installer/src/main.rs` writes GPT plus payload over block I/O |
| ACPI: RSDP, MADT, MCFG, FADT, HPET | `works` | `kernel/src/acpi.rs` |
| ACPI: DSDT/SSDT, SCI handler | `missing` | `docs/HARDWARE.md`, "Deliberately left out" |
| S5 power off | `partial` | `kernel/src/power.rs` writes `SLP_TYP` 5 into PM1a/PM1b from the FADT, bounded wait, then a triple fault; the real `_S5` value is not parsed (`docs/HARDWARE.md`) |
| Reboot | `works` | ACPI reset register through 0xCF9 in QEMU, keyboard controller `0xFE` as the fallback (`kernel/src/power.rs`) |
| ACPI power button | `partial` | status readable, nothing consumes the event (`docs/HARDWARE.md`) |

## Input and display

| Item | Status | Evidence |
| --- | --- | --- |
| COM1 serial console | `works` | `kernel/src/serial.rs`; first call in both entry paths |
| PS/2 keyboard | `partial` | polled, no IRQ; US and German layouts with AltGr and a runtime switch (`kernel/src/input.rs`, `kernel/src/keymap.rs`) |
| PS/2 mouse | `partial` | polled auxiliary-port mouse for the Files window; compositor cursor uses USB HID (`kernel/src/input.rs`) |
| USB host controller | `partial` | xHCI reset, command and event rings, root ports, up to four tracked devices (`kernel/src/xhci.rs`, `kernel/src/xhci/`); observed in QEMU for keyboard and mouse, storage/hot-plug host-tested only |
| USB HID | `partial` | HID boot keyboard and mouse on root ports (`kernel/src/xhci_core.rs`); observed in QEMU with `qemu-xhci` |
| VGA text mode | `missing` | not used on the UEFI path (`docs/UEFI_BOOT.md`) |
| GOP framebuffer | `works` | `kernel/src/splash.rs:270`; RGB, BGR, bitmask |
| 24 bpp / palette modes | `missing` | only the three formats above, else no framebuffer (`kernel/src/splash.rs:523`) |
| Display hotplug / mode change | `partial` | independent native outputs and mode changes on bochs/virtio-gpu in QEMU; no physical connector hotplug or EDID handling |
| GPU driver, compositor | `partial` | compositor starts at boot with surfaces, alpha, damage, blur, tiling WM, floating windows, VirGL/virtio-gpu scanout and software fallback; QEMU only, no physical GPU |

## Storage

| Item | Status | Evidence |
| --- | --- | --- |
| PCI / PCIe enumeration | `works` | ECAM from MCFG, 0xCF8/0xCFC fallback (`kernel/src/pci.rs`) |
| AHCI (SATA) | `works` | port reset, READ/WRITE DMA EXT, FLUSH CACHE EXT, one to eight sectors per command, PRDTL from the plan (`kernel/src/ahci.rs`); a bad length is refused and counted (`kernel/src/ahci.rs:323`) |
| AHCI descriptor plan | `partial` | pure arithmetic in `kernel/src/ahci_prdt.rs`, checked on the host by `tests/ahci_prdt.rs`; the QEMU half (`scripts/test-storage.sh:135`) has no recorded run for this commit |
| NVMe | `works` | reset, admin queue, one I/O queue, read/write/flush (`kernel/src/nvme.rs`); a command that would leave the DMA page is refused and counted (`kernel/src/nvme.rs:411`) |
| PATA / IDE | `missing` | no code anywhere in `kernel/src` |
| USB mass storage | `partial` | read-only bulk-only transport on up to two root-port sticks, GPT/FAT32 mounted at `/usb`, hot-plug; host tests only, no controller run |
| 4K-native drives | `missing` | block layer refuses an NVMe LBA size other than 512 (`kernel/src/block.rs:110`) |
| AHCI on NVMe-only machine | `partial` | only AHCI carries the store, so an NVMe-only box has no persistent store |
| GPT read | `works` | header and entry CRC checked (`kernel/src/gpt.rs`) |
| GPT write | `partial` | only the installer writes a table; the kernel parses read-only |
| MBR-only disks | `missing` | protective MBR only (`kernel/src/gpt.rs`) |

## Interrupts, time, CPUs

| Item | Status | Evidence |
| --- | --- | --- |
| Own IDT, 32 exception gates | `works` | `kernel/src/interrupts.rs:758` |
| Legacy 8259 PIC + 8254 PIT | `works` | bootstrap and fallback clock (`kernel/src/interrupts.rs:823`) |
| LAPIC timer | `works` | calibrated against the TSC (`kernel/src/apic.rs`) |
| IOAPIC routing | `works` | `kernel/src/apic.rs`; 159 vectors reserved (`kernel/src/irq.rs:508`) |
| MSI / MSI-X | `missing` | capability recorded, nothing enabled (`docs/HARDWARE.md`) |
| HPET | `partial` | diagnostic timebase only, not the clock source (`docs/HARDWARE.md`) |
| NMI | `untested` | IST slot exists, no delivery observed (`docs/HARDWARE.md`) |
| SMP bring-up | `works` | INIT-SIPI-SIPI trampoline, per-CPU state, IPIs (`kernel/src/smp.rs`) |
| SMP beyond QEMU | `untested` | never run on a board with real APs |
| More than 64 CPUs | `missing` | `MAX_CPUS` is 64, a fixed table (`kernel/src/acpi.rs:27`) |

## Networking

| Item | Status | Evidence |
| --- | --- | --- |
| e1000 (82540EM/82544GC/82545EM) | `works` | bring-up, rings and MAC in `kernel/src/net/e1000.rs` + `e1000_ring.rs`; DHCP lease and 3/3 ping replies in `scripts/test-net.sh` and `scripts/test-net-drivers.sh`; QEMU only |
| e1000e (82574L and ICH/PCH/I217/I218/I219 IDs) | `partial` | shared e1000 register path with RAH.AV/EEPROM MAC read, legacy RCTL and 1.5 s link wait (`kernel/src/net/e1000_ring.rs`, `nic.rs`); QEMU 82574L (`8086:10d3`) binds, gets DHCP and 3/3 ping replies; other IDs and real I219 PHY setup untested |
| r8169 (RTL8168/8111, 810x, 8125) | `untested` | `kernel/src/net/r8169.rs` + `r8169_core.rs` from r8169 register definitions; host fake-register-bus tests in `tests/net_drivers.rs`; no QEMU model and no real card run |
| virtio-net | `missing` | no driver |
| Ethernet, ARP, IPv4, ICMP, UDP, DHCP, DNS | `works` | `kernel/src/net/`; 66-check parser suite, DHCP lease, DNS lookup and ping replies in QEMU (`docs/NETWORK.md`); no hardware run |
| TCP, sockets, IPv6 | `partial` | kernel `socket.rs` receives TCP segments and the browser has a minimal TCP/TLS client through the same driver layer; no general TCP socket API or IPv6 |
| Bluetooth HCI (H4 over COM2) | `partial` | real framing to a host test double, no radio (`kernel/src/bluetooth.rs:1`) |

## How to read this table

- `works` means "observed in QEMU with OVMF", nothing more. The scripts boot
  `q35` with `-cpu max` (`scripts/run.sh:14`).
- A `partial` row names the limit. The limit is a constant or a branch in the
  code, not a note in a TODO.
- An `untested` row is code written from a specification with no run behind it.
  It is a bug report waiting to happen, not a feature.
- `docs/HARDWARE.md` holds the long form of these rows, with the run table and
  the list of what has never executed.

## Limits

- No physical hardware row is `works`. Every positive row is an emulator
  observation, and emulator firmware is more forgiving than a real board.
- The matrix says nothing about performance. A `works` row can still be slow.
- `-cpu max` exposes SMEP, SMAP and invariant TSC. A CPU without them takes a
  different path at boot, and that path has not been measured.
- No row is covered by a test that runs on hardware, because no such test exists.
- The two AHCI rows describe the driver after the PRDT rewrite. The last
  recorded QEMU runs predate it, so the `works` word rests on the test the
  scripts define (`scripts/test-storage.sh`), not on a run quoted here.
- The USB rows are `untested` on purpose: the code exists and has host tests,
  but no boot has used a controller. The network rows rest on the QEMU run that
  `docs/NETWORK.md` records.

## See also

- [Boot](../guides/boot.md) — how to put this on a stick.
- [Interrupts](../architecture/interrupts.md) — the timer and vector tables.
- [Storage](../architecture/storage.md) — AHCI, NVMe, GPT.
- [Graphics](../architecture/graphics.md) — framebuffer and input.
- [Network](../architecture/net.md) — the driver, the protocols and the gaps.
- [Performance baseline](../performance/baseline.md)
- [Documentation index](../README.md)
