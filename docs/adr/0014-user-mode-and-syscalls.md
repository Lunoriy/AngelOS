# ADR-0014 — Ring 3, SYSCALL/SYSRET und die Syscall-Grenze

**Status:** angenommen und implementiert (M3, November 2026), auf QEMU/OVMF
getestet.

## Kontext

Bis M2 lief jeder Thread in Ring 0. M3 verlangt echte User-Ausführung,
Privilegientrennung und einen stabilen Syscall-Einstieg, ohne User-Code im
Kernel auszuführen.

## Entscheidungen

1. **GDT mit User-Segmenten.** Kernel-Code/Data bleiben `0x08`/`0x10`,
   User-Data `0x2B`, User-Code `0x33`. Der TSS-Deskriptor bleibt `0x18`.
   User-Code ist DPL3, User-Data ist DPL3 und writable.
2. **TSS nur für RSP0.** x86-64 hat kein Hardware-Task-Switching. Der TSS
   liefert den Kernel-Stack für Interrupts aus Ring 3 und den IST1-Stack für
   den Double Fault. `ltr` wird einmal auf dem BSP ausgeführt.
3. **SYSCALL/SYSRET statt Software-Interrupt.** `EFER.SCE` wird gesetzt;
   `STAR` liefert Kernel-CS `0x08` und User-CS `0x33`; `LSTAR` zeigt auf
   `angel_syscall_entry`; `FMASK` löscht TF/IF/DF/AC. Der Einstieg wechselt
   sofort auf den Kernel-Stack des aktuellen Threads (`PerCpu.syscall_rsp`).
4. **User-RSP im Frame, nicht nur pro CPU.** Der Einstieg speichert die
   User-RSP zusätzlich im Syscall-Frame. Ein blockierter Syscall kann von
   einem anderen Thread überholt werden; ein reiner Per-CPU-Slot würde
   überschrieben. Dieser Fehler wurde mit `spawn_test`/`multi` reproduziert
   und behoben.
5. **Vollständiger Frame.** 15 GPRs plus RIP/RFLAGS/User-RSP werden auf dem
   Kernel-Stack gesichert. Der Rust-Dispatcher erhält einen Zeiger darauf.
6. **Zeigerprüfung vor Dereferenzierung.** `paging::user_range_ok` prüft die
   Prozess-PML4, das User-Fenster, Overflow, Mapping und Rechte. Längen sind
   auf 1 MiB begrenzt. Ungültige Zeiger liefern `-1`.
7. **Fehler beenden den Prozess, nicht den Kernel.** Ein User-#PF (Guard,
   U/S, NX, RX-Schreiben) ruft `handle_user_fault` und `sched::exit_code(-1)`;
   der Kernel bleibt bedienbar. Kernel-Faults bleiben fatal.
8. **Ein User-Thread pro Prozess** im ersten Slice. Die Trennung Prozess/Thread
   ist strukturell vorhanden; Mehr-Thread-Prozesse sind eine spätere
   Erweiterung.

## Konsequenzen

- Positiv: `ring` liest `CS=0x33` und `CPL=3`; `hello` und zehn weitere
  Programme laufen tatsächlich in Ring 3. `kernelaccess` und `codewrite`
  werden als User-Fault beendet, ohne den Kernel zu beschädigen.
- Positiv: `syscall_test` prüft gültige und ungültige Aufrufe; `sysbench`
  misst 346–851 Zyklen/Aufruf (QEMU/TCG, lastabhängig).
- Negativ: SMEP/SMAP sind nicht aktiv; der Kernel ist nicht CPU-seitig gegen
  versehentliche User-Zugriffe geschützt.
- Negativ zum Zeitpunkt dieser ADR: globaler TSS/RSP0. **Nachtrag
  (2026-11-20):** Per-CPU-TSS/GDT/RSP0/IST sind implementiert; der AP-User-Test
  ist grün. Ein Dauerlast-Stresstest mit zwei parallelen User-Prozessen fehlt.
- Negativ: keine dynamischen ELFs, kein vollständiges Dateisystem;
  Argumente/Env sind inzwischen als `SYS_SPAWN_ARGS` vorhanden. **Nachtrag
  (2026-11-20):** Die Kernel-Shell hat einen persistenten `ANGELFIL`-Dateislice
  (`write`/`cat`/`rm`), aber User-Prozesse haben weiterhin keine Datei-FDs und
  es gibt kein AngelFS.

## Evidenz

- `ring: cs=51 CPL=3 PASS`.
- `syscall: write PASS`, `invalid number/pointer/W+X PASS`.
- `[user] fault ... cr2=0x4fff0000`, `0x100000`, `0x40000180`; jeweils
  `killed safely: PASS`.
- `[user] security summary 0 failures: PASS`.
- Damals 59 Assertions in `scripts/test.sh` mit 2 und 4 vCPUs PASS;
  aktuell 193 Assertions auf 2 vCPUs PASS (4-vCPU-Lauf nach Persistenz offen).
