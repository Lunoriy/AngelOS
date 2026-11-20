# AngelOS! — Testing Guide

## 1. Teststufen

| Stufe | Was | Werkzeug | Stand |
| --- | --- | --- | --- |
| 1 | Kompilierung, Warnungsfreiheit | `cargo build` / `scripts/build.sh` | PASS |
| 2 | Headless-Boot + Shell + User-Space | `scripts/test.sh` über den echten UEFI-Loader (QEMU/OVMF, echte UART-Eingabe) | **193 Assertions, 2 vCPUs PASS**; 4-vCPU-Lauf offen |
| 3 | Exception-Pfad | `fault` (Kernel) und `user security` (User) | PASS |
| 4 | Host-Unit-Tests für reine Logik | `cargo test` | geplant |
| 5 | Fault-Injection | Guard-Page, Stack-Overflow, Kernel-Zugriff, RX-Schreiben, W+X-ELF, ungültige Syscalls | PASS (User); Kernel-Faults bewusst fatal |
| 6 | SMP-Konfigurationen | `ANGEL_TEST_CPUS=2/4` | PASS |
| 7 | Last/Stress | `mem stress`, `smp alloc`, `user cleanup`, `sched bench` | PASS |
| 8 | Bare Metal | GPT-Rohabbild über OVMF-Blockgerät | Boot PASS; physische Hardware **nicht getestet** |

**Grundsatz:** Ein Test muss eine beobachtbare Zusage prüfen. „Ist nicht
abgestürzt" ist kein Test. Jede Zahl in `TEST_REPORT_M3.md` ist aus einem
konkreten Lauf.

## 2. Boot-Test

```bash
export PATH="$HOME/.cargo/bin:$PATH"
bash scripts/test.sh
ANGEL_TEST_CPUS=4 bash scripts/test.sh
```

Persistenz und Installer werden separat und mit echten Reboots geprüft:

```bash
bash scripts/test-persistence.sh   # mkdir/rmdir, write/cat/rm, useradd/passwd/userdel über 4 Boots
bash scripts/test-installer.sh     # Installer + 2 Boots der Zielplatte, inkl. mkdir und useradd
bash scripts/test-recovery.sh      # primären Superblock zerstören, Backup-Recovery über 2 Boots
```

Ablauf:

1. `scripts/build.sh` konvertiert den Splash (falls vorhanden), baut
   `build/user/*.elf`, dann das `x86_64-unknown-none`-Kernel-ELF und den
   UEFI-Loader; anschließend liegen `BOOTX64.EFI` und `KERNEL.ELF` als zwei
   getrennte Dateien in `build/esp/EFI/BOOT/`.
2. QEMU startet OVMF; der Loader liest `\EFI\BOOT\KERNEL.ELF` über das
   UEFI-Dateisystem, lädt den Kernel nach `0x0400_0000`, übergibt `BootInfo` v2
   und ruft `ExitBootServices`. Der Kernel übernimmt die Maschine.
3. Das Harness tippt über die emulierte UART Kommandos und wartet mit
   großzügigen `sleep`-Reserven.
4. Es prüft 192 feste Zusagen im ANSI-bereinigten Log und dass kein `FAIL` vorkommt.
   `user parallel` prüft zusätzlich die beobachtete gleichzeitige Ring-3-Ausführung
   auf allen Online-CPUs; jeder `sleepyield`-Prozess wartet dafür real 2 s
   (kürzer als das 5-s-Timeout des synchronen `wait`), damit die Überlappung
   nicht von der Harness-Taktung abhängt.
   M5.1-Assertions prüfen die komplette `init`-Sequenz (PID 1, Kinder-PID 2,
   Exit 1, Restart, drei Heartbeats, Exit 0, long-lived) sowie `ps` mit
   `pid=1 ... name=init` und `pid=2 ppid=1 ... name=service`.
   Darunter sind C++/Rust-`no_std`-Smoke-Tests und die Python-Subset-Ausgabe
   (`sum = 15`, `arithmetic OK`, `self-test PASS`).
   Dazu gehören `users`, `su angel`, `fly` mit richtigem Passwort, `sudo` mit
   falschem Passwort, `passwd -s`, `useradd`/`passwd`/`userdel` sowie
   `user run id` als root und als `bob`.
   Vor dem Boot startet ein HCI-Testcontroller auf einem Unix-Socket; QEMU
   verbindet ihn mit COM2. Der Controller ist ein Testdouble, kein Radio.
   Zusätzlich prüft `manager` die Inventarzeilen für Netzwerk, Bluetooth,
   Disk, USB, Display und HDMI/DP; die Treibergrenzen bleiben explizit.
   Der Test hängt eine separate 8-MiB-NVMe-Platte mit bekanntem LBA-0-Payload
   an und prüft `nvme test`, `block info`, `block test` (Cache/DMA/Fehler),
   `block queue`, den expliziten `nvme write`-Write/Flush/Readback-Test sowie
   die NVMe-Managerzeile.
   Die Passwörter werden über maskierte Prompt-Eingaben gesendet und stehen
   nicht in der Shell-Historie; der Testlog enthält nur `*`-Masken.
