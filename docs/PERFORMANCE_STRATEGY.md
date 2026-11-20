# ANGEL PERFORMANCE — Strategie

**Status:** Profile und `bench` implementiert (M0); Vergleichs- und
Regressionsinfrastruktur entworfen (M8). Der M3.5-CR3-/Idle-Fast-Path ist
**IMPLEMENTED + TESTED IN QEMU**, aber **nicht** als Speedup gemessen.

## 1. Zwei getrennte Dinge

- **ANGEL HW (AHI):** erkennt Hardware und Fähigkeiten. Keine Politik.
- **ANGEL PERFORMANCE (APE):** wählt Profile und Politik auf Basis der AHI-Daten.
  Keine Hardware-Erkennung.

Diese Trennung verhindert, dass eine Policy-Entscheidung als „Hardware-Fakt"
getarnt wird.

## 2. Profile

| Profil | Tick | Ausrichtung | Durchgesetzt |
| --- | --- | --- | --- |
| Ultra Low Latency | 1000 Hz | minimale Reaktionszeit | Tickrate, Idle-Verhalten |
| Balanced | 250 Hz | Standard | Tickrate |
| Efficiency | 100 Hz | wenig Interrupts, Akku | Tickrate |
| Throughput | 100 Hz | Batch-Last | Tickrate |
| Adaptive | 250 Hz | Regeln aus AHI | Tickrate + Policy-Daten |

Jedes Profil hat einen Prioritätsvektor (Scheduling, IRQ, I/O, Energie, NUMA). Der
Vektor ist heute **Datenmodell**; durchgesetzt wird erst, was der Scheduler/IRQ-Layer
tatsächlich konsumiert. Nicht durchgesetzte Felder werden nicht als Wirkung
behauptet.

## 3. Messmethodik

- Jede Zahl kommt aus `bench` zur Laufzeit oder aus einem definierten Test-Harness.
- Drei Samples, Median; Zeitfenster pro Sample wird im Bericht genannt.
- Bericht enthält: Kernelversion, Build-Profil, CPU-Modell, Kernzahl, TSC-Frequenz,
  Profil/Tickrate, Methode.
- QEMU/TCG-Zahlen sind **Regressionsindikatoren**, keine Hardware-Aussagen.

## 4. Vergleich mit Linux/FreeBSD

Nur auf identischer Hardware, mit dokumentierter Konfiguration: CPU, RAM, Storage,
Kernelversion, Governor, Thermik, Anzahl Läufe, Median und Perzentile. Ein Vergleich
ohne diese Angaben wird nicht veröffentlicht.

## 5. Regressionsgates (M8)

- Bootzeit bis Shell: Baseline ±10 %.
- Scheduling-Latenz P99: Baseline nicht schlechter.
- Kontextwechsel-Durchsatz: Baseline ±5 %.
- Speicherdurchsatz: Baseline ±5 %.
- Jede Abweichung wird untersucht, nicht „weggemittelt".

## 6. Optimierungsreihenfolge

1. Algorithmus und Datenlayout (größter Hebel).
2. Allokationen und Kopien entfernen.
3. Cache-/NUMA-Lokalität.
4. Parallelität.
5. Erst dann Mikrooptimierung (Inline, Prefetch, SIMD).

Mikrooptimierung ohne Messung ist verboten; eine Optimierung ohne Vorher/Nachher-
Messung gilt nicht als Verbesserung (ADR-0008).

## 6a. Letzte Messung (20. November 2026, QEMU/TCG)

- **Kontextwechsel:** 4 vCPUs, `sched bench`, Median **80/s** nach dem
  CR3-Fast-Path; der vorherige Median war **79/s**. Das ist innerhalb der
  QEMU-Schwankung und wird **nicht** als Speedup behauptet.
- **Multi-CPU-User:** `user parallel` startet auf jeder Online-CPU einen
  `sleepyield`-Prozess; der Prozess wartet real 2 s, damit die
  Überlappung nicht von der Harness-Taktung abhängt. Beobachtet: peak
  **2/2** aktive User auf 2 vCPUs und **4/4** auf 4 vCPUs. Das ist ein
  Parallelitäts-/Korrektheitstest, kein Durchsatz- oder Dauerlast-Benchmark.
- **Nicht gemessen:** Wakeup-Latenz des Idle-Fast-Paths, TLB-Shootdown-Latenz,
  Storage-/Netzwerkdurchsatz und Bare-Metal-Zahlen.

## 7. Was nicht passiert

- Keine erfundenen Zahlen, keine „bis zu"-Aussagen ohne Messung.
- Keine Leistungssteigerung durch Deaktivieren von Sicherheitsfunktionen ohne
  dokumentierte Profilentscheidung.
- Kein Undervolting/Overclocking über undokumentierte MSRs.
