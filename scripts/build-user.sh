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
for app in hello info id memtest syscall_test spawn_test multi ush ps fault stackoverflow isolation_child isolation sysbench ring kernelaccess codewrite sleepyield exitcode exitstatus args argspawn python permtest ipc_test ipc_probe ipc_crash ipc_peer ipc_exchange ipc_net_probe video_attacker r3hello r3fault r3priv; do
    gcc "${CFLAGS[@]}" -c "$ROOT/user/$app.c" -o "$OUT/$app.o"
    gcc "${LDFLAGS[@]}" "$OUT/runtime.o" "$OUT/$app.o" -o "$OUT/$app.elf"
done

# The wallpaper test decoder runs in its own ring-3 address space. Keep its
# bounded media parser out of the privileged kernel image.
gcc "${CFLAGS[@]}" -DANGEL_MAIN_ARGS -c "$ROOT/user/video_decoder.c" -o "$OUT/video_decoder.o"
gcc "${CFLAGS[@]}" -c "$ROOT/user/video_codec.c" -o "$OUT/video_codec.o"
gcc "${LDFLAGS[@]}" "$OUT/runtime.o" "$OUT/video_codec.o" "$OUT/video_decoder.o" -o "$OUT/video_decoder.elf"

# Freestanding Linux x86-64 probe: its own _start, no AngelOS runtime and no
# libc. The linker emits ELFOSABI_NONE, so set EI_OSABI to ELFOSABI_LINUX (3)
# explicitly; the kernel loader uses OSABI 3 to select the Linux syscall table.
gcc -c "$ROOT/user/linux-probe/start.S" -o "$OUT/linux-probe-start.o"
gcc "${CFLAGS[@]}" -c "$ROOT/user/linux-probe/probe.c" -o "$OUT/linux-probe-probe.o"
gcc "${LDFLAGS[@]}" "$OUT/linux-probe-start.o" "$OUT/linux-probe-probe.o" -o "$OUT/linux-probe.elf"
printf '\003' | dd of="$OUT/linux-probe.elf" bs=1 seek=7 conv=notrunc status=none
# init links its shared parser/order/backoff module (also host-tested).
gcc "${CFLAGS[@]}" -c "$ROOT/user/initlib.c" -o "$OUT/initlib.o"
gcc "${CFLAGS[@]}" -c "$ROOT/user/init.c" -o "$OUT/init.o"
gcc "${LDFLAGS[@]}" "$OUT/runtime.o" "$OUT/initlib.o" "$OUT/init.o" -o "$OUT/init.elf"
gcc "${CFLAGS[@]}" -c "$ROOT/user/linux-probe/child.c" -o "$OUT/linux-probe-child.o"
gcc "${LDFLAGS[@]}" "$OUT/linux-probe-start.o" "$OUT/linux-probe-child.o" -o "$OUT/linux-probe-child.elf"
printf '\003' | dd of="$OUT/linux-probe-child.elf" bs=1 seek=7 conv=notrunc status=none
# Socket probe: also a freestanding OSABI-3 Linux image with the same entry.
gcc "${CFLAGS[@]}" -c "$ROOT/user/socket-probe.c" -o "$OUT/socket-probe.o"
gcc "${LDFLAGS[@]}" "$OUT/linux-probe-start.o" "$OUT/socket-probe.o" -o "$OUT/socket-probe.elf"
printf '\003' | dd of="$OUT/socket-probe.elf" bs=1 seek=7 conv=notrunc status=none

# C++17 without libstdc++: same ELF64 loader, same C runtime, no exceptions/RTTI.
# The supervised test service reads its attempt number from argv. Only this
# image needs the argc/argv bootstrap declaration.
gcc "${CFLAGS[@]}" -DANGEL_MAIN_ARGS -c "$ROOT/user/service.c" -o "$OUT/service.o"
gcc "${LDFLAGS[@]}" "$OUT/runtime.o" "$OUT/service.o" -o "$OUT/service.elf"

# Boot-volume Ring-3 programs: file I/O plus argv, and lazy brk heap growth.
for app in r3cat r3heap; do
    gcc "${CFLAGS[@]}" -DANGEL_MAIN_ARGS -c "$ROOT/user/$app.c" -o "$OUT/$app.o"
    gcc "${LDFLAGS[@]}" "$OUT/runtime.o" "$OUT/$app.o" -o "$OUT/$app.elf"
done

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

rustc --edition 2021 --target x86_64-unknown-none -O -C panic=abort \
    -C relocation-model=static -C code-model=large -C strip=symbols -C link-arg=-T"$ROOT/user/browser/browser.ld" \
    -o "$OUT/browser.elf" "$ROOT/user/browser/main.rs"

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
