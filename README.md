# AngelOS! 0.1 (M2 + M3, M4-Block-/DMA-Slice, M5.1-Grundlage, bare-metal image)

Ein UEFI-nativer x86-64-Kernel in `no_std` Rust mit SMP, präemptivem Scheduler,
echter Ring-3-Ausführung, privaten Prozess-Adressräumen und einem eigenen
ELF64-Loader. Der UEFI-Loader `boot/angel-boot` liest ein separates
`x86_64-unknown-none`-Kernel-ELF von der ESP, lädt es nach `0x0400_0000`,
übergibt `BootInfo` v2 inkl. `kernel_entry`, ruft `ExitBootServices` und
springt auf den ELF-Entry; danach läuft nur noch ANGEL-eigener Code. Der GOP-Framebuffer wird vom Kernel übernommen und für die
Live-Boot-Konsole gemappt. Ein eigener bootfähiger UEFI-Installer schreibt
GPT, FAT32-ESP, Loader, `KERNEL.ELF` und eine `AngelData`-Partition für dauerhafte
Verzeichnis-, Datei- und Account-Metadaten auf eine gewählte Zielplatte und verifiziert
das Ergebnis per Readback. M5.1 startet `angel-init` als ersten Ring-3-Prozess
mit PID 1; der Supervisor startet einen echten Test-Service, prüft Fehlschlag,
Neustart und sauberen Exit und bleibt danach long-lived. `ps` liest die
Prozessliste über einen eigenen Syscall, ohne Kernel-Pointer an User-Code
herauszugeben.

```
AngelOS!
Built for Performance. Engineered for Control.
...
[ smp ] cpus       2 discovered | BSP apic 0 | APs online 1/1
[ smp ] parallel   1 AP(s), ... worker increments: PASS
[ boot ] ready     ... ms to shell prompt
angelos:max> user test
Hello AngelOS! from Ring 3
[user] hello PASS
...
[user] summary 15 checks, 0 failures: PASS
```

## Implementiert

