# ANGEL TEST REPORT — M2/M3

> **Historischer Bericht (19. November 2026).** Die 59 Assertions unten sind
> der damalige M3-Slice. Aktueller Stand: **193 Assertions auf 2 vCPUs PASS**,
> persistente Verzeichnisse/Konten auf `AngelData`, Installer mit getesteter
> Zielplatte. Maßgeblich ist `STATUS.md`.

**Datum:** 19. November 2026
**Target:** QEMU/OVMF, x86-64, `-machine q35 -m 512M -cpu max`
**Kernel:** 4 364 288 Byte, SHA-256
`703f979cc94e4b230e7d98c51e2852b5742c989ec192711768597f2fa98528f2`
**User-Images:** 23 ELF-Dateien in `build/user/`
**Hardware:** **keine**. Alle Ergebnisse sind Emulation.

## 1. Reproduktion

```bash
export PATH="$HOME/.cargo/bin:$PATH"
bash scripts/build.sh
bash scripts/test.sh                       # 2 vCPUs
ANGEL_TEST_CPUS=4 bash scripts/test.sh     # 4 vCPUs
```

Der Test bootet OVMF, tippt echte UART-Kommandos und prüft 59 Assertions im
seriellen Log. `timeout` beendet QEMU nach dem absichtlichen `fault`-Halt.

## 2. Ergebnis

| Lauf | Ergebnis |
| --- | --- |
| 2 vCPUs | **PASS**, 59/59 Assertions |
| 4 vCPUs | **PASS**, 59/59 Assertions |

Beide Läufe prüfen zusätzlich:

```
[user] summary 11 checks, 0 failures: PASS
ring: cs=51 CPL=3 PASS
[user] security summary 0 failures: PASS
user        malformed ELF (w+x) rejected: WriteExecute: PASS
[user] cleanup    8 processes, 8 reaped, frames 117294 -> 117294 (delta 0), 0 failures: PASS
[user] smp        Ring-3 process on AP 1: PASS
angel-ush:
ush> Hello AngelOS! from Ring 3
[user] ush PASS
```

## 3. M3-EinzelEvidenz

### 3.1 Ring 3 ist echt

```
ring: cs=51 CPL=3 PASS
```

`51` ist `0x33`, der User-Code-Selector. Der Test liest `CS` im User-Programm
und prüft `(cs & 3) == 3`; es ist keine hartcodierte Kernel-Ausgabe.

### 3.2 Syscalls

```
syscall: write PASS
syscall: invalid number/pointer/W+X PASS
[user] syscall_test PASS
sysbench: getpid 100000 calls, cycles/call 366
```

Die Zahl schwankt mit QEMU/TCG (beobachtet 346–851 Zyklen/Aufruf). Sie ist
keine Hardware-Latenz.

### 3.3 Prozesse, Exit-Codes, Cleanup

```
spawn: child pid=2
spawn: wait PASS
exitstatus: child status 7 PASS
[user] cleanup    8 processes, 8 reaped, frames 117294 -> 117294 (delta 0), 0 failures: PASS
```

Der Cleanup-Test zeigt: acht vollständige Adressräume wurden zerstört, ohne
einen einzigen Frame zu verlieren.

### 3.4 Isolation

```
isolation: separate address spaces PASS
```

Eltern und Kind mappen dieselbe virtuelle Adresse, schreiben unterschiedliche
Werte; das Kind kann den Elternwert nicht ändern. Zusätzlich besitzen beide
eine eigene PML4; die gemeinsame VA ist nur dieselbe Zahl, nicht dieselbe
physische Seite.

### 3.5 Sicherheits-Faults

```
[user] fault     vector 14 error=0x6 rip=0x400001b2 cr2=0x4fff0000 pid=1
[user] security fault killed safely: PASS
[user] fault     vector 14 error=0x6 rip=0x400001b2 cr2=0x4fff0fa8 pid=1
[user] security stackoverflow killed safely: PASS
[user] fault     vector 14 error=0x5 rip=0x400001a5 cr2=0x100000 pid=1
[user] security kernelaccess killed safely: PASS
[user] fault     vector 14 error=0x7 rip=0x400001a8 cr2=0x40000180 pid=1
[user] security codewrite killed safely: PASS
```

