# ADR-0006 — Scheduler-Modell: Per-CPU-Run-Queues mit Latenzklassen

**Status:** entworfen (M2), noch nicht implementiert

## Kontext

Ziele sind maximale Multicore-Auslastung, minimale Latenz und keine unnötigen
Migrationen. Ein globaler Run-Queue mit einem Lock skaliert nicht und erzeugt
Latenzspitzen. Ein reiner Prioritätsscheduler verhungert niedrige Prioritäten; ein
reiner Fair-Scheduler kann Latenzanforderungen nicht garantieren.

## Entscheidung

1. **Schedulable Entity:** Thread (Kernel oder User), nicht Prozess.
2. **Run-Queues:** eine pro CPU, kein globaler Lock im Hot Path.
3. **Klassen:**
   - *Latency*: interaktiv/echtzeitnah, kleine Zeitscheiben, keine Migration,
     optional Prioritätsvererbung für Kernel-Locks.
   - *Fair*: EEVDF-artige virtuelle Deadlines (Eligibility, Virtual Runtime,
     Deadline), Standardklasse für Anwendungen.
   - *Background*: niedrigste Priorität, nur wenn Kapazität frei ist.
4. **Preemption:** tickless; Deadline-Timer pro CPU; explizite Preemption-Punkte im
   Kernel (kein Preempt im kritischen Abschnitt).
5. **Platzierung:** Affinität, L3-Sharing, NUMA-Distanz (SRAT/SLIT), Hybrid-Typ
   (P/E) — Eingaben kommen aus ANGEL HW, nicht aus Heuristiken im Scheduler.
6. **Migration:** nur bei Lastungleichgewicht oder Affinitätsverletzung; *Latency*-
   Threads migrieren nie.
7. **Messung:** P99-Scheduling-Latenz, Kontextwechselrate, Fairness (Anteil
   CPU-Zeit), Skalierung über Kerne. Vor jeder Optimierung eine Baseline.

## Konsequenzen

- Positiv: skalierbar, latenzfähig, keine globale Engstelle; Cache-/NUMA-Awareness
  ist Teil des Modells statt nachträglicher Heuristik.
- Negativ: deutlich mehr Komplexität als ein Single-Queue-Round-Robin; erfordert
  SMP, Per-CPU-Daten und IPIs (M2).
- Risiko: Prioritätsinversion in Kernel-Locks → Prioritätsvererbung oder
  Lock-freie Pfade, im Debug-Modus Erkennung.
- Bis M2 gibt es **keinen** Scheduler; die Shell läuft im Kernel-Kontext.