| Bereich | Umsetzung |
| --- | --- |
| Boot | Eigenes UEFI-Loader-Binary (`x86_64-unknown-uefi`) liest `\EFI\BOOT\KERNEL.ELF` per UEFI-Dateisystem von der ESP, lädt das separate Kernel-ELF (`x86_64-unknown-none`) per ELF-PT_LOAD/BSS nach `0x0400_0000`, übergibt `BootInfo` v2 inkl. `kernel_entry` in RDI und ruft `ExitBootServices` mit Map-Key-Retry; danach kein Firmware-Aufruf |
| Installer | Eigener bootfähiger UEFI-Installer (`boot/angel-installer`): listet ganze 512-Byte-Datenträger, verweigert das eigene Boot-Medium, schreibt Schutz-MBR + primären/Backup-GPT + FAT32-ESP + `AngelData`-Partition für dauerhafte Verzeichnisse, Dateien und Konten, kopiert den eingebetteten echten Loader und das separate `KERNEL.ELF` und verifiziert GPT, FAT-Verzeichnisse und jedes Payload-Byte per Readback |
| Verzeichnisse | Echter VFS-Baum mit Eltern/Kindern, Pfadauflösung, Rechten, `mkdir`, `rmdir`, `cd`, `pwd`, `ls` und Homes; auf der `AngelData`-Partition als kleiner, CRC-geprüfter Verzeichnis-Store gespeichert und über Reboots erhalten |
| Dateien | Persistente `ANGELFIL`-Tabelle: `write`/`cat`/`rm` in der Kernel-Shell, maximal 16 Dateien à 4096 Byte; Pfad, Owner, Mode, Größe und Inhalt werden getrennt von Verzeichnissen und Konten auf `AngelData` gespeichert und über Reboots gelesen |
| Konten | root/angel und per `useradd` angelegte Konten werden mit UID/GID, Home, Shell, Lock-Status und Passwort-Tag in einem separaten CRC-geprüften `AngelUSR`-Bereich auf `AngelData` gespeichert; die Homes sind echte persistente Verzeichnisse |
| Banner | GOP-Framebuffer vor dem Handoff: `Banner.jpg` wird zur Buildzeit invertiert (weiß auf schwarz), RGB/BGR/BitMask, Stride, Alpha; Live-Boot-Konsole mit eingebettetem 13x15-Font, ANSI-Filter und uncached Framebuffer-Mapping nach dem CR3-Wechsel |
| Speicher | Buddy (Orders 0–10), 4-Level-Paging mit eigenem CR3, NX/W^X, Slab-Heap mit `GlobalAlloc`, SMP-Spinlocks, interrupt-sicherer Frame-Lock |
| ACPI/IRQ | RSDP/XSDT/RSDT, MADT, MCFG, FADT, HPET-Discovery; LAPIC/IOAPIC, kalibrierter LAPIC-Timer 250/1000 Hz, PIT-Fallback; PCI-INTx-Router (PIRQ → GSI → Vektor) mit echtem AHCI-IOC-Test |
| SMP | INIT/SIPI, Trampolin `0x8000`, Long Mode, Per-CPU/GS, 16-KiB-AP-Stacks, Reschedule-/Wake-/TLB-IPIs mit Ack |
| Scheduler | Kernel- und User-Threads, 64-KiB-Kernelstack, 20-Qwort-Kontextframe, Per-CPU-Run-Queues, Prioritäten 0–3, Quantum 2 Ticks, Präemption, Idle-Reaper |
| Prozesse | 16 Slots, PID/Parent/Exit-Code, UID/GID, Zustände FREE/RUNNING/ZOMBIE, ein User-Thread pro Prozess, `wait` mit 5-s-Timeout, sauberer Adressraum-Abbau |
| User Mode | GDT-User-Segmente `0x2B/0x33`, TSS-RSP0, SYSCALL/SYSRET, eigener Kernelstack je Thread, IRETQ-Einstieg, User-Fault beendet nur den Prozess |
| Adressräume | private PML4, kopierte Kernel-PDPT, User-Fenster `0x4000_0000..0x8000_0000`, 15 Stack-Seiten + Guard-Page, mmap/munmap, U/S + NX/W^X |
| Syscalls | `write`, `read`, `exit`, `getpid`, `yield`, `sleep` (blockierend), `mmap`, `munmap`, `spawn`, `wait`, `close`, `getuid`, `getgid`, `proc_list`; Zeigerprüfung, FD-Prüfung, `-1`-Fehler |
| ELF64 | strikter `ET_EXEC`/`EM_X86_64`-Loader, PT_LOAD, BSS, Alignment, Overlap, Entry, W^X; 3 malformed Images werden vor Allokation abgelehnt |
| User Runtime | freestanding C, eigener Linker-Script, Syscall-Wrapper, `puts`/`put_u64`, 30 ELF-Dateien (27 Anwendungen + 3 Negativ-Fixtures) |
| User-Apps | `init` (PID-1-Supervisor), `service` (Restart/Clean-Exit-Test), `ps`, `hello`, `info`, `id`, `memtest`, `syscall_test`, `spawn_test`, `multi`, `ush`, `isolation`, `sysbench`, `ring`, `sleepyield`, `exitstatus`, Sicherheits-Apps |
| Sprachen | C11; C++17 ohne libstdc++; Rust `no_std`; nativer Python-3-Subset-Interpreter (kein CPython) |
| Shell | `angelos` mit Line-Editor, History, Completion, Profilen, `user`, `users`/`su`/`fly` (`sudo`-Alias), `write`/`cat`/`rm` auf persistenten Dateien, `sched`, `smp`, `apic drift`, Heap/VM/ACPI-Diagnose |
| Benchmarks | TSC/PIT, memcpy, ALU, Frame-Alloc, Kontextwechsel/s, 100k-Syscall-Latenz, 60-s-Timer-Drift |

## Verifiziert (QEMU/OVMF, keine Hardware)

- `scripts/test.sh` definiert mit Block-/DMA-/Cache-Slice **193 Assertions**: finaler 2-vCPU-Lauf **193/193 PASS**, inklusive `block test` 16/16, NVMe-Host-Readback und `user parallel peak 2`. 4 vCPUs nach den Persistenzänderungen nicht wiederholt.
- `user test`: **15/15 PASS**, inklusive Ring-3-`CS=0x33` (`CPL=3`), Spawn/Wait,
  Isolation, Exit-Code 7, mmap, yield/sleep, UID/GID in `id` sowie C++, Rust
  und dem nativen Python-Subset.
- `users test`: **20 Checks**, darunter root/Angel-Konten, Passwort-Ablehnung,
  Lock/Unlock, Schutz von root und echten Home-Verzeichnissen.
- `scripts/test-persistence.sh`: **21/21 Checks über 4 Boots** für
  `mkdir`/`rmdir`, Dateiinhalt `hello angel` über einen Reboot, `rm`,
  `useradd`, Passwort-Tag, Lock-Status und `userdel`.
