# AngelOS! — BLOCKERS

**Stand:** 20. November 2026, P4/P5, BootInfo-v2, Args/Env-v1, HCI/H4-Transport, Port-Manager-Inventar, NVMe-read-only, persistenter Account- und VFS-Verzeichnis-Store, native C++/Rust/Python-Subset-Runtimes, per-CPU-TSS/GDT/GS und der vollständige Loader-/Kernel-Split sind abgeschlossen; M3.5-Work-Stealing, NVMe-Schreiben/Block-Layer, Dateien/AngelFS, echtes CPython sowie echte Network-/USB-/HDMI-/DP-Treiber und echtes Bluetooth bleiben offen.

## T6 — BootInfo-/Loader-Split (DONE, QEMU/OVMF)

Der Split ist implementiert und gebootet:

- `boot/angel-boot` ist ein eigenes `x86_64-unknown-uefi`-Binary mit eigener
  `efi_main`-Entry und eigenem Build-Ziel.
- Der Kernel ist ein separates `x86_64-unknown-none`-ELF, fest nach physisch
  `0x0400_0000` gelinkt, mit `_start` und ohne UEFI-Entry als Standardpfad.
- `libs/angel-bootinfo` definiert die gemeinsame versionierte ABI
  (`BootInfo` v2, 160 Byte, Magic/Version/Größe/Checksumme, Screen, RSDP,
  Speicherkarte, Kernel-Range und `kernel_entry`).
- Der Loader öffnet `\EFI\BOOT\KERNEL.ELF` über das UEFI-Dateisystem, parst das
  ELF, allokiert die Zielrange mit `AllocateAddress`, kopiert PT_LOAD und BSS,
  ruft `ExitBootServices` und springt mit `RDI = BootInfo*` auf den gemeldeten
  Kernel-Entry.
- `scripts/test.sh` bootet über `build/esp/EFI/BOOT/BOOTX64.EFI`, prüft die
  separate Loader-Dateizeile `KERNEL.ELF`, `bootinfo`-Validierung, Map-Reparse,
  SMEP/SMAP, SMP und die Shell; der aktuelle Lauf ist **157 Assertions auf
  2 vCPUs PASS**, der 4-vCPU-Lauf nach den Persistenzänderungen steht aus.

Verbleibende Grenzen: Der Split ist nur mit QEMU/OVMF verifiziert, nicht auf
physischer Hardware. Eine fehlgeschlagene `AllocateAddress`-Allokation bricht
kontrolliert ab; es gibt keinen Relocation-Fallback. Der Loader benötigt die
separate Datei `\EFI\BOOT\KERNEL.ELF`; ohne sie gibt es keinen eingebetteten
Fallback und der Boot endet mit einer Loader-Meldung.

## T7b — per-CPU-TSS/RSP0 und Argumente/Env (DONE, M3.5-Rest offen)

- **Per-CPU-TSS/RSP0:** Jede CPU besitzt jetzt eine eigene GDT, einen eigenen
  64-bit-TSS mit RSP0 und IST1, einen eigenen Double-Fault-Stack und einen
  eigenen Umschaltpfad. APs installieren diese Strukturen in
  `angel_ap_entry`; `arch::set_rsp0` adressiert nur die aktuelle CPU. `user smp`
  startet einen Ring-3-Prozess auf AP 1; der aktuelle Gesamtlauf ist
  157 Assertions auf 2 vCPUs PASS; `user parallel` erreicht peak 2/2 bzw. 4/4 aktive User.
- **Argumente/Env:** Implementiert als `SYS_SPAWN_ARGS` (11). Name, argv und
  envp werden aus validierten User-Seiten kopiert, auf 8 Einträge und 128
  Byte pro String begrenzt und im neuen Adressraum am unteren Ende des
  gemappten Stacks abgelegt. `argspawn` startet `args`; das Kind sieht
  `argc=3`, drei argv-Strings und `envp[0]=ANGEL=1`.

**Noch offen (M3.5):** Work-Stealing, Thread-Migration und ein Dauerlast-
Stresstest. `user parallel` beweist kurzzeitig peak 2/2 bzw. 4/4 aktive
Ring-3-Prozesse, aber keinen Lastausgleich über längere Zeit. Der BSP wird in
`smp.rs` auf seinen echten MADT-Index umgebunden: weicht er von 0 ab, installiert
der Kernel vor dem Setzen von GS dessen GDT/TSS/IST mit `arch::install_cpu`
unter IRQ-Save. QEMU/OVMF liefert den BSP als Index 0, daher wird dieser
Rebind-Pfad in den automatisierten Läufen nicht ausgeführt.

