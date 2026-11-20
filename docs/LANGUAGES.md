# AngelOS! — native language runtimes

Stand: 20. November 2026. Alle Programme sind freestanding ELF64-`ET_EXEC`-Images
für den bestehenden Ring-3-Loader. Es gibt keine Libc, keinen dynamischen Linker,
keine User-Space-Datei-I/O und keinen Paketmanager; die persistente
Dateiablage ist derzeit nur über die Kernel-Shell erreichbar.

## Unterstützte Sprachen

| Sprache | Status | Runtime | Ausgabe |
| --- | --- | --- | --- |
| C11 | nativ, stabil | eigener `runtime.c`-Syscall-Wrapper | `hello`, `id`, `ush`, Tests |
| C++17 | nativ, Smoke-Test | kein libstdc++; C-Runtime, keine Exceptions/RTTI | `hello_cpp` |
| Rust `no_std` | nativ, Smoke-Test | keine std/libc; eigener `_start` + Syscall-Asm | `hello_rust` |
| Python 3 (Subset) | nativer Interpreter, kein CPython | eigener Interpreter in `user/python.c` | `python` |

## C++

`user/hello_cpp.cpp` wird mit `g++ -std=c++17 -ffreestanding -fno-exceptions
-fno-rtti -fno-threadsafe-statics -nostdlib` gebaut und mit `runtime.o` und dem
gemeinsamen Linker-Script gelinkt. Es gibt **keine libstdc++**, keine
Standardbibliothek, keine Ausnahmen, kein RTTI und keine dynamischen
Initialisierer. `puts`/`put_i64` sind über `extern "C"` an die C-Runtime gebunden.

```text
Hello from C++ on AngelOS! (freestanding, no libstdc++)
[user] hello_cpp PASS
```

## Rust `no_std`

`user/hello_rust.rs` ist ein `#![no_std] #![no_main]`-Programm mit eigenem
`_start`, Panic-Handler und direkter `syscall`-Instruktion. Es wird als
freestanding ELF-Objekt gebaut und ohne `runtime.o`/libc gelinkt.

Der rustc-Zielname `x86_64-unknown-linux-gnu` wird nur als ELF-Objekt-Backend
verwendet; es wird **keine** Linux-libc und kein std einkompiliert. Ein
dediziertes `x86_64-unknown-none`-Target ist in dieser Umgebung nicht installiert.

```text
Hello from Rust on AngelOS! (no_std)
[user] hello_rust PASS
```

## Python 3 — nativer Subset-Interpreter

`user/python.c` ist ein eigener, im ELF eingebetteter Interpreter. Er ist
**ausdrücklich nicht CPython** und kein vollständiger Python-3-Interpreter.
Unterstützt werden:

- Integer und Strings (inklusive `\n`/`\t`), `True`/`False`
- Variablen und Zuweisungen
- `+`, `-`, `*`, `/`, `//`, `%` (Integer-Arithmetik)
- `==`, `!=`, `<`, `<=`, `>`, `>=`, `and`, `or`, `not`
- `print(...)`, `if`/`else`, `while`, `for ... in range(...)`, `pass`
- `#`-Kommentare und vier Leerzeichen Einrückung

Nicht vorhanden: Funktionen/`def`, Klassen, Module/Imports, Floats, Listen/
Dicts, Slices, Comprehensions, Exceptions, Datei-I/O, REPL und beliebige
`.py`-Dateien. Das ausführbare Image enthält ein festes Demo-/Selbsttest-Skript:

```text
python-subset: native Python 3 subset (not CPython)
i = 1
...
sum = 15
arithmetic OK
while 0
while 1
while 2
python-subset: self-test PASS
[user] python PASS
```

Ein echter CPython-Port würde mindestens eine POSIX-/Libc-Schicht, Heap,
Datei-I/O, dynamisches Laden und wesentlich mehr Kernel-ABI voraussetzen. Das
ist mit diesem Stand nicht als „CPython läuft“ darstellbar.

## Build

```bash
bash scripts/build-user.sh     # C, C++, Rust und Python -> build/user/*.elf
bash scripts/build.sh          # zusätzlich Kernel + ESP
```

Voraussetzungen: `gcc`, `g++`, `rustc` (stable). Der Rust-Compiler wird aus
`$HOME/.cargo/bin` in den PATH genommen; `scripts/build.sh` macht das bereits.

## Shell

```text
user run hello_cpp
user run hello_rust
user run python
user test                  # 15 Checks, inklusive Sprach-Smoke-Tests
```

## Grenzen

- Keine dynamischen Bibliotheken, kein Loader für `.so`, kein `dlopen`.
- Keine C++-Standardbibliothek, keine Exceptions, kein RTTI.
- Keine Rust-`std`, keine Allokatoren, keine Threads im User-Space.
- Python ist ein definierter Subset-Interpreter, kein CPython.
- Keine echte Python-Datei-/REPL-Ausführung; das Demo-Skript ist eingebettet.
- Keine Hardware-Verifikation; alle Läufe sind QEMU/OVMF.
