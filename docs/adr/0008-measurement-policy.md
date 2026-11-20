# ADR-0008 — Messpolitik: keine Performance-Aussage ohne Methodik

**Status:** akzeptiert (M0)

## Kontext

Die Spezifikation fordert messbare Optimierungen und Vergleiche mit Linux/FreeBSD.
Benchmarks ohne dokumentierte Methodik sind wertlos oder irreführend — besonders in
Emulatoren, deren Timing nicht dem von Hardware entspricht.

## Entscheidung

1. **Jede Zahl hat eine Quelle.** `bench` misst zur Laufzeit gegen PIT/TSC; es gibt
   keine Tabellenwerte oder Schätzungen im Code.
2. **QEMU/TCG-Zahlen sind Regressionsindikatoren, keine Hardware-Aussagen.** Sie
   werden nie für „schneller als X" verwendet.
3. **Vergleiche** mit Linux/FreeBSD nur auf identischer Bare-Metal-Hardware, mit
   dokumentierter Konfiguration: CPU-Modell, RAM, Storage, Kernelversion, Governor,
   Thermik, Anzahl Läufe, Median/Perzentile.
4. **Messobjekte** (M8): Bootzeit bis Shell, Kernel-Init bis `init`, Scheduling-
   Latenz (P50/P99/P999), Kontextwechselrate, Speicherbandbreite, Allokationslatenz,
   NVMe-IOPS (seq/rand), TCP-Durchsatz und -Latenz, Interrupt-Rate, Energie.
5. **Vorher/Nachher:** Jede Optimierung braucht eine Messung vor der Änderung, eine
   nach der Änderung und eine Aussage über die Streuung. Änderungen unter 10 %
   gelten ohne Wiederholung nicht als Verbesserung.
6. **Keine Leistungssteigerung durch Abschalten von Sicherheit** ohne explizite
   Profilentscheidung und dokumentierte Kosten.

## Konsequenzen

- Positiv: Aussagen sind nachprüfbar; Regressionen werden sichtbar; Marketing und
  Technik bleiben getrennt.
- Negativ: mehr Aufwand pro Optimierung; Bare-Metal-Testinfrastruktur nötig (M8).
- Der `bench`-Befehl bleibt bewusst klein und ehrlich: lieber vier gemessene Werte
  als zwölf erfundene.