- `scripts/test-installer.sh`: **16/16 Checks**; installiert auf eine leere
  Zielplatte und bestätigt Verzeichnis sowie `useradd bob` nach einem Reboot.
- `su`/`fly`: Wechsel root→angel→bob→root mit maskierter Passworteingabe;
  `fly` als angel führt `passwd -s root` mit Root-Identität aus; `sudo` bleibt
  als Alias verfügbar und führt `useradd`/`passwd` als root aus. `passwd
  -s/-l/-u` verwaltet den Status.
- `user security`: Guard-Page, Stack-Overflow, Kernel-Speicherzugriff,
  RX-Schreibzugriff und drei malformed ELFs — **0 Fehler**.
- `user cleanup`: 8 Prozesse, **8 reaped, 0 Frame-Delta**.
- `user smp`: Ring-3-Prozess auf **AP 1**.
- `ush`: User-Shell startet `hello`/`info`/`memtest`, beendet sich.
- `apic drift 60`: **14 930 / 15 000 Ticks, 4 ‰ Fehler, PASS**.
- `sysbench`: 346–851 Zyklen/`getpid` (QEMU/TCG, lastabhängig, keine Hardware-Aussage).
- `sched bench`: Median 80 Kontextwechsel/s (2 vCPUs), früher 63/s (4 vCPUs).
- `sched steal`: Kernel-Pool-Work-Stealing; im 2-vCPU-Lauf 8/8 Worker fertig,
  1 tatsächlich auf der anderen CPU ausgeführt.
- `splash test`: **21/21 Renderer-/Font-/Banner-Checks PASS**.
- QEMU-Screenshot 1280x800: invertiertes Banner, Live-Boot-Log und
  `angelos:max>` gleichzeitig sichtbar (`build/splash-final.png`).
- **Rohabbild** `build/AngelOS-baremetal.img` (GPT/FAT32-ESP) bootet über den
  echten UEFI-Loader: separate `KERNEL.ELF`-Datei gelesen, `bootinfo` v2
  validation PASS, LAPIC/SMP aktiv, Shell
  antwortet; `shutdown` hält an.
- **Installer end-to-end**: `scripts/test-installer.sh` bootet den Installer,
  verweigert `install 0` (Boot-Medium), installiert auf eine leere 128-MiB-
  Zielplatte, verifiziert GPT/FAT32/Loader/`KERNEL.ELF` per Readback und bootet danach nur
  die Zielplatte bis `[ boot ] ready` und `root@angelos:/root#` — **PASS**
  (QEMU/OVMF, 2 vCPUs).
- PS/2-Tastatureingabe neben COM1 implementiert; noch nicht auf Hardware
  verifiziert.

Details: [TEST_REPORT_M3.md](docs/TEST_REPORT_M3.md) und
[STATUS.md](docs/STATUS.md).

## Bewusste Grenzen

- **Nur QEMU/OVMF**, keine echte Hardware, kein Secure Boot. Das Rohabbild ist
  für UEFI-Hardware gebaut, aber nicht darauf getestet.
- **M1:** BootInfo-/Loader-Split und Heap-Redzones sind implementiert und im
  Boot-Test verifiziert; eine Hardware-Bootzeit-Baseline fehlt. Der Boot-Test
  läuft über den echten UEFI-Loader und prüft die separate Dateizeile
  `[loader] file       KERNEL.ELF`, nicht ein kombiniertes Kernel-Image.
- SMEP/SMAP und per-CPU-TSS/RSP0 sind aktiv; ASLR/KASLR, Capabilities und
  IOMMU fehlen. Work-Stealing für Kernel-Pool-Threads ist implementiert;
  User-Thread-Migration, volles Load-Balancing und ein Dauerlast-Stresstest
  über mehrere CPUs sind noch offen.
- **Ein User-Thread pro Prozess**, kein Shared Memory/Join.
- Args/Env v1 und statische `ET_EXEC`-ELFs sind vorhanden; dynamische
  Bibliotheken und ein dynamischer Loader fehlen.
- **Kein vollständiges Dateisystem und keine User-Space-Datei-I/O:** `spawn`
  nutzt eingebettete Images; `read` ist nicht blockierend; FDs nur 0–2. Die
  Kernel-Shell hat persistente Dateien über `write`/`cat`/`rm` (16 Dateien,
  je 4096 Byte); es gibt aber kein AngelFS, keine asynchrone Request-Queue im
  Block-Layer, kein Rename, keine Zeitstempel, keine prozessweiten Dateideskriptoren,
  kein Mount/Unmount und keine Crash-Konsistenz. Konten, Homes,
  Verzeichnisse und diese Dateien sind persistent, wenn `AngelData` vorhanden
  ist; der Passwort-Tag bleibt ein Prototyp, kein sicherer Hash.