- `0x4fff0000` = Guard-Page.
- `0x100000` = Supervisor-Kernel-Speicher.
- `0x40000180` = RX-Code.
- Jeder Fault beendet nur den Prozess; die Shell antwortet danach weiter.

### 3.6 Elf-Ablehnungen

```
user        malformed ELF (truncated) rejected: TooShort: PASS
user        malformed ELF (magic) rejected: BadMagic: PASS
user        malformed ELF (w+x) rejected: WriteExecute: PASS
```

### 3.7 SMP-User

```
[user] smp        Ring-3 process on AP 1: PASS
```

Der Prozess wird auf CPU 1 gespawnt, läuft dort in Ring 3 und wird von der
BSP-Shell abgewartet. Das ist echter SMP-User-Scheduling-Test, kein
CPU-0-Fallback.

### 3.8 User-Shell

```
angel-ush: type hello, info, memtest, exit
ush> Hello AngelOS! from Ring 3
ush> angel-info: pid=2 ring=3
[user] ush PASS
```

## 4. M2-EinzelEvidenz

| Prüfung | 2 vCPUs | 4 vCPUs |
| --- | --- | --- |
| APs online | 1/1 | 3/3 |
| `[sched] threads` | 2/2 exited, 31 Switches | 4/4 exited, 35 Switches |
| `[smp] ipi` | resched 1/1, wake 1/1, tlb 1/1, 548 µs | resched 3/3, wake 3/3, tlb 3/3, 5545 µs |
| `[smp] parallel` | PASS | PASS |
| `[smp] alloc` | PASS, 0 Fehler | PASS, 0 Fehler |
| `[sched] bench` | 80 / 86 / 80, Median 80/s | Median 63/s (früherer Lauf) |

Die Zahlen sind QEMU/TCG und variieren. Die Aussage ist die funktionale
Prüfung, nicht ein Performance-Rekord.

## 5. SMP-User-RSP0-Regression

Ein voller 4-vCPU-Lauf blieb bei `user smp` nach `angel-info: pid=` stehen. Die
Ursache war der **eine globale TSS.RSP0**: Beim Zurückschalten auf den
BSP-Shell-Kernelthread wurde RSP0 auf den Shell-Stack gesetzt, während der
Ring-3-Prozess auf AP 1 noch lief. Der nächste Timer-Interrupt aus Ring 3
landete dadurch auf dem falschen Kernelstack.

Der Scheduler setzt RSP0 jetzt nur noch beim Wechsel auf einen User-Thread;
Ring-0-Interrupts benutzen RSP0 nicht, und ein Kernelthread-Wechsel darf den
Wert eines parallel laufenden User-Threads nicht überschreiben. Danach lief
`user smp` dreimal hintereinander PASS, anschließend der vollständige
59-Assertion-Lauf mit 4 und 2 vCPUs.

Nachtrag (20. November 2026): Per-CPU-TSS/GDT/RSP0/IST sind inzwischen
implementiert; `user smp` läuft als Ring-3-Prozess auf AP 1; `user parallel`
meldet peak 2/2 bzw. 4/4 aktive Ring-3-Prozesse. **Weiterer Nachtrag
(20.11.2026):** Der aktuelle Gesamtlauf meldet 193 Assertions auf 2 vCPUs PASS;
Verzeichnisse und Konten sind persistent auf `AngelData`, der Installer wurde
mit zwei Boots der Zielplatte getestet. Kernel-Pool-Work-Stealing ist
implementiert (`sched steal`); ein Dauerlast-Stresstest und User-Thread-
Migration bleiben offen.

## 6. PIT-Fallback

Der finale 4-vCPU-Lauf kalibrierte den LAPIC-Timer erfolgreich. Zusätzlich wurde
der Fallback explizit geprüft:

