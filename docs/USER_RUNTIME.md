# ANGEL USER — User-Space-Runtime

**Status:** implementiert (M3), C-freestanding, auf QEMU/OVMF getestet.
M5.1 ergänzt `init`, `service` und `ps`; die übrige M5-Oberfläche fehlt noch.

## 1. Überblick

Die User-Programme sind freestanding C (`-ffreestanding -nostdlib`), werden mit
einem eigenen Linker-Script nach `0x4000_0000` gelinkt und als statische
ELF64-`ET_EXEC`-Images in den Kernel eingebettet. Der Kernel kennt keine
C-Symbole; die einzige Schnittstelle ist die Syscall-ABI.

```
user/
  runtime.h      Syscall-Wrapper, Grundtypen, Prototypen
  runtime.c      puts, put_u64, put_i64, strlen, _start -> main -> exit
  user.ld        Text @0x40000000, RX/RW/NX-Sektionen
  *.c            C-Anwendungen inkl. init/service/ps (siehe unten)
  hello_cpp.cpp  C++17 ohne libstdc++
  hello_rust.rs  Rust no_std
  python.c       nativer Python-3-Subset-Interpreter
scripts/build-user.sh
```

## 2. Start und Ende

`user.ld` setzt den Entry auf `_start`. `runtime.c` enthält `_start` als
Assembler-Einstieg, damit die Argumentwörter vor jedem C-Prolog gelesen werden:

```asm
_start:
    movl (%rsp), %edi       # argc
    movq 8(%rsp), %rsi      # argv
    movq 16(%rsp), %rdx     # envp
    andq $-16, %rsp
    call main
    ... syscall 2 (exit)
```

Es gibt keinen Libc-Startup, keine Konstruktoren, kein TLS und keinen Heap.
`main` kehrt zurück; der Exit-Pfad ruft Syscall 2 auf und beendet den Prozess.

## 3. Syscall-Wrapper

`runtime.h` stellt `syscall0`…`syscall5` bereit. Die Register entsprechen der
ABI: Nummer in `RAX`, Argumente in `RDI`, `RSI`, `RDX`, `R10`, `R8`, `R9`.
Rückgabe ist `RAX`; `-1` ist der Fehlerwert. `syscall4`/`syscall5` binden
`R10`/`R8`/`R9` explizit, weil GCC sie nicht als normale Argumentregister
vergibt.

Komfort-Wrapper:

- `puts`, `put_u64`, `put_i64`, `strlen`;
- `user_write`, `user_read`, `user_getpid`, `user_getuid`, `user_getgid`,
  `user_yield`, `user_sleep`;
- `user_mmap`, `user_munmap`, `user_spawn`, `user_spawn_args`, `user_wait`,
  `user_close`;
- `user_exit`.

`user_sleep` blockiert den Thread über `SYS_SLEEP`: er verlässt die Run-Queue,
bis der LAPIC-Timer seine TSC-Deadline erreicht. Die Kernel-Shell bleibt in
dieser Zeit bedienbar. `SYS_PROC_LIST` (14) liefert einen festen
`process::Info`-Snapshot (36 Byte: `pid`, `parent`, `state`, `uid`, `gid`,
`name[16]`); der Kernel kopiert nur in einen vorher validierten User-Puffer.

Es gibt **keinen** `malloc`. `memtest` und `isolation` allokieren direkt per
`mmap`; eine spätere Runtime kann darauf einen Bump-/Free-List-Allocator
aufsetzen.

## 4. Anwendungen

| Image | Zweck |
| --- | --- |
| `hello` | erste Ring-3-Ausgabe |
| `info` | PID und Ring-3-Status |
| `memtest` | mmap, Schreiben, Lesen, munmap |
| `id` | UID/GID des Prozesses in Ring 3 |
| `hello_cpp` | C++17-freestanding-Smoke-Test, keine libstdc++ |
| `hello_rust` | Rust-`no_std`-Smoke-Test mit eigenem `_start` |
| `python` | nativer Python-3-Subset-Interpreter mit eingebettetem Demo-Skript |
| `syscall_test` | gültige/ungültige Syscalls, Zeiger, W+X, close |
| `spawn_test` | Kind erzeugen und wait |
| `multi` | zwei Prozesse, getrennte Adressräume |
| `init` | PID-1-Service-Supervisor (M5.1); startet `service`, loggt Restart/Clean-Exit und bleibt long-lived |
| `service` | Test-Service: Versuch 1 Exit 1, Versuch 2 drei Heartbeats + Exit 0, Versuch 3 long-lived |
| `ps` | User-Space-Prozessliste über `SYS_PROC_LIST` |
| `ush` | User-Shell: `hello`, `info`, `memtest`, `exit` |
| `fault` | Guard-Page-Schreibzugriff |
| `stackoverflow` | Rekursion bis zur Guard-Page |
| `kernelaccess` | Lesen von Kernel-Adresse `0x100000` |
| `codewrite` | Schreiben auf RX-Code |
| `isolation_child` | schreibt in private mmap-Seite |
| `isolation` | prüft, dass das Kind den Elternwert nicht ändert |
| `sysbench` | 100 000 `getpid`, TSC-Zyklen/Aufruf |
| `ring` | liest CS und prüft CPL=3 |
| `sleepyield` | `yield` und `sleep` |
| `exitcode` | beendet mit Status 7 |
| `exitstatus` | prüft Kindstatus 7 |
| `args` | prüft argc/argv/envp aus dem neuen Stack-ABI |
| `argspawn` | startet `args` mit Argumenten und Umgebung, prüft Exit-Code |
| `bad.elf`, `badmagic.elf`, `badwx.elf` | Negativtests für den Loader |

