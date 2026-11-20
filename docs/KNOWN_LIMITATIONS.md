# AngelOS! — Bekannte Einschränkungen

Stand 20. November 2026. Diese Liste ist Teil der Architektur, kein
Entschuldigungstext. Jeder Punkt ist eine bewusste Grenze oder eine offene
Lücke; nichts davon wird als „gelöst" bezeichnet, was nicht getestet ist.

## Plattform und Boot

- **Nur QEMU/OVMF verifiziert.** Keine echte Hardware, keine anderen
  Firmware-Implementationen. Das GPT-/FAT32-Rohabbild ist ein Hardware-Artefakt,
  aber der Beweis ist ein OVMF-Boot über ein Blockgerät.
- **Nur x86-64**, kein ARM64, kein Legacy-BIOS, kein 32-Bit.
- **Kein Secure Boot**, keine Signaturen, keine Krypto.
- **Keine UEFI-Runtime-Services** nach dem Handoff.
- **ACPI nur lesend** (RSDP/MADT/MCFG/FADT/HPET); SRAT/SLIT/DMAR,
  Power-Off und Sleep fehlen. ISA-IRQ0 und AHCI-INTx sind über den IOAPIC
  getestet; allgemeines Routing für beliebige Geräte/Brücken und MSI/MSI-X
  fehlen weiterhin.
- **`shutdown` hält die CPU an**, es schaltet die Maschine nicht aus.
- **Loader-Split vorhanden, aber QEMU-only.** `boot/angel-boot` liest
  `\EFI\BOOT\KERNEL.ELF` über das UEFI-Dateisystem, lädt das separat gebaute
  Kernel-ELF nach `0x0400_0000` und übergibt BootInfo v2 inklusive
  `kernel_entry`. Fehlt die Datei, bricht der Boot mit einer Loader-Meldung ab;
  ein eingebetteter Fallback existiert nicht. Der Loader zeichnet noch keinen
  eigenen Splash; physische Hardware ist nicht verifiziert.
- **UEFI-Installer nur für 512-Byte-Blöcke und QEMU/OVMF getestet.** Der
  Installer schreibt Schutz-MBR, GPT und eine neue FAT32-ESP und kopiert Loader
  sowie `KERNEL.ELF`; 4K-native Ziele, Partitionserhalt, Dual-Boot,
  Dateisystem-Migration und ein vollständiges Platten-Wipe fehlen. Der
  eigene Boot-Datenträger wird über Gerätepfad oder das ESP-Label `ANGELINST`
  erkannt; ein Ziel mit diesem Label wird ebenfalls abgelehnt. Secure Boot
  muss aus sein. Details: [INSTALLER.md](INSTALLER.md).

## Speicher

- **Kein Demand Paging, kein COW, kein Swap, keine VMAs mit Datei-Backing.**
- **Kein ASLR/KASLR.** Feste User-Basis, fester Stack, fester mmap-Bereich.
- **SMEP/SMAP nur mit CPU-Unterstützung.** Auf QEMU/`max` sind beide aktiv
  (`stac/clac` um validierte User-Kopien); ohne CPUID-Flags bleiben sie aus.
  Ein Fault-Recovery-Test für einen absichtlichen Verstoß fehlt, weil Faults
  fatal sind.
- **Guard Pages nur am Stack**, nicht an Heap-/mmap-Enden.
- **Kein Per-CPU-Magazin.** Redzones und Live-Block-Zähler sind vorhanden; ein
  automatischer Scan nach vergessenen Allokationen (Leak-Report pro Aufrufer)
  fehlt weiterhin. Guard-Korruption wird erkannt, aber nicht repariert.
- **Kein NUMA/SRAT/SLIT**, keine Speicherzonen.
- **Max. 4 MiB pro Einzelallokation.**
- **Nur 16 Prozess-Slots**, keine Ressourcen-Limits/Cgroups.
- **`wait` hat ein 5-s-Timeout**, keine blockierende Warteschlange.
- **Waisen-Reaping fehlt:** endet ein Elternprozess vor dem Kind, bleibt das
  Kind als Zombie/Prozess stehen, bis ein späterer Wait/Reaper es erfasst.
  Ein vollständiger Waisen-Reparenting-Pfad ist nicht implementiert.

## Scheduler und SMP

