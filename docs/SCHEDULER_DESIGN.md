# ANGEL SCHED — Design und implementierter Stand

**Status:** implementiert (M2), auf QEMU/OVMF mit 2 und 4 vCPUs getestet;
Work-Stealing für Kernel-Pool-Threads ist mit 2 vCPUs getestet. Der Scheduler
ist bewusst einfach; die Abschnitte „Zielmodell" beschreiben geplante
Erweiterungen, nicht vorhandenen Code.

## 1. Implementiertes Modell

- **Thread** ist die einzige schedulierbare Einheit. Kernel-Threads und
  User-Threads teilen sich die Run-Queue; ein User-Thread trägt zusätzlich
  `user=true`, `process` und `address_space`.
- Jeder Thread besitzt einen 64-KiB-Kernelstack, einen 20-Qwort-Kontextframe
  (15 GPRs, RIP/CS/RFLAGS, RSP/SS), eine Start-CPU und ein Affinitätsflag.
- **Per-CPU-Run-Queue** mit 32 Plätzen; Prioritäten 0 (hoch) bis 3 (niedrig).
  User-Prozesse laufen mit Priorität 0, Shell mit 1, AP-Worker mit 2, Idle mit 3.
- **Work-Stealing für Kernel-Pool-Threads:** Jede CPU nimmt zuerst ihre lokale
  Queue. Ist sie leer oder enthält sie nur niedriger priorisierte Arbeit, wird
  eine andere Online-CPU gebunden nach einem strikt höher priorisierten,
  migrierbaren Thread gefragt. Es wird immer nur eine Run-Queue gleichzeitig
  gelockt. Shell- und User-Threads sind explizit **nicht** migrierbar; ihr
  Per-CPU-/Adressraumzustand bleibt damit unverändert.
- **Kein Diebstahl eines laufenden Threads:** `Thread.on_cpu` bleibt nach einer
  Präemption gesetzt, bis die alte CPU den Stackwechsel vollzogen und den
  nächsten Tick auf dem neuen Stack ausgeführt hat. Erst dann darf der Thread
  von einer anderen CPU übernommen werden.
- **Kein Doppel-Enqueue beim Wecken:** Ist ein Sleeper beim Deadline-Tick noch
  `current`, setzt `wake_sleepers` nur `READY`; die `sleep_ms`-Schleife läuft
  direkt weiter. Nur ein bereits weggeschalteter Sleeper wird erneut in die
  Run-Queue eingetragen.
- **Quantum 2 Ticks**; der LAPIC-Timer preemptiert. `yield` setzt das Quantum
  auf 0.
- **Idle-Thread** pro CPU (`sti; hlt`); Zombie-Reaper läuft im Idle-Kontext.
- **Nur Timer-basiertes Blockieren** (`sleep` mit fester Sleep-Queue;
  `wait` bleibt busy-idle mit 5-s-Timeout); keine Wait-Queues, Condition
  Variables, Semaphoren oder Prioritätsvererbung;
  kein Mutex/Semaphore im Scheduler.

## 2. Kontextwechsel

Der Timer-Gate speichert den vollständigen Interruptframe auf dem Stack des
unterbrochenen Threads. `angel_sched_tick` speichert `rsp`, wählt den nächsten
Thread und gibt den Frame-Zeiger zurück, den der Assembly-Stub mit `iretq`
wiederherstellt. Ein Wechsel ist damit ein echter Stack- und CR3-Wechsel, keine
Coroutine.

Beim Wechsel auf einen User-Thread:

- `CR3` wird auf die private PML4 gesetzt;
- `arch::set_rsp0(kernel_stack_top)` setzt den RSP0 **der aktuellen CPU**;
- der gespeicherte Frame enthält CS=`0x33`, SS=`0x2B`, User-RSP.

Jede CPU besitzt eine eigene GDT, einen eigenen 64-bit-TSS, einen eigenen
RSP0 und einen eigenen IST1-Stack für Double Faults. Die APs installieren
diese Strukturen in `angel_ap_entry` vor dem Laden der IDT und dem Start des
Schedulers; `GS_BASE` bleibt der Zeiger auf `smp::PerCpu`. Der SMP-User-Test
auf AP 1 benutzt damit den TSS von AP 1, nicht den BSP-TSS.

Beim Wechsel auf einen Kernel-Thread wird der Kernel-Root gesetzt; RSP0 wird
**nicht** überschrieben. Ring-0-Interrupts benutzen ihn nicht, und ein
Schreibzugriff wäre für einen gleichzeitig laufenden User-Thread auf einer
anderen CPU unnötig.

**Fast-Paths:** Ein identischer CR3-Wert wird beim Kontextwechsel nicht erneut
geladen; `sched bench` zeigte danach 80/s statt 79/s (QEMU-Rauschen, kein
behaupteter Speedup). Ein Wake-IPI weckt einen idle-CPU-Kontext, der sofort
aus der lokalen Run-Queue wechselt, statt auf den nächsten Timer zu warten.