- **Keine vollständige Sicherheitszusage.** Die Tests belegen nur die
  dokumentierten Pfade.
- **Kein USB-HID, keine Maus, kein Netzwerk-/GPU-Treiber.** AHCI und NVMe
  laufen über einen synchronen 512-Byte-Block-Layer; NVMe unterstützt
  Read/Write/Flush auf einer Queue per Polling, aber kein Trim/Compare oder
  Multi-Queue. Die lokale Eingabe ist PS/2, auf einem USB-only-Board bleibt
  COM1 der Rückfallweg.
- **Kein Secure Boot:** Das Image ist unsigniert; im Firmware-Setup muss Secure
  Boot aus sein.
- **Installer nur für 512-Byte-Blöcke und ganze Platten:** 4K-native Ziele,
  Partitionserhalt, Dual-Boot und ein vollständiges Platten-Wipe fehlen; ESP
  und `AngelData` werden neu angelegt, Daten außerhalb können stehen bleiben.
  Ziele müssen mindestens 128 MiB groß sein.

Vollständig: [KNOWN_LIMITATIONS.md](docs/KNOWN_LIMITATIONS.md).

## Bauen, starten, prüfen

Voraussetzungen: `rustup` (stable), `qemu-system-x86_64`, OVMF (`ovmf`), `gcc`, `g++`;
für ein Splash-Asset zusätzlich Python 3 + Pillow (nur Buildzeit).

```bash
scripts/build.sh                        # Banner/Font + User-ELFs + Kernel-ELF + Loader + Installer
scripts/make-image.sh                   # GPT/FAT32-USB-Image mit Loader + KERNEL.ELF -> build/AngelOS-baremetal.img
scripts/make-installer.sh               # bootfähiges Installer-Image -> build/AngelOS-installer.img
scripts/test-installer.sh               # Installer -> Zielplatte -> Ziel-Boot + Persistenz, 16 Checks
scripts/test-persistence.sh             # mkdir/rmdir, write/cat/rm, useradd/passwd/userdel über echte Reboots
scripts/test-recovery.sh                # Primär-Superblock zerstören, Backup-Recovery über 2 Boots
scripts/run.sh                          # QEMU + OVMF, interaktiv
scripts/test.sh                         # headless Kernel-/Shell-Suite, 2 vCPUs
ANGEL_TEST_CPUS=4 scripts/test.sh       # 4 vCPUs
```

Ohne root holt `python3 scripts/fetch-emulator.py` QEMU/OVMF in ein lokales
Prefix; `run.sh`/`test.sh` laden es automatisch.

## Wichtige Shell-Kommandos

```text
user test           # 15 User-Checks inkl. C++/Rust/Python
user run hello_cpp  # C++17, freestanding ohne libstdc++
user run hello_rust # Rust no_std, eigener _start
user run python     # nativer Python-3-Subset-Interpreter
users list|test     # root/angel, UID/GID, echte Homes und Account-Invarianten
whoami | id | home  # aktuelle Shell-Identität
su [user]           # Shell-Identität wechseln (Passwort maskiert)
fly <command>       # ein Kommando als root ausführen (sudo)
sudo <command>      # Alias für fly
passwd [-s|-l|-u] [user]  # Passwortstatus ändern/sperren/entsperren
user security       # Fault-/ELF-Negativtests
user cleanup        # 8 Prozesse, Reaper, Frame-Leak
user smp            # User-Prozess auf AP 1
user run <name>     # hello/info/id/memtest/syscall_test/spawn_test/multi/
                    # isolation/sysbench/ring/sleepyield/exitstatus/ush
user run ush        # User-Shell; darin hello/info/memtest/exit
apic drift 60       # 60-s-Timer-Drift
sched test|steal|stats|bench
smp test|ipi|alloc
heap test|audit|trim
mem test|stress
vm test
splash info|test    # GOP-Framebuffer, Banner und Renderer-/Font-Selbsttest
block info           # gemeinsame AHCI/NVMe-512-Byte-Block-Schnittstelle
block test|stats     # Cache/DMA-/Fehlerpfad und I/O-Statistik
block queue          # Software-Tiefe 1 und NVMe-I/O-Tiefe
nvme info|test|write # NVMe Bring-up, LBA-0-Read, expliziter Write/Flush-Test
vfs format|inodes    # Formatversionen und live Inode-/Dentry-Tabelle
manager             # Network/Bluetooth/Disk/USB/Display/HDMI/DP-Inventar und Treibergrenzen
manager network|bluetooth|disk|usb|display|hdmi|displayport
```