- **Ein User-Thread pro Prozess.** Prozess/Thread sind getrennt, aber
  Mehr-Thread-Prozesse, Join und Shared Memory fehlen.
- **Per-CPU-TSS/GDT/RSP0/IST vorhanden**, aber noch kein Dauerlast-Stresstest
  mit zwei gleichzeitigen User-Prozessen auf BSP und AP. `user smp` läuft auf
  AP 1.
- **Work-Stealing nur für Kernel-Pool-Threads.** Shell und User-Threads sind
  CPU-affin; es gibt kein periodisches Load-Balancing und keine
  User-Thread-Migration.
- **Kein tickless Betrieb**, periodischer LAPIC-Timer.
- **Keine Prioritätsvererbung**, keine harten Echtzeitgarantien.
- **Nur Timer-basiertes Blockieren:** `SYS_SLEEP` legt Threads in eine feste
  Sleep-Queue (max. 32) und weckt sie per TSC-Deadline. Es gibt keine
  Wait-Queues, Condition Variables, Semaphoren oder Prioritätsvererbung.
- **`wait` bleibt busy-idle mit 5-s-Timeout**, keine blockierende
  Eltern-Kind-Warteschlange.
- **Der Idle-Reaper ist der einzige Adressraum-Freigeber**; das ist korrekt,
  aber kein allgemeiner Prozess-Reaper für Waisen.
- **APs teilen die IDT**, besitzen aber eigene GDT/TSS/IST-Strukturen.

## User-Space und ABI

- **Argumente/Umgebung sind begrenzt:** maximal 8 argv-/envp-Einträge,
  128 Byte pro String; keine Shell-Globbing-/Quoting-Semantik. Ohne Argumente:
  `argc=0`, `argv=NULL`, `envp=NULL`.
- **Nur statische `ET_EXEC`-ELFs.** Keine dynamischen Bibliotheken,
  Relocations, PLT, TLS.
- **Keine User-Space-Datei-I/O.** `spawn` wählt eingebettete Images; FDs nur 0–2;
  `close` ist eine Bitmaske; `read` ist nicht blockierend.
- **Kein `malloc`** in der Runtime; nur `mmap`.
- **Keine Rust-`no_std`-Anwendung.** Das passende Rust-Target ist nicht
  installiert; die C-Runtime ist die begründete Wahl.
- **Keine Signaturprüfung** der ELF-Images.
- **Keine User-Threads**, kein Job-Control, keine Pipes/Redirection.
- **`ush` ist ein Prototyp**, kein vollständiger Shell-Ersatz.
- **M5 ist nicht abgenommen:** `init` ist ein minimaler Supervisor, die
  Kernel-Shell bleibt die interaktive Konsole; `ps` ist das einzige neue
  Coreutil. Die Kernel-Shell hat `write`/`cat`/`rm`; User-Space-Datei-I/O,
  `cp`/`mv`, Pipes, Redirection, Scripting, History/Completion, Login/PAM und
  ein persistentes Root-Dateisystem fehlen.
  Der Supervisor-Start ist auf QEMU/OVMF mit 2 vCPUs getestet, nicht auf
  physischer Hardware.

## Grafik / Boot-Banner und Konsole

- **Nur QEMU/OVMF**, keine physische Anzeige. Das Rohabbild ist für UEFI-Hardware
  gebaut, aber nicht darauf getestet.
- **Banner nur oben:** Die Live-Konsole belegt die schwarze Fläche unter dem
  Banner; Text liegt nicht mitten über dem Logo. Die Höhe ist auf 68 % begrenzt.
- **Keine Laufzeitgrafik im Sinne von M7:** kein Compositor, kein Modesetting
  nach dem Boot, keine Fenster, keine Maus, kein USB-HID. Die Konsole ist ein
  Boot-/Shell-Terminal.
- **Framebuffer ist uncached gemappt**, nicht Write-Combined; das ist korrekt,
  aber nicht die schnellste Option.
- **PS/2-Polling** setzt voraus, dass die Firmware den 8042 im übersetzten
  Scancode-Set 1 hinterlässt. USB-only-Rechner brauchen COM1.
- **Kein PNG/JPEG-Decoder im Bootpfad:** Bilder werden zur Buildzeit mit
  Pillow invertiert/konvertiert; das ist eine Build-, keine Laufzeitabhängigkeit.