**Bekannte Grenze:** Work-Stealing ist auf Kernel-Pool-Threads begrenzt;
Shell- und User-Threads bleiben CPU-affin, bis ihr Per-CPU-/Adressraumzustand
migrationssicher ist. Es gibt keinen periodischen Lastausgleich, keine
Affinitäts-API und keinen Dauerlast-Stresstest. `user parallel` belegt
kurzzeitig peak 2/2 bzw. 4/4 aktive Ring-3-Prozesse.

## 3. Syscall-Integration

Der Syscall-Eintritt wechselt auf den Kernel-Stack des aktuellen Threads
(`PerCpu.syscall_rsp`). Blockierende Syscalls (`wait`, `yield`, `sleep`)
parken den Thread über `sti; hlt`; der Timer weckt ihn. Die User-RSP wird im
Syscall-Frame gespeichert, damit ein anderer Thread, der währenddessen läuft,
den Per-CPU-Slot überschreiben darf.

## 4. Exit und Reaping

`exit_code`:

1. setzt den Exit-Code und `ZOMBIE` im Prozess-Slot (bei User-Threads);
2. markiert den Thread `DEAD`, legt ihn auf die Zombie-Liste;
3. setzt `current = idle`, wechselt auf den Kernel-Root;
4. baut den Idle-Kontext frisch auf (ein alter Frame kann durch den
   Idle-Stack überschrieben sein) und springt dorthin.

Der Idle-Reaper entfernt Zombies, zerstört den User-Adressraum und gibt Thread
und Stack frei. Der Frame-Lock ist interrupt-sicher; der Reaper kann daher
nicht mitten im Freigeben von einem Timer unterbrochen werden und einen
User-Syscall auf einem gehaltenen Lock verhungern lassen.

## 5. IPIs

| IPI | Zweck | Evidenz |
| --- | --- | --- |
| Reschedule | AP soll beim nächsten Tick neu wählen | `resched 1/1`, `3/3` |
| Wake | Cross-CPU-Wakeup | `wake 1/1`, `3/3` |
| TLB | entfernte TLB-Invalierung mit Ack | `tlb 1/1`, `3/3` |

Die IPI-Stubs sichern Register, rufen den Rust-Handler und senden `EOI`. Der
TLB-Stub führt `invlpg`/Flush lokal aus und bestätigt die Sequenz.

## 6. Metriken (QEMU/TCG)

| Metrik | 2 vCPUs | 4 vCPUs |
| --- | --- | --- |
| Threads exited | 2/2 | 4/4 |
| Kontextwechsel im Test | 83 | 35 (früherer Lauf) |
| `sched steal` | 8/8 done, 1 stolen, 73 attempts | nicht separat gemessen |
| `sched bench` Median | 80/s | 63/s (früherer Lauf) |
| `user sysbench getpid` | 346–851 Zyklen/Aufruf | nicht separat gemessen |

Das sind Emulationswerte, keine Hardware-Aussage. Der Bench misst
Kontextwechsel/s über 50-ms-Slices, drei Samples, Median.

## 7. Zielmodell (noch nicht implementiert)

- Tickless One-Shot-Timer und Deadline-Scheduling.
- EEVDF-artige Fairness, Gewichte, Latenzklassen.
- Vollständiges Load-Balancing und Migration von User-Prozessen mit
  Affinitätsbindung.
- NUMA-/Cache-lokale Platzierung.
- Per-CPU-TSS/IST und echte SMP-User-Threads.
- Allgemeine Blocking-Primitive (Wait-Queues, Condition Variables,
  Semaphoren), Prioritätsvererbung, Watchdog. Timer-basiertes `sleep` ist
  bereits implementiert.

## 8. Tests

- `sched test`: erzeugt pro Online-CPU einen Worker, prüft Fortschritt,
  Switches und Exit.
- `sched steal`: erzeugt acht migrierbare Kernel-Worker auf der aktuellen CPU
  und verlangt, dass mindestens einer auf einer anderen CPU ausgeführt wird.
- `sched stats`: Queue-Längen sowie Steal-Versuche/-Erfolge pro CPU.
- `sched bench`: Kontextwechsel/s.
- `smp test`: paralleler AP-Fortschritt + Heap/Frame-Alloc.
- `smp ipi`: Reschedule/Wake/TLB-Ack.
- `user test`: 15 User-Prozesse inkl. Spawn/Wait/Exit, UID/GID-`id`, C++, Rust und Python-Subset.
- `user smp`: Ring-3-Prozess auf AP 1.
- `user cleanup`: 8 Prozesse, 8 reaped, 0 Frame-Delta.
- `init`/`service`: PID 1, echter Kindprozess, Exit/Restart/Clean-Exit; die
  Shell bleibt während der blockierenden Sleeps bedienbar.
- `ps`: Prozess-Snapshot über Syscall 14.
