# ADR-0003 — Exception-Policy: IST1-Entry, Report, kein Resume

**Status:** akzeptiert (M0/M1)

## Kontext

Ein Kernel braucht deterministische Exception-Zustellung. Zwei Entwürfe wurden
erprobt:

1. Gates ohne IST. Der CPU-Frame ist bei gleicher Privilegierung 3 Wörter, bei
   Stackwechsel 5 Wörter. Ein resumierbarer Pfad muss beide Fälle unterscheiden und
   den ursprünglichen RSP korrekt rekonstruieren. Das ist fehleranfällig und wurde
   im Test nachweislich falsch (falscher Frame, #GP beim `iretq`).
2. Gates mit IST1. Der CPU-Frame ist **immer** 5 Wörter
   (RIP, CS, RFLAGS, RSP, SS), unabhängig von Privilegierung und Stackzustand. Der
   unterbrochene RSP ist damit direkt lesbar.

## Entscheidung

1. **Alle** Exception-Gates (0–31) laufen über IST1 aus dem TSS. Der Timer bleibt
   ohne IST (er muss auf dem unterbrochenen Stack zurückkehren).
2. Der Exception-Stub sichert alle General-Register auf einem eigenen
   Exception-Stack, ruft `angel_exception(frame)` mit dem IST-Frame und hält danach
   an.
3. **Kein Resume in M0/M1/M2.** Ein Fault ist fatal: Frame wird gemeldet, Kontext
   bleibt zur Analyse erhalten, CPU hält an.
4. Ein resumierbarer Pfad (Page-Fault-Fixup, User-Signale) wird erst mit dem
   VM-Subsystem (M3) gebaut — dann mit explizitem Trap-Frame-Design, Validierung von
   CS/RIP/RFLAGS und Tests für beide Privilegierungsfälle.

## Konsequenzen

- Positiv: deterministischer Frame, keine spekulative RSP-Rekonstruktion, klare
  Diagnose; ein Fehler kann keinen korrupten Kontext fortsetzen.
- Negativ: Jeder Fault hält die Maschine an — für ein Produktivsystem untauglich,
  für M0–M2 korrekt und ehrlich.
- Der `fault`-Shell-Befehl ist ein Diagnosewerkzeug und hält die Maschine bewusst an.
- Getestet: `#BP` liefert Vektor, Error-Code, RIP, CS, RFLAGS, unterbrochenen RSP;
  die Policy-Meldung erscheint; danach Halt (Test-Assertions).