5. `fault` steht **am Ende**, weil es die Shell absichtlich anhält; QEMU wird
   dann per `timeout` beendet (Exit 124 ist erwartet).

### Wichtige Assertions

| Assertion | Zusage |
| --- | --- |
| `[loader] file       KERNEL.ELF` | Loader liest die separate Kerneldatei von der ESP |
| `[loader] kernel`, `at 0x4000000, entry 0x4000000` | separates Kernel-ELF geladen, Entry aus dem ELF |
| `[loader] bootinfo`, `[loader] jump` | BootInfo-v2-Handoff inkl. `kernel_entry` und RDI-Sprung |
| `AngelOS!`, `Kernel initialization successful.` | Image gebootet |
| `firmware released` | `ExitBootServices` durch den Loader |
| `own IDT, PIC remapped` | eigene IDT |
| `own ring-0 code/data descriptors` | GDT |
| `double-fault stack, active` | TSS/IST1 |
| `exception 3 (breakpoint)` + fataler Halt | Exception-Entry |
| `self-test    8 frames written and verified: PASS` | Frame-Allocator |
| `NX/W^X active`, `text RX`, `NX/W^X: 9 checks: PASS` | Kernel-W^X |
| `GlobalAlloc: Box, Vec`, `[heap] self-test`, `checks: PASS` | Heap (50 Checks, inkl. Redzone-Korruption) |
| `[splash] self-test    21 checks, 0 failures: PASS` | GOP-Renderer: Formate, Alpha, Zentrierung, Skalierung, Font, Banner-Geometrie |
| `MADT cpus=`, `APs online 1/1` bzw. `3/3` | ACPI + AP-Start |
| `[ core ] bootinfo validated`, `bootinfo ... entry=... validation: PASS` | BootInfo v2: Capture/Validierung inkl. Entry-Range nach Handoff |
| `memory map re-parsed from handoff` | Speicherkarte wird aus BootInfo neu klassifiziert |
| `[smp] parallel`, `[smp] alloc`, `[smp] ipi` | SMP |
| `[apic] irq ... ISA IRQ0 -> GSI` | echter IOAPIC-Routing-Test |
| `[irq] vectors     0x60-0xfe` | Vektor-Allocator und Geräte-Router |
| `[irq] alloc ... 159 vectors allocated ... reuse=yes unique=yes: PASS` | Exhaustion/Free/Reuse des Vektor-Allocators |
| `[irq] ahci ... GSI 16 ... 1 interrupt(s), sector read=yes: PASS` | echter AHCI-INTx/IOC-Interrupt über PIRQ/IOAPIC |
| `[block] device    ahci`, `[block] device    nvme` | gemeinsamer AHCI/NVMe-Block-Layer, 512-Byte-Sektoren |
| `[block] self-test  16 checks, 0 failures: PASS` | Cache-Pfad, DMA-Leases, DMA-Erschöpfung und Out-of-Range |
| `[block] queue      software depth 1`, `nvme io depth 4`, `async no` | ehrliche Queue-Grenze, kein asynchroner Manager |
| `[vfs] format    dir v1 | files v1 | accounts v1` | Formatversionen und Backup-Superblöcke |
| `[vfs] inode     ino ppid type  name` | live Inode-/Dentry-Tabelle |
| `[nvme] write`, `write/readback LBA 1: PASS` | NVMe-Write, Flush, Readback, 0 Mismatches |
| `[test] LBA 1 pattern: PASS` | unabhängige Host-Prüfung der QEMU-Rohplatte nach dem Write/Flush |
| `[apic] oneshot ... HPET ... PASS` | One-Shot-Clockevent mit HPET-Zeitbasis |
| `[sched] threads`, `[sched] steal`, `[sched] bench` | Scheduler und Kernel-Thread-Work-Stealing |
| `ANGEL ULTRA LOW LATENCY active`, `tick 1000 Hz` | Profil |
| `[user] summary 15 checks, 0 failures: PASS` | 15 User-Programme inklusive Sprachen |
| `ring: cs=51 CPL=3 PASS` | echte Ring-3-Ausführung |
| `[user] security summary 0 failures: PASS` | User-Faults, Kernel-Zugriff, RX, bad ELFs |
| `[user] cleanup` | 8 Prozesse reaped, 0 Frame-Leak |
| `args: argc=3 ... env[0]=ANGEL=1: PASS` + `argspawn PASS` | argv/envp-Syscall und Stack-ABI |
| `[user] smp ... AP 1: PASS` | User-Prozess auf AP |
| `[vfs] self-test 40 checks, 0 failures: PASS` | VFS-Baum, Rechte und Datei-Roundtrip |
| `[vfs] write`, `[vfs] cat`, `hello persistent file` | Datei anlegen, Inhalt schreiben und wieder lesen |
| `[vfs] entry     filecheck` | Datei erscheint als `file` mit Größe im Verzeichnis |
| `[vfs] rm`, `[vfs] error cat ... file does not exist` | Datei entfernen, danach sauberer Fehler |
| `[users] fly       authenticated ...` | Passwortgeprüfte Root-Elevation |
| `[users] passwd    bob: unlocked, password set` | Passwort-Manager-Status |
| `angel-ush:` + `ush> Hello` + `[user] ush PASS` | User-Shell |
| `command not found: nonsense` | Shell-Fehlerpfad |

