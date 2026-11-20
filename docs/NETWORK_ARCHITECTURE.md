# ANGEL NET — Architektur

**Status:** entworfen (M6). Es gibt heute keinen Netzwerk-Stack.

## 1. Schichten

```
Socket-API (Handles, Rechte)
    TCP / UDP / ICMP
    IPv4 / IPv6 (Routing, Fragmentierung)
    ARP / NDP
    Ethernet
    Gerätetreiber (RX/TX-Ringe, MSI-X)
```

Jede Schicht hat eine klare Schnittstelle und eigene Tests. Kein Layer greift auf
Rohpakete einer anderen Schicht zu, außer der Treiber beim DMA.

## 2. Paketpfad

- RX: MSI-X -> Descriptor einsammeln -> Buffer an die nächste Schicht -> Completion
  zurück in den Ring. Kein Kopieren, wo Ownership es erlaubt.
- TX: Buffer aus Socket/Stack -> Ring -> Completion-ISR -> Freigabe.
- Backpressure: begrenzte Queues pro CPU; bei Überlauf wird verworfen und gezählt,
  nicht blockiert.
- Zero-Copy ist ein Ziel, kein Dogma: Korrektheit vor Optimierung.

## 3. Sockets

- Handle-basiert, Rechte wie bei Dateien (`read`, `write`, `connect`, `listen`).
- Blockierende und nicht-blockierende Operationen; Warten über Wait-Queues.
- Kein globaler Lock im Datenpfad; pro Verbindung ein Lock, pro CPU Queues.

## 4. Adressierung und Routing

- IPv4 zuerst, IPv6 direkt danach (nicht „später irgendwann").
- Routing-Tabelle mit Longest-Prefix-Match; Default-Route konfigurierbar.
- ARP/NDP-Cache mit Timeouts und Statistik.
- Fragmentierung: Reassembly mit Limits (Größe, Zeit), um Speicher-DoS zu verhindern.

## 5. Firewall

- Regelwerk mit Richtung, Interface, Adresse/Port, Protokoll, Aktion.
- Standard: eingehend verwerfen, ausgehend erlauben (konfigurierbar).
- Regeln werden im Kernel geprüft, nicht im Userspace umgangen.
- Trefferzähler pro Regel; Logging von Verwürfen optional.

## 6. Sicherheit

- Jeder Parser validiert Längen, Offsets und Prüfsummen, bevor er Speicher liest.
- Kein Vertrauen in Header-Felder für Pufferlängen.
- ICMP-Fehler werden nur an passende Verbindungen gemeldet.
- SYN-Flood: begrenzte halboffene Verbindungen pro Quelle, Zeitlimits.

## 7. Tests

- Parser-Fuzzing (IPv4/IPv6/TCP/UDP) ohne Panic.
- Loopback-Durchsatz und Latenz (gemessen, nicht geschätzt).
- Paketverlust/Reordering im Test-Harness: TCP muss sich korrekt erholen.
- Firewall-Test: Regel greift, Zähler stimmt, Umgehung nicht möglich.
- Lasttest: 10 000 Verbindungen, Speicher stabil.