## 5. User-Shell `ush`

`ush` ist ein eigenständiges Ring-3-Programm. Es liest Zeilen über
`read(0, ...)`, pollt mit `yield`, startet eingebettete Images per
`spawn(name, ...)`, wartet mit `wait` und gibt eine eigene Prompt `ush> ` aus.
Es beendet sich mit `exit`. Die Kernel-Shell wartet währenddessen auf `ush`;
danach erscheint wieder `angelos:`.

Getestet:

```
angelos:max> user run ush
angel-ush: type hello, info, memtest, exit
ush> hello
Hello AngelOS! from Ring 3
ush> info
angel-info: pid=2 ring=3
ush> exit
[user] ush PASS
```

## 6. C-ABI und Stack

- System-V-AMD64-C-ABI für die eigenen Funktionen; keine externe Libc.
- Der initiale Stack enthält `argc`, `argv` und `envp`; `argv`/`envp` sind
  `NULL`, wenn keine Einträge übergeben wurden. Der Bootstrap liegt am oberen
  Ende; Strings und Zeigerarrays liegen am unteren Ende der 15 gemappten
  Stack-Seiten, damit der `main`-Frame sie nicht überschreibt.
- 15 Stack-Seiten + 1 Guard-Page; Stack wächst nach unten. `_start` richtet
  RSP vor dem `main`-Aufruf auf die System-V-C-ABI aus.
- Kein Stack-Protector, kein TLS, keine Ausnahme-/Unwind-Tabellen.
- Der Compiler läuft mit `-ffreestanding -fno-stack-protector -fno-pic
  -fno-pie -mno-red-zone -nostdlib -Werror`.

## 7. C++ und Rust `no_std`

`hello_cpp.cpp` wird mit `g++ -std=c++17 -ffreestanding -fno-exceptions
-fno-rtti -fno-threadsafe-statics` gebaut und mit `runtime.o` gelinkt. Es gibt
keine libstdc++, keine Ausnahmen und kein RTTI.

`hello_rust.rs` ist ein `#![no_std] #![no_main]`-Programm mit eigenem `_start`,
Panic-Handler und direkter Syscall-Instruktion. Es wird als freestanding
ELF-Objekt gelinkt. Der rustc-Zielname `x86_64-unknown-linux-gnu` dient nur als
ELF-Objekt-Backend; es wird keine libc/std einkompiliert. Details und Grenzen:
[LANGUAGES.md](LANGUAGES.md).

## 8. Build

```bash
bash scripts/build.sh          # baut zuerst build/user/*.elf, dann den Kernel
# oder nur die User-Images:
bash scripts/build-user.sh
```

`build/user/` ist Build-Ausgabe, kein Source. Der Kernel bettet die Images per
`include_bytes!` ein; deshalb muss `build-user.sh` vor Cargo laufen.

## 9. Grenzen

- Argumente/Umgebungsvariablen: maximal 8 Einträge und 128 Byte pro String;
  keine Shell-Globbing-/Quoting-Semantik.
- Kein `malloc`, keine User-Space-Datei-I/O, keine Pipes, kein Job-Control.
- M5.1: `init` ist ein Supervisor, aber die Kernel-Shell bleibt die
  interaktive Konsole; `ps` ist das einzige neue User-Coreutil. Die Kernel-Shell
  hat `write`/`cat`/`rm` für den M4-Dateislice; User-Space-`ls`, `cat`, `cp`,
  `mv`, `rm`, Pipes und Redirection fehlen weiterhin.
- `read` ist nicht blockierend.
- Ein Thread pro Prozess.
- Keine Signaturprüfung, keine ASLR.
- Keine Hardware-Verifikation; alle Aussagen sind QEMU/OVMF.
