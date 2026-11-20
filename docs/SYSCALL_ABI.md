# ANGEL SYSCALL — ABI

**Status:** implementiert (M3), ABI-Version 1. Die ABI ist absichtlich klein und
wird nur erweitert, wenn ein Test und eine Dokumentation existieren.

## 1. Aufrufkonvention

| Element | Register / Wert |
| --- | --- |
| Syscall-Nummer | `RAX` |
| Argument 1 | `RDI` |
| Argument 2 | `RSI` |
| Argument 3 | `RDX` |
| Argument 4 | `R10` |
| Argument 5 | `R8` |
| Argument 6 | `R9` |
| Rückgabewert | `RAX` |
| Fehler | `RAX = 0xFFFF_FFFF_FFFF_FFFF` (= `-1` als `i64`) |

Der User-Modus benutzt `syscall`; der Kernel antwortet mit `sysretq`. `RCX`
und `R11` werden von der CPU mit RIP/RFLAGS überschrieben und sind keine
Argumentregister. `RAX` wird auf dem Kernel-Stack gesichert und mit dem
Rückgabewert überschrieben.

Beim Eintritt gilt:

- `IF=0` durch `IA32_FMASK` (TF, IF, DF, AC werden gelöscht).
- Die User-RSP wird **im Syscall-Frame** gesichert, nicht nur in einem
  Per-CPU-Slot. Ein blockierter Syscall kann von einem anderen Thread
  überschrieben werden; genau dieser Fehler wurde behoben.
- Der Kernel benutzt den Kernel-Stack des aktuellen Threads
  (`PerCpu.syscall_rsp`, gesetzt beim Kontextwechsel).
- `SYSRET` stellt CS=`0x33`, SS=`0x2B` und die gespeicherte User-RSP wieder her.

## 2. Syscall-Tabelle

| Nr. | Name | Argumente | Rückgabe | Semantik |
| --- | --- | --- | --- | --- |
| 0 | `write` | `fd`, `buf`, `len` | Bytes geschrieben oder `-1` | nur FD 1/2, User-Puffer lesbar, max. 1 MiB |
| 1 | `read` | `fd`, `buf`, `len` | gelesene Bytes (auch 0) oder `-1` | nur FD 0, nicht blockierend, max. 1 MiB |
| 2 | `exit` | `code` | kehrt nicht zurück | beendet den Prozess, Status `code` |
| 3 | `getpid` | — | PID > 0 | PID des aktuellen Prozesses |
| 4 | `yield` | — | 0 | gibt die CPU am nächsten Timer ab |
| 5 | `sleep` | `milliseconds` | 0 | blockiert den Thread bis zur TSC-Deadline; verlässt die Run-Queue, Timer weckt |
| 6 | `mmap` | `len`, `prot` | User-Adresse oder `-1` | anonym, zero-filled, seitenaligned; `PROT_READ=1`, `PROT_WRITE=2`, `PROT_EXEC=4`; W+X wird abgelehnt |
| 7 | `munmap` | `addr`, `len` | 0 oder `-1` | nur gemappte Seiten im User-Fenster |
| 8 | `spawn` | `name` (User-String) | PID oder `-1` | eingebettetes Image; Kind erbt keinen Zustand |
| 9 | `wait` | `pid`, reserviert | Exit-Code oder `-1` | nur direktes Kind; 5-s-Timeout |
| 10 | `close` | `fd` | 0 oder `-1` | FD 0–2; zweites Close ist ein Fehler |
| 11 | `spawn_args` | `name`, `argv`, `argc` (`R10`), `envp` (`R8`), `envc` (`R9`) | PID oder `-1` | wie `spawn`, zusätzlich validierte argv/envp-Kopien; max. 8 Einträge, 128 Byte/String |
| 12 | `getuid` | — | UID | UID des aktuellen Prozesses (`0` = root) |
| 13 | `getgid` | — | GID | GID des aktuellen Prozesses |
| 14 | `proc_list` | `buffer`, `max_entries` (`RSI`) | Anzahl Einträge oder `-1` | kopiert höchstens `min(max_entries, 16)` `process::Info`-Snapshots (36 Byte, `repr(C)`: `pid`, `parent`, `state`, `uid`, `gid`, `name[16]`) in einen validierten User-Puffer; `max_entries` 1–16 |

`proc_list` gibt keine Kernel-Pointer heraus; der Puffer muss vollständig
beschreibbar gemappt sein, sonst liefert der Syscall `-1`. `state` ist heute
`0` = laufend/bereit und `2` = Zombie; blockierte Threads werden nicht als
eigener Zustand exportiert.

`spawn`/`spawn_args` vererben UID/GID des aufrufenden Prozesses. Die
Kernel-Shell startet ihre Dienste als root; `su`/`sudo` ändern nur die
Shell-Identität. `read` liefert aktuell 0, wenn keine seriellen Bytes vorliegen. Ein blockierendes
`read` ist noch nicht implementiert; die User-Shell pollt mit `yield`.

## 3. Fehler und Validierung

