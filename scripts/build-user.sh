#!/usr/bin/env bash
# Build the freestanding AngelOS user-space programs into ELF64 executables.
# No libc and no UEFI: the loader in the kernel maps these PT_LOAD segments.
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
OUT="$ROOT/build/user"
export PATH="$HOME/.cargo/bin:$PATH"
mkdir -p "$OUT"

# -mcmodel=large: user images are linked at USER_BASE (512 GiB) so that they
# cannot overlap the kernel identity map. Absolute addresses then need 64-bit
# immediates, which is what the large code model emits.
CFLAGS=(
    -std=c11 -O2 -g0 -ffreestanding -fno-builtin -fno-stack-protector
    -fno-pic -fno-pie -fno-asynchronous-unwind-tables -mno-red-zone -mcmodel=large
    -Wall -Wextra -Werror
)
CXXFLAGS=(
    -std=c++17 -O2 -g0 -ffreestanding -fno-builtin -fno-stack-protector
    -fno-pic -fno-pie -fno-asynchronous-unwind-tables -fno-exceptions -fno-rtti
    -fno-threadsafe-statics -mno-red-zone -mcmodel=large -Wall -Wextra -Werror
)
LDFLAGS=(
    -nostdlib -static -no-pie -Wl,-T,"$ROOT/user/user.ld"
    -Wl,-e,_start -Wl,--build-id=none
)

gcc "${CFLAGS[@]}" -c "$ROOT/user/runtime.c" -o "$OUT/runtime.o"
for app in hello info id memtest syscall_test spawn_test multi ush init ps fault stackoverflow isolation_child isolation sysbench ring kernelaccess codewrite sleepyield exitcode exitstatus args argspawn python; do
    gcc "${CFLAGS[@]}" -c "$ROOT/user/$app.c" -o "$OUT/$app.o"
    gcc "${LDFLAGS[@]}" "$OUT/runtime.o" "$OUT/$app.o" -o "$OUT/$app.elf"
done

# C++17 without libstdc++: same ELF64 loader, same C runtime, no exceptions/RTTI.
# The supervised test service reads its attempt number from argv. Only this
# image needs the argc/argv bootstrap declaration.
gcc "${CFLAGS[@]}" -DANGEL_MAIN_ARGS -c "$ROOT/user/service.c" -o "$OUT/service.o"
gcc "${LDFLAGS[@]}" "$OUT/runtime.o" "$OUT/service.o" -o "$OUT/service.elf"

# C++17 without libstdc++: same ELF64 loader, same C runtime, no exceptions/RTTI.
g++ "${CXXFLAGS[@]}" -c "$ROOT/user/hello_cpp.cpp" -o "$OUT/hello_cpp.o"
gcc "${LDFLAGS[@]}" "$OUT/runtime.o" "$OUT/hello_cpp.o" -o "$OUT/hello_cpp.elf"

# Rust no_std. The ELF object backend is x86_64-unknown-linux-gnu, but this
# target is used only to emit a freestanding object; no libc or std is linked.
if ! command -v rustc >/dev/null 2>&1; then
    echo "[user] rustc is required for the no_std language image" >&2
    exit 1
fi
rustc --edition 2021 --target x86_64-unknown-linux-gnu -O -C panic=abort \
    -C relocation-model=static -C code-model=large --emit=obj \
    -o "$OUT/hello_rust.o" "$ROOT/user/hello_rust.rs"
gcc "${LDFLAGS[@]}" "$OUT/hello_rust.o" -o "$OUT/hello_rust.elf"

# Dynamic-loader proof: a PIC shared object and a position-independent
# executable with its own _start and no libc. The kernel loader maps the PIE,
# finds DT_NEEDED on the AngelFS library path and relocates the call and the
# global symbol before the program starts.
DYN_CFLAGS=(
    -std=c11 -O2 -g0 -ffreestanding -fno-builtin -fno-stack-protector
    -fno-asynchronous-unwind-tables -mno-red-zone -Wall -Wextra -Werror
)
mkdir -p "$OUT/dyn-test"
gcc "${DYN_CFLAGS[@]}" -fPIC -Wa,--noexecstack \
    -c "$ROOT/user/dyn-test/lib.c" -o "$OUT/dyn-test/lib.o"
gcc -nostdlib -shared -Wl,-soname,libangel_dyn.so -Wl,--hash-style=both \
    -Wl,--build-id=none -Wl,-z,noexecstack \
    -o "$OUT/libangel_dyn.so" "$OUT/dyn-test/lib.o"
gcc "${DYN_CFLAGS[@]}" -fPIE -Wa,--noexecstack \
    -c "$ROOT/user/dyn-test/main.c" -o "$OUT/dyn-test/main.o"
gcc -nostdlib -pie -Wl,--no-dynamic-linker -Wl,-e,_start \
    -Wl,--build-id=none -Wl,-z,noexecstack -Wl,--no-as-needed \
    -Wl,-rpath,/usr/lib \
    -o "$OUT/dyn_test.elf" "$OUT/dyn-test/main.o" \
    -L"$OUT" -langel_dyn

# A deliberately malformed ELF for loader validation tests: valid header magic,
# truncated program-header table / impossible segment.
printf '\177ELF\002\001\001\000' >"$OUT/bad.elf"
printf '\000\000\000\000\000\000\000\000' >>"$OUT/bad.elf"
# Valid hello image with a deliberately wrong magic byte.
printf '\000' >"$OUT/badmagic.elf"
tail -c +2 "$OUT/hello.elf" >>"$OUT/badmagic.elf"
# Valid executable with the first PT_LOAD marked writable and executable.
cp "$OUT/hello.elf" "$OUT/badwx.elf"
printf '\007\000\000\000' | dd of="$OUT/badwx.elf" bs=1 seek=68 conv=notrunc status=none

echo "[user] built $(find "$OUT" -maxdepth 1 -name '*.elf' | wc -l) ELF images in $OUT"