## T11 — Bluetooth (HCI-Transport DONE, Funk BLOCKED)

Der H4-/HCI-Transport auf COM2 ist implementiert und gegen einen
HCI-Testcontroller getestet: Reset, Local Version, BD_ADDR, Buffer Size und
Event Mask; `bluetooth init` meldet `PASS`. Der damalige Slice meldete 106/106
Assertions; der aktuelle Gesamtlauf 157 Assertions auf 2 vCPUs.

Ein echter Bluetooth-Betrieb ist in dieser Umgebung nicht möglich:

- QEMU 7.2 hat keinen emulierten Bluetooth-Controller (der alte
  `usb-bt-dongle` wurde entfernt); `-bt` ist kein gültiges QEMU-Argument.
- Der Cloud-Worktree hat keinen HCI-Adapter (`/sys/class/bluetooth` fehlt).
- Der Kernel hat keinen USB-Host-Stack/xHCI-Treiber für einen USB-Dongle.
- Es gibt keinen Host-Stack (L2CAP/SDP/RFCOMM/GATT), kein Pairing und keinen
  Scan.

**Nächster sicherer Schritt:** nur mit echter Hardware oder einem verfügbaren
HCI-Controller einen Hardware-Test durchführen; bis dahin bleibt der
Testcontroller ein Testdouble und die Aussage auf den Transport begrenzt.

## T12 — Port-Manager (Inventar DONE, Treiber BLOCKED)

`manager` inventarisiert PCI-Netzwerk-, Display- und USB-Controller, den
AHCI-Disk-Port, den HCI-Transport und GOP. Die sechs Manager-Zeilen sind in
2/4-vCPU-Läufen geprüft; der aktuelle 2-vCPU-Lauf meldet 157 Assertions.

Es fehlen weiterhin die eigentlichen Treiber:

- kein e1000/virtio-Treiber, kein Link, RX/TX, ARP/IP/DHCP oder Socket;
- kein xHCI/EHCI-Treiber, keine USB-Portenumeration oder Transfers;
- kein GPU-Treiber, kein EDID/DDC, kein DisplayPort-AUX/HDMI-Infoframe,
  keine Connector-/Hotplug-Erkennung;
- AHCI beherrscht Lesen, Schreiben und Flush einzelner Sektoren für den
  Metadaten-Store, aber keine allgemeine Block-API, kein NCQ und keinen Hotplug.

Der Manager darf deshalb nicht als funktionierender Network-/USB-/HDMI-Manager
bezeichnet werden. Ein solcher Treiber ist ein eigener, hardwareabhängiger
Schritt.

## T13 — NVMe (read-only DONE, Schreiben/Block-Layer BLOCKED)

Der QEMU-NVMe-Controller wird über PCIe/ECAM erkannt, mit Admin- und I/O-Queue
initialisiert und liest LBA 0 über einen echten NVMe-Read in eine 4-KiB-DMA-Seite.
Die Testplatte hat einen bekannten Payload; der damalige Slice meldete 106/106
Assertions, der aktuelle Gesamtlauf 157 Assertions auf 2 vCPUs.

Nicht vorhanden:

- Schreiben, Flush, Trim, Compare;
- PRP-Listen für mehr als einen 4-KiB-Puffer;
- mehrere Namespaces/Queues, MSI-X/Interrupts, Hotplug oder Reset-Recovery;
- Block-Layer, Partitionen auf NVMe, VFS/AngelFS;
- physische NVMe-Hardware.

Der LBA-0-Test ist ein read-only Nachweis, kein allgemeiner NVMe-Speicherstack.

## T15 — Native Sprachen (C++/Rust/Python-Subset DONE, CPython BLOCKED)

C++17 läuft freestanding ohne libstdc++/Exceptions/RTTI. Rust läuft als
`#![no_std]`-Image mit eigenem `_start` und Syscall-Asm. Python ist ein eigener
nativer **Subset-Interpreter** in `user/python.c`; er unterstützt Integer,
Strings, Variablen, `print`, `if/else`, `while` und `for ... in range()`.

Nicht vorhanden:

- CPython, die Python-Standardbibliothek oder beliebige `.py`-Dateien;
- `def`, Klassen, Imports, Floats, Listen/Dicts, Exceptions, REPL oder Datei-I/O;
- libstdc++, C++-Exceptions/RTTI, Rust-`std`, Allokatoren oder dynamische
  Bibliotheken;