Jeder Syscall prüft zuerst:

1. existiert ein aktueller Prozess und eine private PML4?
2. liegt der Pointer im User-Fenster `0x4000_0000..0x8000_0000`?
3. ist der Bereich vollständig gemappt und hat er die nötigen Rechte?
4. läuft die Länge nicht über und ist sie begrenzt (1 MiB)?
5. ist die FD-Nummer gültig und geöffnet?
6. sind `mmap`-Rechte nicht W+X und die Länge plausibel?

`paging::user_range_ok(root, ptr, len, writable, executable)` prüft jede Seite
über die **Prozess-PML4**, nicht über die gerade aktive Kernel-Sicht. Ein
ungültiger Zeiger führt zu `-1`; er wird nie dereferenziert. Ein User-Fault
beendet den Prozess mit Status `-1`, nicht den Kernel.

Die Kopierpfade sind auf 1 MiB begrenzt. `copy_user_string` liest byteweise und
verlangt ein NUL innerhalb des Puffers; `spawn` akzeptiert nur eingebettete
Namen, keine beliebigen Dateien. `spawn_args` prüft zusätzlich die argv-/envp-
Zeigerarrays als User-Ranges und jeden String einzeln.

Die argv-/envp-Grenzen sind bewusst klein: maximal 8 Einträge, 128 Byte pro
String (inklusive NUL), Arrays mit `NULL`-Terminator. Die Strings und
Zeigerarrays werden im neuen Adressraum am unteren Ende des gemappten
User-Stacks abgelegt; die Bootstrap-Wörter `argc`, `argv`, `envp` liegen am
oberen Ende. Dadurch überschreibt der normale `main`-Stackframe die Strings
nicht.

## 4. Syscall-Eintritt und -Austritt

Der Assembly-Einstieg (`angel_syscall_entry`):

1. speichert User-RSP in `gs:8`;
2. lädt den Kernel-Stack aus `gs:0`;
3. legt User-RSP und alle Callee-Saved/Caller-Saved-Register auf den
   Kernel-Stack;
4. ruft den Rust-Dispatcher mit dem Frame-Zeiger;
5. schreibt `RAX` zurück, stellt Register und User-RSP wieder her;
6. `sysretq`.

Der Frame enthält `number`, `rbx`, `rip`, `rdx`, `rsi`, `rdi`, `rbp`, `r8`,
`r9`, `r10`, `rflags`, `r12`–`r15`, `user_rsp`. Die User-RSP im Frame ist die
Wahrheit für die Rückkehr; der Per-CPU-Slot ist nur der Einstiegszeiger.

## 5. Blockieren und Kontextwechsel

`wait`, `yield` und `sleep` können den Thread blockieren. Der Kernel schaltet
mit `sti; hlt` in den Idle-Thread; der nächste Timer weckt den Thread über die
Run-Queue. Der User-RSP-Frame bleibt auf dem Kernel-Stack des wartenden
Threads. Genau deshalb darf die User-RSP nicht nur pro CPU gespeichert werden.

## 6. Kompatibilität

- ABI-Version 1, keine numerischen Lücken.
- Neue Syscalls erhalten neue Nummern; bestehende Nummern und Register werden
  nicht umdefiniert.
- Eine spätere Version kann `mmap`-Flags (MAP_ANONYMOUS, MAP_FIXED) und
  Datei-Deskriptoren ergänzen, ohne die bisherigen Aufrufe zu brechen.
- Es gibt noch keine `errno`-Vielfalt: alle Fehler sind `-1`.

## 7. User-Wrapper

`user/runtime.h` stellt `syscall0`…`syscall5`, `user_write`, `user_read`,
`user_getpid`, `user_yield`, `user_sleep`, `user_mmap`, `user_munmap`,
`user_spawn`, `user_spawn_args`, `user_wait` und `user_close` bereit.
`user_exit` beendet mit dem C-`main`-Rückgabewert. `syscall5` bindet die
Argumente 4–5 explizit an `R10`/`R8` und das fünfte an `R9`; die Reihenfolge
entspricht der Syscall-Tabelle, nicht der normalen C-Call-Abi.

## 8. Tests

- `syscall_test`: gültiger `write`, ungültige Nummer, unmapped Zeiger,
  W+X-`mmap`, unmapped `munmap`, `close`/Doppel-Close.
- `ring`: `CS=0x33`, `CPL=3`.
- `sysbench`: 100 000 `getpid`-Rundläufe; 346–851 Zyklen/Aufruf in QEMU/TCG (lastabhängig).
- `user security`: Kernel-Zeiger und RX-Schreibzugriff werden als User-Fault
  beendet.
- `ush` benutzt `read`, `write`, `spawn`, `wait`, `yield`, `getpid`.
- `argspawn` ruft `spawn_args` mit drei argv-Strings und einem envp-Eintrag
  auf; `args` prüft die Werte und gibt `argc=3 … env[0]=ANGEL=1: PASS` aus.
  Die Suite beobachtet beide PASS-Zeilen auf 2 und 4 vCPUs.