- **Kein Secure Boot:** das Image ist unsigniert.

## Interrupts, Geräte, Sicherheit

- **IOAPIC-Redirections sind im Normalbetrieb maskiert**; der Timer läuft
  über den LAPIC. `apic route` testet ISA-IRQ0/GSI 2, `irq test` routet den
  AHCI-INTx auf GSI 16; beide Routen werden danach wieder maskiert.
- **INTx-Router nur für Root-Bus-PCI:** Bitmap-Allocator für 159
  Gerätevektoren (`0x60..0xFE`), ein Handler pro Vektor, keine Shared-IRQs,
  kein Brücken-Swizzle, keine IRQ-Affinität, keine threaded IRQs und keine
  MSI/MSI-X-Programmierung. `irq alloc` prüft die Allocator-Invarianten, aber
  keine Zustellung auf hohe Vektoren.
- **Kein tickless Betrieb:** Der Scheduler braucht weiterhin periodische
  Ticks; `apic oneshot` prüft nur die One-Shot-Primitive.
- **HPET ist nur erkannt/lesbar**, nicht Clockquelle.
- **Kein IOMMU**: Der DMA-Pool liefert identitätsgemappte, 4-KiB-aligned Puffer (8 Seiten), aber keine Geräte-Adressräume, Bounce-Puffer oder Mapping-Isolation.
- **Kein Capability-System und kein Audit.** Es gibt einen User-Manager mit root/angel und `su`/`sudo`; Konten werden auf `AngelData` persistiert, aber es gibt keine Login-Sitzung und keine dateibasierte Rechteprüfung. Die Home-Verzeichnisse sind echte, persistente VFS-Verzeichnisse.
- **Kein Netzwerk, keine GPU, kein USB, kein Audio.** NVMe ist vorhanden, aber
  ausschließlich read-only (ein LBA, Polling, keine PRP-Listen/Block-API).
- **NVMe-Grenzen:** genau eine Admin-/I/O-Queue, NSID 1, ein 4-KiB-Puffer,
  kein Schreiben/Flush/Trim, keine Interrupts/MSI-X, kein Hotplug und keine
  physische Hardware-Verifikation.
- **Bluetooth ist nur eine HCI-Transportgrundlage:** COM2/H4, Reset und
  Controller-Daten funktionieren gegen einen Testcontroller. Es gibt keinen
  Funk-Controller, kein Pairing/Scanning, keinen Host-Stack (L2CAP/SDP/GATT)
  und keine physische Hardware-Verifikation.
- **User-Manager-Grenzen:** Konten und Passwort-Tags liegen persistent auf
  `AngelData`; ohne diese Partition bleiben sie RAM-only. Der gesalzene
  FNV-1a-Credential-Tag ist kein sicherer Passwort-Hash. Der Account-Bereich
  ist nicht verschlüsselt. Root-only-Gating ist Shell-Policy, keine
  Kernel-Capability.
- **Der Port-Manager ist nur ein Inventar:** `manager` erkennt PCI-Netzwerk-,
  Display- und USB-Controller, den AHCI-Port, den HCI-Transport und GOP. Es
  gibt keinen e1000/virtio-Treiber, keinen USB-Host-Stack, keinen GPU-Treiber,
  kein EDID/DDC und keine HDMI-/DisplayPort-Connector- oder Hotplug-Logik.

## Storage (M4, Verzeichnis-, Datei- und Account-Store)

- **PCIe/ECAM ist rein lesend:** keine BAR-Programmierung, keine Bus-Master-
  Aktivierung, keine MSI/MSI-X-Programmierung, kein Legacy-CF8-Fallback.
- **AHCI:** einzelne 512-Byte-Sektoren per Polling lesen/schreiben, ein
  `WRITE DMA EXT`-Pfad mit Write-Bit und `FLUSH CACHE EXT`; keine NCQ, keine
  Port-Multiplier, kein TRIM, keine Fehlerwiederholung. Der separate `irq test`
  belegt eine Interrupt-Completion über INTx; die normale AHCI-API bleibt
  polling-basiert.
- **Keine Kapazitätsermittlung** per AHCI-IDENTIFY DEVICE; der Block-Layer
  meldet für AHCI keine Sektoranzahl.