- ein dediziertes Rust-Target für **User**-Images (die User-ELFs nutzen das
  ELF-Objekt-Backend `x86_64-unknown-linux-gnu` ohne libc; der **Kernel** läuft
  dagegen auf `x86_64-unknown-none`).

Der aktuelle 157-Assertion-Lauf (2 vCPUs) prüft unter anderem C++, Rust,
Python-Ausgaben, den Multi-CPU-User-Test, `fly` und den
Passwort-Manager-Status. `docs/LANGUAGES.md` beschreibt die Grenzen.

## T14 — User-Manager (Konten und Homes persistent)

`root` (UID 0, `/root`) und `angel` (UID 1000, `/home/angel`) sind vorhanden;
`useradd`, `userdel`, `passwd`, `users`, `whoami`, `id`, `home`, `su` und `sudo`
sind implementiert. UID/GID liegen in der Prozessstruktur, werden an Ring-3-
Prozesse vererbt und über Syscall 12/13 gelesen. `su`/`sudo` nutzen maskierte
Passworteingabe; falsche Passwörter werden abgelehnt.

Offene Grenzen:

- Dateiinhalte/Dateirechte, `chown`, `/etc/passwd` und `/etc/shadow`;
- Konten, Passwort-Tags und Homes sind persistent, aber der Store ist nicht
  verschlüsselt und der Tag ist kein sicherer Passwort-Hash;
- Login-Sitzung/PAM, Gruppen, `usermod`, Set-UID, Capabilities;
- ein sicherer Passwort-Hash: der gesalzene FNV-1a-Tag ist ein Prototyp;
- Kernel-Enforcement der Shell-Rechtegrenze (nur Shell-Policy).

Der aktuelle 157-Assertion-Lauf (2 vCPUs) prüft unter anderem falsches Passwort,
`sudo`-Elevation, `useradd`/`passwd`/`userdel` und `user run id` als root und
als `bob`.

## P4/P5 — bewusste Grenzen (nicht blockierend)

- Getestet sind **ISA-IRQ0/GSI 2** (`apic route`) und **AHCI-INTx/GSI 16**
  (`irq test`). Der Router deckt Root-Bus-PCI mit einem 159-Vektor-Allocator
  (`0x60..0xFE`) ab; Routing hinter
  PCI-Brücken, Shared-IRQs, MSI/MSI-X und IRQ-Affinität fehlen.
- Die Redirection wird nach dem Test wieder maskiert; der normale Timer läuft
  über den LAPIC, der PIC bleibt Fallback.
- Der Scheduler ist **nicht tickless**: `apic oneshot` prüft die Primitive und
  stellt den periodischen Tick wieder her. HPET ist Zeitbasis, nicht
  Clockevent-Quelle.

## Verifikationsgrenzen

- Ein 4-vCPU-Lauf mit dem neuen Vektor-Allocator traf vor dem erfolgreichen
  Wiederholungslauf einen Scheduler-Queue-Panic (`sched.rs`, `MAX_QUEUE=32`).
  Der Wiederholungslauf war 144/144 PASS; die Ursache ist nicht isoliert und
  der 4-vCPU-Betrieb bleibt timingempfindlich. Das ist kein Allocator-Fehler,
  aber auch kein Dauerlast-Freispruch.
- Der aktuelle 2-vCPU-Gesamtlauf ist **157/157 PASS**, auch mit den
  Persistenzänderungen. Ein früherer Lauf traf denselben Queue-Panic; ein
  defensiver `Queue`-Guard protokolliert eine Kapazitätsverletzung jetzt,
  statt über das Array hinaus zu indizieren. Ein 4-vCPU-Lauf nach den
  Persistenzänderungen steht noch aus.

- Alle Aussagen sind QEMU/OVMF-Ergebnisse; physische Hardware steht nicht zur
  Verfügung. Der Rohabbild-Boot beweist nur den OVMF/AHCI-Pfad.
- `cargo fmt --check` ist nicht ausführbar, weil `rustfmt`/`cargo-fmt` fehlt.
- Ein absichtlicher SMEP/SMAP-Verstoß hat keinen Fault-Recovery-Test: Faults
  sind nach ADR-0003 fatal. Die Härtung ist über den Bootlog und die
  weiterhin grünen User-Syscall-Tests belegt, nicht über einen erwarteten
  Recovery-Pfad.
- Der IOAPIC- und der One-Shot-Test sind QEMU/OVMF-Ergebnisse; echte Firmware
  kann andere MADT-Overrides und HPET-Eigenschaften liefern.
