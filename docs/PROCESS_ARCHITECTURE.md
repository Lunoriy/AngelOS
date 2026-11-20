# ANGEL PROCESS — Prozess- und Thread-Architektur

**Status:** implementiert (M3), auf QEMU/OVMF getestet. Ein Prozess besitzt heute
genau einen User-Thread. M5.1 startet `init` als PID 1 und `service` als echtes
Kind; `ps` liest die Tabelle über Syscall 14.

## 1. Trennung von Prozess und Thread

| Objekt | Verantwortung | Code |
| --- | --- | --- |
| **Prozess** | PID, Elternbeziehung, Exit-Status, Adressraum, FD-Maske, mmap-Cursor | `kernel/src/process.rs` |
| **Thread** | Kernel-Stack, gespeicherter Interrupt-/Syscall-Kontext, Priorität, Quantum, CPU-Bindung, User-Flag, Prozessindex | `kernel/src/sched.rs` |

Der Scheduler kennt nur Threads. Ein User-Thread trägt zusätzlich
`process: usize` und `user: bool`; nur diese Threads wechseln nach Ring 3.
Kernel-Threads (Shell, Idle, AP-Worker) haben keinen Prozess-Slot.

### M5.1-Prozessbaum

```
Kernel-Shell (Kernel-Thread, kein Prozess-Slot)
  └─ init        PID 1, PPID 0, Ring 3, Supervisor
       └─ service  PID 2, PPID 1, Ring 3, Test-Service
ps                eigener Ring-3-Prozess; liest nur den Kernel-Snapshot
```

`init` läuft als erster Ring-3-Prozess und bleibt als Supervisor am Leben.
Ein Prozess-Slot ist auf 16 Einträge begrenzt; `ps` liefert höchstens 16
`process::Info`-Einträge (36 Byte, `repr(C)`).

## 2. Prozess-Tabelle

- 16 statische Slots (`MAX_PROCESSES = 16`); `pid = slot_index + 1`.
- Zustände: `FREE`, `RUNNING`, `ZOMBIE`.
- Felder: `pid`, `parent`, `state`, `exit_code`, `root` (PML4), `thread_id`,
  `next_mmap`, `fds` (Bitmaske 0–2), `name[16]`, `uid`, `gid`.
- `uid`/`gid` werden beim Spawn gesetzt: Kernel-Shell-Dienste laufen als root,
  Syscall-Spawns erben die Credentials des Elternprozesses. `SYS_GETUID` und
  `SYS_GETGID` lesen sie im Ring 3; es gibt noch keine dateibasierte
  Rechteprüfung durch den VFS; Dateiinhalte fehlen weiterhin.
- Die Reservierung erfolgt per CAS `FREE → RUNNING`, damit zwei CPUs nicht
  denselben Slot belegen.
- Nach `wait` wird der Slot wieder `FREE`; die PID kann später wiederverwendet
  werden. Das ist zulässig, weil ein Elternprozess nach `wait` keine Referenz
  mehr auf die PID hat.

## 3. Lebenszyklus

```
spawn(name, parent [, argv, envp])
  ├─ ELF validieren (vor jeder Allokation)
  ├─ private PML4 erzeugen
  ├─ PT_LOADs laden, BSS nullen, Rechte setzen
  ├─ User-Stack + Guard-Page aufbauen; Strings/Arrays unten, argc/argv/envp oben
  ├─ Prozess-Slot reservieren
  └─ User-Thread in die Run-Queue der aktuellen CPU legen

Kind läuft in Ring 3
  ├─ Syscall `exit(code)` oder User-Fault
  ├─ `mark_exit`: state = ZOMBIE, exit_code = code
  └─ Thread wechselt zum Idle-Thread; Thread wird auf die Zombie-Liste gesetzt

Elternprozess `wait(pid)`
  ├─ prüft, dass pid ein direktes Kind ist
  ├─ wartet mit `interrupts::idle` bis ZOMBIE (5-s-Timeout)
  ├─ liest exit_code
  └─ setzt den Slot auf FREE

User-Thread `sleep(ms)`
  ├─ setzt STATE_BLOCKED + TSC-Deadline, verlässt die Run-Queue
  ├─ Timer weckt ihn in die Per-CPU-Queue
  └─ läuft nach dem nächsten Switch weiter

Idle-Reaper
  ├─ entfernt den Zombie-Thread
  ├─ zerstört dessen privaten Adressraum
  └─ gibt Thread und Stack frei
```

Wichtig: Der Elternprozess gibt **nur den Prozess-Slot** frei. Der
Adressraum wird ausschließlich vom Idle-Reaper zerstört, weil ein laufender
Thread seinen eigenen Stack und seine Seitentabellen nicht freigeben darf.
`user cleanup` prüft, dass nach acht Prozessen 8/8 reaped sind und die
Frame-Zahl unverändert bleibt.

## 4. Eltern/Kind und Exit-Codes