- **GPT wird vom Installer geschrieben;** der Kernel liest Protective MBR,
  Header- und Entry-CRC. Es gibt keinen Backup-GPT-Restore im Kernel und keine
  allgemeine Dateisystem-Interpretation.
- **Kein vollständiges Dateisystem:** der persistente Store speichert
  Verzeichnis-Records (maximal 64, Pfad maximal 159 Byte), Datei-Records
  (maximal 16, je 4096 Byte Inhalt) und Account-Records (maximal 8, je 128 Byte)
  auf `AngelData`. Dateiinhalte überleben Reboots, aber es gibt keine Extents,
  keine Bitmap, kein Rename, keine harten Links, keine Zeitstempel und keine
  Journal-/A/B-Record-Transaktion. Ein beschädigter Superblock/CRC führt zu
  einem frischen Default-Baum, ohne Dateien bzw. den eingebauten
  root/angel-Konten, nicht zu Datenrettung.
- **Keine Crash-Konsistenzgarantie:** Records und Dateiinhalte werden vor dem
  Superblock geschrieben; ein Stromausfall mitten im Schreiben kann den letzten
  Stand verlieren. Es gibt kein Journal und keinen A/B-Record-Rollback.
- **Block-Layer ist synchron:** ein 512-Byte-Sektor pro Aufruf, Software-
  Queue-Tiefe 1, 16-Sektor-Write-Through-Cache, keine asynchrone Request-Queue,
  keine Retry-/Reset-Richtlinie und keine Partitionierungslogik. AHCI und NVMe
  nutzen dieselbe Schnittstelle.
- **Keine prozessweiten Dateideskriptoren und kein Mount/Unmount:** die
  Shell/VFS-API arbeitet pfadbasiert; FDs 0–2 sind User-Space-Standardströme.
  `vfs inodes` ist eine Laufzeit-Inode-Tabelle, keine persistente Inode-Nummer.
- **Recovery ist superblockbasiert:** der Backup-Superblock wird getestet,
  aber Record-Bereiche besitzen keine A/B-Bänke oder ein Journal. Ein Torn
  Write außerhalb des Superblocks bleibt eine Datenverlustgrenze.
- **NVMe schreibt nur auf einer Queue:** 512-Byte-LBAs, NSID 1, expliziter
  Write/Flush/Readback-Test auf LBA 1; kein Trim/Compare, keine PRP-Listen,
  keine Mehrfach-Namespaces und kein AngelFS auf NVMe.
- **Keine physische Hardware verifiziert.** Die Evidenz ist QEMU/q35/OVMF mit
  einem GPT-Rohabbild, vier Persistenz-Boots, zwei Boots der installierten
  Zielplatte und einem separaten NVMe-Write/Flush-Test.
- **Bekannter Test-Flake (nicht Storage):** `user parallel` meldet auf dem
  langsamen QEMU/TCG-Runner gelegentlich `peak 1` statt 2, obwohl beide
  Prozesse mit Status 0 enden. Der Test wird nicht abgeschwächt; die
  Block-/NVMe-Assertions sind davon unabhängig und bestehen.
- **Keine vollständige Sicherheitszusage.** Die M3-Tests belegen nur die
  dokumentierten Pfade auf QEMU/OVMF.

## Werkzeuge und Dokumentation

- **Keine CI**, keine Bare-Metal-Tests.
- **Kein GDB-Attach verifiziert** in dieser Umgebung.
- **Keine Host-Unit-Tests** für Parser/Allocator-Logik; getestet wird der
  Boot-/User-Pfad.
- **Reproduzierbarkeit** wurde früher über zwei Builds geprüft; der aktuelle
  Hash ist im Testbericht genannt, aber nicht über Hosts/Toolchains hinweg
  verifiziert.
- **Keine Symboltabelle im Image**; Crash-Adressen werden über die Map-Datei
  zugeordnet.
- **Scheduler-/Memory-Dokumente** beschreiben jetzt den implementierten
  Stand plus klar markierte Zielmodelle; ältere Entwürfe sind ersetzt.
- **M1 ist nicht vollständig abgenommen:** eine Bootzeit-Baseline auf
  physischer Hardware fehlt. Der Loader-Split, BootInfo v2 und die
  Heap-Redzones laufen in QEMU/OVMF.