## 3. Manuelle Kommandos

```text
user run <name>       # ein Image synchron starten
write <path> [text...] # persistente Datei anlegen/überschreiben (max. 4096 Byte)
cat <path>             # persistente Datei lesen
rm <path>              # persistente Datei entfernen
user test             # 15 Checks (hello, info, memtest, syscall_test,
                      # spawn_test, multi, isolation, sysbench, ring,
                      # sleepyield, exitstatus)
user security         # Guard, Stack-Overflow, Kernel-Zugriff, RX,
                      # 3 malformed ELFs
user cleanup          # 8 Prozesse, Reaper, Frame-Delta
user smp              # info auf AP 1
user bench            # sysbench
fly id                # ein Kommando als root (Passwort des aktuellen Users)
passwd -s [user]      # Lock-/Passwortstatus
passwd -l <user>      # Konto sperren (root)
passwd -u <user>      # Konto entsperren (root; Passwort muss gesetzt sein)
user badelf           # nur ELF-Ablehnungen
user run argspawn     # spawn_args: argc/argv/envp
bootinfo              # BootInfo v2, Kernel-Entry, Map-Reparse, Validierung
apic route            # ISA IRQ0 über GSI 2, bounded IOAPIC-Test
irq info              # Vektor-Allocator, PIRQ-Register, aktive Routen
irq alloc             # 159 Vektoren, Exhaustion/Free/Reuse
irq test              # AHCI-INTx -> GSI 16 -> Vektor 0x60, echter IOC-Interrupt
apic oneshot          # ~10-ms-LAPIC-One-Shot, periodischen Tick wiederherstellen
apic drift 60         # 60-s-Timer-Drift gegen TSC
block info             # AHCI/NVMe-Block-Layer, Sektorgröße und Verfügbarkeit
block test             # Cache-Miss/Hit/Invalidate, DMA-Leases, Out-of-Range (read-only)
block stats            # Reads/Writes/Flushes, Cache-Hits, Fehler, DMA-Belegung
block queue            # Software-Tiefe 1, NVMe-I/O-Tiefe 4, async no
nvme test              # NVMe-Controller und LBA-0-Read
nvme write             # destruktiver 512-Byte-Write/Flush/Readback-Test auf LBA 1
vfs format             # Dir/Datei/Account-Formatversionen und Backup-Superblöcke
vfs inodes             # live Inode-/Dentry-Tabelle (Ino, PPID, Typ, Name)
sched test / steal / stats / bench
smp test / ipi / alloc
heap test / audit / trim
mem test 8 / stress 100000
vm test
splash info / test     # Framebuffer, Banner / Renderer-/Font-Selbsttest
```