- `parent = 0` bedeutet: vom Kernel-Shell gestartet.
- `wait` akzeptiert nur direkte Kinder; ein fremder Prozess erhält `-1`.
- Exit-Code ist ein `i32`; `-1` ist auch der Fehlerwert für einen User-Fault.
- `exitstatus` startet `exitcode`, das `7` zurückgibt, und prüft `wait == 7`.
- Fehlgeschlagene ELF-Validierung, OOM oder ein unbekannter Image-Name liefern
  `None`; es entsteht kein Prozess-Slot und kein Adressraum.
- `SYS_SPAWN_ARGS` ergänzt den bestehenden `spawn`-ABI um maximal 8 argv- und
  8 envp-Einträge (je 128 Byte). Ohne Argumente bleibt der Bootstrap bei
  `argc=0`, `argv=NULL`, `envp=NULL`.

## 5. Adressraum

Jeder Prozess bekommt eine eigene PML4 aus `paging::create_user_root()`:

- Die Kernel-PDPT-Einträge werden kopiert; Kernel-Code und -Daten bleiben in
  jedem Adressraum sichtbar und supervisor-only.
- User-Mappings liegen ausschließlich in PDPT-Index 1
  (`USER_BASE = 0x4000_0000` bis `USER_LIMIT = 0x8000_0000`).
- Das ELF wird ab `0x4000_0000` geladen.
- Der User-Stack endet bei `0x5000_0000`; darunter liegen 15 gemappte Seiten
  und eine nicht gemappte Guard-Page. `argc`, `argv`, `envp` stehen am oberen
  Ende; die übergebenen Strings und Zeigerarrays liegen am unteren Ende, damit
  der `main`-Frame sie nicht überschreibt.
- `mmap` beginnt bei `0x6000_0000` und wächst nach oben; `munmap` entfernt
  Seiten und gibt die Frames zurück.
- `destroy_user_root` gibt **nur** die Page-Table-Seiten unter PDPT-Index 1
  frei. Die kopierten Kernel-Einträge dürfen niemals freigegeben werden; ein
  früherer Fehler, der genau das tat, zerstörte LAPIC-/Kernel-Tabellen.

## 6. FDs und Ressourcen

- Aktuell nur die FDs 0 (stdin), 1 (stdout), 2 (stderr) als Bitmaske.
- `close(fd)` löscht das Bit; ein zweites `close` liefert `-1`.
- `write` prüft FD-Bit und User-Zeiger; `read` ist für FD 0 nicht blockierend.
- Es gibt noch keine Datei-Descriptors für persistente Dateien, Sockets,
  Shared Memory oder Handle-Rechte; die Kernel-Shell-Dateikommandos laufen
  außerhalb des User-FD-Modells.

## 7. Threads innerhalb eines Prozesses

Die Strukturen sind getrennt, aber `spawn` erzeugt heute genau einen User-Thread.
Mehrere Threads pro Prozess brauchen mindestens:

1. gemeinsame PML4 mit Referenzzählung,
2. Thread-Erzeugung innerhalb eines bestehenden Prozesses,
3. `exit_group` vs. `exit` und Join-Semantik,
4. einen Parallel-User-Stresstest; Per-CPU-TSS/RSP0 ist bereits vorhanden,
5. einen Lock für die Prozess-Tabelle.

Das ist bewusst **nicht** als vorhanden dokumentiert.

## 8. Tests

| Test | Prüft |
| --- | --- |
| `user spawn_test` | Kind erzeugen, Ausgabe, `wait` |
| `user multi` | zwei Prozesse, getrennte PIDs/Adressräume |
| `user isolation` | Kind schreibt in eigene Seite, Elternwert bleibt unverändert |
| `user exitstatus` | Exit-Code 7 über Prozessgrenze |
| `user cleanup` | 8 Prozesse, 8 reaped, 0 Frame-Delta |
| `user security` | Fault beendet nur den Prozess, Kernel bleibt bedienbar |
| `user smp` | User-Prozess auf AP 1 |
| `init`/`service` | PID 1, Kind PPID 1, Exit 1 → Restart → Exit 0 → long-lived |
| `ps` | User-Snapshot mit `init` und `service` |

## 9. Offene Punkte

- Ein Thread pro Prozess.
- Kein Waisen-Reaping, wenn ein Elternprozess vor dem Kind endet.
- Kein Prozess-Limit pro Benutzer, keine Ressourcen-Cgroups.
- `wait` hat ein 5-s-Timeout statt einer blockierenden Warteschlange.
- Der Per-CPU-TSS/RSP0/IST-Pfad ist implementiert; ein Dauerlast-Test über
  mehrere CPUs, User-Thread-Migration und periodisches Load-Balancing fehlen
  weiterhin. Kernel-Pool-Work-Stealing ist vorhanden.
- PIDs werden wiederverwendet; es gibt keine Generation Counter.
