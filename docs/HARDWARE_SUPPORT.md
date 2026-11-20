# AngelOS! — Hardware-Unterstützung

## Unterstützungsstufen

Eine Aussage wie „unterstützt" ist ohne Stufe wertlos. AngelOS! verwendet sechs
Stufen:

| Stufe | Bedeutung |
| --- | --- |
| 0 — nicht vorhanden | keine Erkennung, kein Treiber |
| 1 — erkannt | Gerät/CPU wird identifiziert, aber nicht initialisiert |
| 2 — initialisiert | Gerät ist in einem definierten Zustand, aber ohne nutzbaren Treiber |
| 3 — Treiber arbeitet | Grundfunktion (z. B. Block lesen) funktioniert |
| 4 — Basisfunktion | die für den Alltag nötige Funktion ist vollständig und getestet |
| 5 — vollständig | alle dokumentierten Fähigkeiten, inkl. Fehler-/Lastfälle |
| 6 — optimiert | gemessen optimiert (Interrupts, Queues, Offloads) |

## Aktueller Stand (AngelOS! 0.1.0)

| Hardware | Stufe | Anmerkung |
| --- | --- | --- |
| x86-64 CPU (Intel/AMD), BSP | 2 | CPUID, GDT/TSS/IDT, LAPIC/IOAPIC, LAPIC-Timer; BSP plus APs |
| x86-64 APs (weitere Kerne) | 3 | INIT/SIPI, Long Mode, Per-CPU/GS, Scheduler und User-Prozess auf AP 1; QEMU/OVMF mit 2/4 vCPUs |
| Legacy-PIC/PIT | 2 | Bootstrap und Fallback; LAPIC-Timer ist die aktive Quelle |
| LAPIC/IOAPIC | 2 | LAPIC aktiv, Timer kalibriert; ISA-IRQ0 über GSI 2 getestet, im Normalbetrieb maskiert; kein allgemeines Routing/MSI |
| COM1-UART (16550-kompatibel) | 3 | eigener Treiber, Konsole und Shell |
| Bluetooth HCI über COM2-UART | 2 | H4-Transport, Reset/Version/BD_ADDR/Buffer bring-up gegen HCI-Testcontroller; **kein Funk**, kein Pairing, kein Host-Stack, keine physische Hardware |
| Port-/Geräte-Manager | 1 | `manager`: PCI-/AHCI-/HCI-/GOP-Inventar und Treibergrenzen; AHCI-Metadaten-Store ist schreibfähig, Network/USB/HDMI/DP nur erkannt, nicht initialisiert |
| UEFI-Firmware (OVMF) | 3 | Boot, Memory Map, Handoff; getestet in QEMU |
| UEFI-Firmware (echtes Board) | 1 | Image ist UEFI-konform, aber **nicht auf Hardware verifiziert** |
| RAM (physisch) | 3 | Frame-Allocator über konventionellen RAM |
| ACPI (MADT/MCFG/FADT/HPET) | 2 | RSDP/XSDT, MADT, MCFG, FADT und HPET (inkl. MMIO-Probe) geparst; SRAT/SLIT/DMAR offen |
| PCIe | 2 | read-only ECAM-Enumeration, BARs, MSI/MSI-X-Capabilities; keine BAR-Programmierung |
| NVMe | 3 | Controller/Namespace, Admin- + I/O-Queue, 512-Byte-Read/Write/Flush über den Block-Layer; QEMU/OVMF; kein AngelFS, kein Hotplug |
| SATA/AHCI | 3 | Ein-Sektor-Lese-/Schreibpfad (READ/WRITE DMA EXT + FLUSH CACHE EXT) über den synchronen Block-Layer, persistenter Verzeichnis-/Account-Store; kein Request-Queueing/Cache, QEMU/OVMF |
| Ethernet/WLAN | 0 | kein Treiber, kein Netzwerkstack |
| USB (xHCI) | 0 | kein Treiber |
| Grafik (UEFI GOP) | 2 | Invertiertes Banner, Live-Boot-Konsole, Bitmap-Font; Framebuffer nach CR3 uncached gemappt; kein Modesetting/Compositor |
| GPU (AMD/NVIDIA/Intel) | 0 | keine Treiber, keine Discovery |
| Audio | 0 | kein Treiber |
| Tastatur/Maus | 1 | PS/2-Tastatur (Polling, Scancode-Set 1, Shift/Caps/Ctrl/Pfeile) neben COM1; USB-HID und Maus fehlen |
| RTC/Wall-Clock | 0 | Zeit seit Boot über TSC/PIT |

## CPU-Fähigkeiten

Erkannt und angezeigt (`hw`): Vendor, Brand, Familie/Modell/Stepping, logische CPUs,
physische Kerne, Threads pro Kern, Cache-Hierarchie (wenn CPUID Leaf 4 sie liefert),
30 ISA-Flags, Hybrid-Flag, Invariant-TSC-Flag.

**Wichtig:** Erkennen heißt nicht nutzen. AVX-512 wird erkannt, aber der Kernel
benutzt es nicht. NX ist aktiv; SMEP/SMAP werden bei CPUID-Unterstützung in
`CR4` gesetzt (BSP und APs) und nur um validierte User-Kopien mit `stac/clac`
geöffnet. Auf einer CPU ohne diese Flags meldet der Bootlog sie als aus.

## Getestete Konfigurationen (QEMU/OVMF)

| Konfiguration | Ergebnis |
| --- | --- |
| `qemu64`/`max`, 2 vCPU, 512 MiB | Boot, Shell, alle Kommandos, Test grün |
| `-cpu max`, 4 vCPU, 512 MiB | identisch, 4C/4T erkannt |
| `-cpu Skylake-Client`, 8 vCPU, 1 GiB | Cache-Hierarchie korrekt gelesen, 8C/8T, 262144 Frames |
| `-cpu max`, 2 vCPU, 512 MiB (automatisierter Test) | **193 Assertions grün**; 1 AP online, HCI-Testcontroller an COM2, QEMU-NVMe-LBA-0, persistenter Verzeichnis-/Account-Store, User-Manager/`su`/`fly` (`sudo`-Alias)/`passwd`-Status, C++/Rust/Python-Subset, paralleler Worker/Alloc-Test, `user parallel` peak 2, Ring-3-User-Tests PASS |

QEMU-TCG bildet keine echten Frequenz-, Cache- oder Thermal-Eigenschaften ab.
Ergebnisse daraus sind **keine** Hardware-Aussagen.

## Nächste Schritte zur Hardware-Matrix

1. **M1:** ACPI-Parsing → CPU-Topologie, PCIe-ECAM, FADT/HPET; ISA-IRQ0-Test, PCI-INTx-Geräte-Routing (`irq test` mit AHCI) und One-Shot-Test sind vorhanden. Als Nächstes: Routing hinter PCI-Brücken, MSI/MSI-X, tickless Idle und eine Hardware-Bootzeit-Baseline. Der BootInfo-/Loader-Split ist vorhanden.
2. **M2:** AP-Bring-up → tatsächliche Nutzung aller Kerne; P/E-Erkennung pro Kern.
3. **M4:** AngelFS, Mount/Unmount und Crash-Recovery; AHCI/NVMe-Block-Layer und der persistente VFS-Slice sind in QEMU Stufe 3.
4. **M7:** USB-HID, Maus und Modesetting → Grafik-Stufe 3. Der GOP-Banner und
   die Live-Konsole sind bereits Stufe 2.
5. **Dauerhaft:** jede neue Zeile in dieser Tabelle braucht eine Evidenz
   (Log, Test, Messung) und eine Stufe.