## Aufbau

```
kernel/src/main.rs        Bootpfad
kernel/src/uefi.rs        UEFI-ABI
kernel/src/memmap.rs      Buddy, SMP-Frame-Lock
kernel/src/paging.rs      Kernel-/User-Paging, NX/W^X, private PML4
kernel/src/heap.rs        Slab + GlobalAlloc
kernel/src/smp.rs         AP-Bring-up, Per-CPU, IPIs
kernel/src/sched.rs       Threads, Scheduler, Kontextwechsel, Reaper
kernel/src/process.rs     Prozess-Tabelle, mmap/munmap, wait
kernel/src/elf.rs         ELF64-Validierung/Loader
kernel/src/syscall.rs     SYSCALL/SYSRET, Dispatcher, Zeigerprüfung
kernel/src/user.rs        Prozess-Spawn, Stack, User-Fault
kernel/src/shell.rs       angelos
kernel/src/splash.rs      GOP-Splash, RGBA-Renderer, Selbsttest
user/                     C-Runtime, 30 Images, Linker-Script, id, C++, Rust, Python-Subset
assets/boot/              optionales offizielles Banner-Asset (Banner.jpg wird invertiert)
assets/font/              13x15-Alpha-Font für die Live-Boot-Konsole
scripts/                  build/run/test, Splash-Konvertierung, Emulator-Bootstrap
docs/                     Status, Architektur, ABI, ADRs, Testbericht
```

## Dokumentation

- [Status / PROJECT_STATUS](docs/STATUS.md)
- [Prozessarchitektur](docs/PROCESS_ARCHITECTURE.md)
- [Syscall-ABI](docs/SYSCALL_ABI.md)
- [BootInfo und Loader-Split](docs/BOOTINFO.md)
- [ELF-Loader](docs/ELF_LOADER.md)
- [User-Runtime](docs/USER_RUNTIME.md) · [User-Manager](docs/USERS.md)
- [Native Sprachen](docs/LANGUAGES.md)
- [Memory](docs/MEMORY_MANAGEMENT.md) · [Scheduler](docs/SCHEDULER_DESIGN.md)
- [Boot-Splash](docs/BOOT_SPLASH.md)
- [Security](docs/SECURITY_MODEL.md)
- [Testbericht M3](docs/TEST_REPORT_M3.md) · [Testing Guide](docs/TESTING_GUIDE.md)
- [Installer](docs/INSTALLER.md) · [Bare-Metal-Image](docs/BAREMETAL.md)
- [Bekannte Grenzen](docs/KNOWN_LIMITATIONS.md)
- ADRs [0001](docs/adr/0001-uefi-native-boot.md)–[0023](docs/adr/0023-hci-over-uart.md)

## Bare Metal

`bash scripts/make-image.sh` erzeugt ein 96-MiB-GPT-Rohabbild mit FAT32-ESP,
`/EFI/BOOT/BOOTX64.EFI` und `/EFI/BOOT/KERNEL.ELF`. Es wird mit `dd` auf einen USB-Stick geschrieben; Secure
Boot muss aus sein. Anzeige, Boot-Log und PS/2-Shell sind lokal nutzbar, COM1
bleibt die Diagnose. Details und Grenzen: [docs/BAREMETAL.md](docs/BAREMETAL.md).

## Nächste Stufe

**M4 (Block-Layer + AngelFS)** gemäß [ROADMAP](docs/ROADMAP.md). Verzeichnisse,
Dateien, Dateiinhalte und Konten sind persistent; AHCI und NVMe nutzen einen
synchronen 512-Byte-Block-Layer mit NVMe-Write/Flush, DMA-Pool, Software-Cache
und Backup-Superblock-Recovery. Als Nächstes fehlen prozessweite
Dateideskriptoren, Mount/Unmount, AngelFS und Crash-Konsistenz. M5.1 liefert
bereits einen echten User-Space-Init/Supervisor und `ps`, aber die vollständige
M5-Abnahme braucht User-Space-Datei-Coreutils, Pipes/Redirection und ein
persistentes Root-Dateisystem. Die vollständige Roadmap M4–M8 ist **nicht**
abgeschlossen; der aktuelle Stand ist ein bootfähiges, lokal bedienbares System
mit persistenten Metadaten und einem einfachen persistenten Dateislice, aber
ohne vollständiges Dateisystem.