`user run fault`/`stackoverflow`/`kernelaccess`/`codewrite` enden absichtlich
mit einem User-Fault und Rückgabestatus `-1`; sie sind **keine** erfolgreichen
`user run`-Läufe. Deshalb nutzt `user security` den erwarteten Status.

## 4. Was der Test nicht prüft

- Echte Hardware, Secure Boot, UEFI-Runtime.
- SMEP/SMAP-Fault-Recovery (aktiv, aber ein absichtlicher Verstoß ist fatal);
  ASLR/KASLR, IOMMU.
- Mehrere Threads in einem Prozess, Shared Memory, Thread-Join.
- Ein Langzeit-/Dauerlast-Stresstest mit zwei gleichzeitigen User-Prozessen auf BSP und AP; `user parallel` prüft die beobachtete Gleichzeitigkeit, `user smp` einen Ring-3-Prozess auf AP 1. Per-CPU-TSS/RSP0 sind vorhanden.
- Argumente/Umgebungsvariablen, dynamische ELFs, Dateisystem, Netzwerk.
- Langzeit-/Fuzz-/Seitenkanal-Tests.
- Echte physische Anzeige; Banner/Konsole nur per QEMU/OVMF-Screenshot und
  Rohabbild-Boot geprüft. Die Hardware-Anzeige ist nicht verifiziert.
- PS/2-Scancodes werden nicht automatisiert getestet; der Harness nutzt COM1.
- History-Pfeiltasten und Tab-Completion (nur manuell).
- HPET als aktive Clockquelle, x2APIC, MSI/MSI-X.
- PCI-INTx nur für Root-Bus-Geräte; kein Brücken-Swizzle, keine Shared-IRQs,
  keine IRQ-Affinität. `irq test` prüft genau eine AHCI-Completion.
- Speicher über 1 GiB, mehr als 8 vCPUs.

## 5. Fehleranalyse

- Vollständiges Log: `build/serial.log` (ANSI), `build/serial-clean.log`.
- Hängt der Boot: zuerst `timeout`/OVMF-Startzeit, dann die letzte Zeile prüfen.
- User-Fault: `[user] fault vector ... error ... rip ... cr2 ... pid`.
  `cr2` nennt die Adresse; `error` zeigt Present/Write/User.
- Kernel-Fault: intentional fatal; Frame/Register werden ausgegeben.
- Bei einem hängenden User-Test prüfen, ob ein Frame-Lock/Heap-Lock noch
  gehalten wird. Der `FrameIrq`-Guard ist die erste Stelle bei
  Timer-/Reaper-Interleaving.
- `user cleanup` mit Frame-Delta ≠ 0 ist ein Leak; `user security` mit
  Status ≠ -1 ist ein fehlgeschlagener Fault-Test.

## 6. Messungen

- `sched bench`: 3 Samples à 50 ms, Median; QEMU/TCG.
- `sysbench`: 100 000 `getpid`; Zyklen/Aufruf; QEMU/TCG.
- `apic drift 60`: TSC gegen Tickzähler; Toleranz 50 ‰.
- Änderungen > 10 % untersuchen; QEMU-Zahlen sind keine Hardware-Aussage.
- Für Reproduzierbarkeit: gleiche QEMU-Version, gleiche vCPU-/RAM-Zahl,
  gleiches Profil.

## 7. Tests erweitern

1. Neue User-App in `user/`, in `scripts/build-user.sh` aufnehmen.
2. In `elf.rs` einbetten, in `user::image` registrieren.
3. In `user test` oder `user security` aufnehmen.
4. Wenn die Ausgabe stabil ist, in `scripts/test.sh` eine Assertion ergänzen.
5. Immer den Erwartungsfall **und** den Fehlerfall testen.
6. Keine Assertion auf eine zufällige Benchmark-Zahl; funktionale Strings
   prüfen.