```
angelos:max> apic pit
[apic] source      PIT | 250 Hz (forced fallback)
angelos:max> user test
...
[user] summary 11 checks, 0 failures: PASS
```

Damit ist der PIT nicht nur ein Bootstrap-Timer, sondern ein
scheduler-fähiger Fallback. Der Kernel versucht die LAPIC-Kalibrierung bis zu
dreimal, bevor er ehrlich auf PIT zurückfällt.

## 7. Timer-Drift (M1-Rest)

```
angelos:max> apic drift 60
[apic] drift       60 s, 14930 ticks, expected 15000, measured 248833 Hz, error 4 permille: PASS
```

Gemessen mit dem TSC gegen die LAPIC-Tickzählung. 4 ‰ Abweichung über 60 s;
Toleranz im Test 50 ‰.

## 8. Build

```
[build] profile  release
[build] kernel   .../angelos.efi (4364288 bytes)
[user] built 23 ELF images in .../build/user
```

Der Build ist warnungsfrei. Die Reproduzierbarkeit über zwei identische Builds
wurde in früheren Slots geprüft; für diesen Stand ist der obige Hash der
referenzierte Build.

## 9. Boot-Banner und Live-Konsole

`Banner.jpg` wird zur Buildzeit invertiert (weiße Grafik auf Schwarz) und vor
`ExitBootServices` als Banner oben gezeichnet. Unter dem Banner richtet der
UEFI-Teil die Live-Konsole ein; jedes Byte der seriellen Ausgabe wird dorthin
gespiegelt. Nach dem CR3-Wechsel mappt der Kernel die GOP-Fläche uncached.

Renderer-/Font-/Banner-Selbsttest (Teil der 59 Assertions):

```
[ gop  ] framebuffer  0xc0000000 1280x800 stride 1280 format 1 (BGR)
[ gop  ] splash       1672x595 white-on-black banner | live boot console
[ gop  ] runtime      framebuffer mapped for live console: yes
angelos:max> splash test
[splash] self-test    21 checks, 0 failures: PASS
```

Visuelle QEMU/OVMF-Prüfung (`build/splash-final.png`, 1280x800):

- Das invertierte Banner ist oben sichtbar; die Wortmarke ist weiß, der
  Hintergrund schwarz.
- Die letzten Boot-Zeilen, Profil, Bootzeit, `Kernel initialization successful.`
  und `angelos:max>` sind gleichzeitig sichtbar; die Shell löscht die Konsole
  beim Start nicht mehr.
- `build/splash/banner-inverted.png` bestätigt die Invertierung.
- Ein 1280x800-Screenshot zeigt die Live-Konsole und das Banner; der Test
  verwendet dafür das Produktionsbanner.

Zusätzlich wurde das GPT-/FAT32-Rohabbild als echtes Blockgerät gebootet:
`version` antwortet und `shutdown` hält die CPU an. Physische Hardware bleibt
ungetestet.

## 10. Nicht geprüft / Grenzen

- **Keine echte Hardware.** QEMU/OVMF kann Firmware-, Timing- und
  Speicherlayout-Unterschiede nicht ersetzen.
- **Keine SMEP/SMAP-Tests** zum Zeitpunkt dieses M3-Berichts; T7a hat beide
  nachgerüstet, siehe `STATUS.md` und ADR-0019.
- **Kein Multi-Thread-Prozess**, kein Thread-Join, kein Shared Memory.
- **Kein per-CPU-TSS** zum Zeitpunkt dieses Berichts; inzwischen implementiert
  (Nachtrag oben). Ein paralleler User-Dauerlasttest fehlt weiterhin.
- **Keine Argumente/Umgebungsvariablen**, keine dynamischen ELFs.
- **Kein Langzeit-/Fuzz-Test** über die 59 Assertions hinaus.
- **Kein GDB-Attach** in dieser Umgebung.
- Der `fault`-Test beendet die Shell absichtlich; deshalb akzeptiert das
  Harness QEMU-Exit 124.
