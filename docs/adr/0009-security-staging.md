# ADR-0009 — Sicherheit wird stufenweise durchgesetzt, nie als Attrappe

**Status:** akzeptiert (M0), Umsetzung ab M1/M3

## Kontext

Die Spezifikation fordert Capabilities, Isolation, ASLR, W^X, Secure Boot, IOMMU,
Audit und Firewall. Keine dieser Eigenschaften ist ohne die darunterliegende
Infrastruktur durchsetzbar: W^X braucht Paging, ASLR braucht User-Mappings, IOMMU
braucht DMA-fähige Treiber, Capabilities brauchen Prozesse.

## Entscheidung

1. **Jede Sicherheitsfunktion hat einen Durchsetzungspunkt im Code und einen Test,
   der die Durchsetzung zeigt.** Keine Funktion wird als „vorhanden" dokumentiert,
   nur weil ein Feld existiert.
2. **Reihenfolge mit der Infrastruktur:**
   - M1: Paging → W^X/NX für Kernel-Mappings, Guard Pages.
   - M3: User-Space-Isolation, `copy_from_user`, Syscall-Validierung, ASLR für
     User-Mappings, SMEP/SMAP aktivieren.
   - M3: Capability-Handles mit Rechten pro Objekt; kein globales Root-Recht im
     nativen ABI.
   - M4: IOMMU für DMA (DMAR aus ACPI), Parser-Fuzzing für On-Disk-Formate.
   - später: Audit-Ringpuffer, Secure-Boot-Signierung, Firewall.
3. **Kosten werden gemessen, nicht weggeredet:** Jede Mitigation bekommt eine
   Messung (z. B. SMAP-Kosten auf `copy_from_user`), bevor sie in einem Profil
   abgeschaltet wird.
4. **Keine undokumentierten Hardware-Eingriffe** (MSR, Frequenz) als
   „Sicherheits-"/„Performance"-Feature.

## Konsequenzen

- Positiv: Der Status ist ehrlich; jede Stufe bringt echte Durchsetzung statt
  Platzhalter.
- Negativ: Bis M3 gibt es faktisch keine Isolation — das steht so in
  KNOWN_LIMITATIONS und darf nicht anders kommuniziert werden.
- Secure Boot bleibt ein Distributionsproblem (Signierung/Key-Enrollment), kein
  Kernel-Feature.
