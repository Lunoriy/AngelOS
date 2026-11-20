# ANGEL ELF — ELF64-Loader

**Status:** implementiert (M3), getestet mit gültigen und drei bewusst
malformed Images. Unterstützt ausschließlich statische `ET_EXEC`-Binaries.

## 1. Akzeptierte Images

| Feld | Anforderung |
| --- | --- |
| Magic | `7F 45 4C 46` |
| Klasse | ELFCLASS64 |
| Endianness | ELFDATA2LSB |
| Typ | `ET_EXEC` (2) |
| Maschine | `EM_X86_64` (62) |
| ELF-Header-Größe | 64 |
| Program-Header | `phentsize >= 56`, `phnum > 0`, Tabelle vollständig im Image |
| Segmente | mindestens ein `PT_LOAD` |
| Entry | liegt in einem ausführbaren `PT_LOAD` und im User-Fenster |

`ET_DYN`, dynamische ELFs, Relocations, Interpreter/PLT, TLS und
Nicht-x86-64-Images werden abgelehnt. Das ist eine bewusste M3-Grenze, keine
stille Fehlbehandlung.

## 2. Validierung vor der ersten Allokation

`elf::validate(bytes)` prüft das gesamte Image, **bevor** ein Frame oder eine
PML4 allokiert wird. Geprüft werden:

- Header-Länge, Magic, Klasse, Endianness, Typ, Maschine, Header-Größe;
- Program-Header-Tabelle inklusive Overflow;
- pro `PT_LOAD`: `p_filesz <= p_memsz`, `p_align` ist Zweierpotenz,
  `p_offset % PAGE == p_vaddr % PAGE`, `p_vaddr % p_align == p_offset % p_align`;
- Dateibereich vollständig im Image;
- Zielbereich vollständig in `USER_BASE..USER_LIMIT`, kein Overflow;
- **kein Segment mit `PF_W | PF_X`** (W^X);
- mindestens ein Recht (`R`, `W` oder `X`);
- keine überlappenden Segmente (max. 16);
- Entry in einem ausführbaren Segment.

Fehler werden als `elf::Error` zurückgegeben (`TooShort`, `BadMagic`,
`Not64Bit`, `NotLittleEndian`, `WrongType`, `WrongMachine`, `BadHeaderSize`,
`BadProgramHeaders`, `BadSegment`, `BadAlignment`, `BadAddress`,
`WriteExecute`, `Overlap`, `NoEntry`, `EntryNotExecutable`, `OutOfMemory`).
Ein Fehler erzeugt **keinen** Prozess und **keinen** Adressraum.

## 3. Laden

`elf::load(root, bytes)`:

1. validiert erneut (der Aufrufer hat bereits validiert, aber die Funktion
   bleibt allein benutzbar);
2. allokiert für jeden `PT_LOAD` zeroed Frames;
3. mappt sie mit `paging::map_user_page` als `R`, `RW` oder `RX` — niemals W+X;
4. kopiert `p_filesz` Bytes aus dem eingebetteten Image in die physischen
   Frames; der Rest der Seite bleibt null (BSS);
5. prüft, dass der Entry tatsächlich als User-Seite ausführbar gemappt ist.

Die Kopie geht über die **physische** Adresse aus `translate_in`; der Loader
folgt keinem Zeiger aus dem ELF. Ein Fehler nach dem Mapping wird vom Aufrufer
mit `paging::destroy_user_root(root)` vollständig zurückgerollt.

## 4. User-Stack

`user::build_stack` legt 15 Seiten unter `0x5000_0000` an. Die Seite direkt
darunter ist **nicht gemappt** und dient als Guard-Page. Der initiale Stack
enthält:

```
[argc = 0] [argv = NULL] [envp = NULL]
```

`RSP` zeigt auf `argc`. Der ABI-Platz ist vorhanden, aber `spawn` übergibt heute
keine Argumente und keine Umgebungsvariablen. Ein Stack-Overflow läuft in die
Guard-Page und wird als User-Fault beendet.

## 5. Image-Auswahl

`user::image(name)` wählt aus eingebetteten `include_bytes!`-Images:

`hello`, `info`, `memtest`, `syscall_test`/`syscall`,
`spawn_test`/`spawn`, `multi`, `ush`/`shell`, `fault`, `stackoverflow`,
`isolation_child`, `isolation`, `sysbench`, `ring`, `kernelaccess`,
`codewrite`, `sleepyield`, `exitcode`, `exitstatus`.

`scripts/build-user.sh` baut die C-Images mit `user.ld` nach `build/user/` und
erzeugt zusätzlich `bad.elf`, `badmagic.elf` und `badwx.elf`. Der Kernel wird
erst danach von Cargo gebaut, weil `include_bytes!` die Dateien zur
Kompilierzeit erwartet.

## 6. W^X und Rechte

- Text: `PF_R | PF_X` → RX.
- Rodata: `PF_R` → RO+NX.
- Daten/BSS: `PF_R | PF_W` → RW+NX.
- Keine Kombination `PF_W | PF_X`; `mmap` lehnt sie ebenfalls ab.
- `paging::user_range_ok(..., executable)` prüft das NX-Bit der konkreten
  Seitentabelle, nicht nur ein Flag.

## 7. Tests

| Test | Ergebnis |
| --- | --- |
| `bad.elf` (8 Byte) | `TooShort` |
| `badmagic.elf` (gültiges Hello, Magic-Byte 0) | `BadMagic` |
| `badwx.elf` (erstes `PT_LOAD` mit W|X) | `WriteExecute` |
| `hello` | lädt, startet in Ring 3, gibt aus |
| `memtest` | ELF + mmap/munmap |
| `isolation` | zwei unabhängige Loads derselben VA |
| `stackoverflow` | Guard-Page beendet Prozess |

Alle Ablehnungen erfolgen vor der ersten Frame-Allokation. Das ist im Log
sichtbar: `malformed ELF ... rejected`.

## 8. Offene Punkte

- Keine Relocations / dynamischen ELFs.
- Keine Argumente/Umgebungsvariablen.
- Keine Datei-I/O; Images sind eingebettet.
- Kein Demand Paging: alle Seiten werden beim Laden bzw. `mmap` sofort belegt.
- Keine ASLR: Codebasis ist fest `0x4000_0000`, Stack fest `0x5000_0000`.
- Keine Signaturprüfung der Images.
