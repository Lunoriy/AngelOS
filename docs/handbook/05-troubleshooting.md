# 05 Troubleshooting

This page covers the failure classes the code reports. Each entry says what the
message means and what to check. The messages are copied from the scripts in
this repository.

## Build failures

The build scripts stop on the first problem and name it. The full table with
file references is in `docs/guides/build.md`.

| Message | Meaning | Check |
| --- | --- | --- |
| `[build] unknown ANGEL_PROFILE='x' (use dev or release)` | a bad profile name | use `dev` or `release` |
| `[splash] ERROR: an asset exists, but Pillow is not installed.` | `docs/images/banner-light.jpg` is there, Pillow is not | install Pillow for the `python3` you run |
| `[user] rustc is required for the no_std language image` | no host `rustc` on `PATH` | source the engine or add it to `PATH` |
| `can't find crate for 'core'` | one of the two Rust targets is missing | let rustup install the targets from `rust-toolchain.toml` |
| `[build] expected binary missing: .../angel-boot.efi` | the loader crate produced no file | read the cargo error above the line |
| `[build] expected installer missing: ...` | the installer did not build | the installer needs `build/esp/EFI/BOOT` from the step before |
| `[image] missing tool: parted` | a host tool for the image is absent | install `parted dosfstools mtools` |
| `[uefi] missing tool: xorriso` | no tool for the ISO step | install `xorriso` or skip `scripts/build-uefi.sh` |
| `[uefi] cannot read VERSION from kernel/src/main.rs` | the `VERSION` constant moved | `scripts/build-uefi.sh` reads it with `sed` |

A cargo error above one of these lines is the real cause. The script message
only says which artifact is missing.

## Missing `build/user/*.elf`

The kernel embeds the ring-3 images at compile time, in `kernel/src/elf.rs`:

```rust
pub const HELLO: &[u8] = include_bytes!("../../build/user/hello.elf");
```

There are 30 such lines, including `bad.elf`, `badmagic.elf` and `badwx.elf`
for the loader rejection tests. If one file is missing, the compiler stops with
an error that names the path it could not read, and no kernel is produced.

What to check:

- `build/user/` exists and holds the images. `scripts/build-user.sh` writes them
  and `scripts/build.sh` calls it first.
- The `gcc`, `g++` or `rustc` error above the compiler error. The user build
  fails as a whole; the missing `.elf` is the symptom.
- `make check` on a clean clone fails for this reason. Build before you check.

## Gate failures

A gate is a script that exits non-zero when a check fails. Three exist.

**`scripts/test.sh` and `scripts/test-storage.sh`** print one line per assertion
and count failures:

```text
  ok    Kernel initialization successful.
  FAIL  missing: [block] self-test  16 checks, 0 failures: PASS
```

A `FAIL` names the log line it did not find. The run ends with
`[test] N assertion(s) failed; log: build/serial-clean.log` and exit status 1.
Read the escape-free log and find the last assertion before the gap: that is
where the boot or the command stopped.

**`python3 scripts/check-docs.py`** is the documentation gate. It resolves every
relative link in `README.md` and `docs/**/*.md` and requires a `CHANGELOG.md`
section for the kernel version:

```text
documentation check failed:
  docs/handbook/02-build.md: missing path: docs/handbook/07-x.md
  CHANGELOG.md has no entry for version 0.1.0 (add a section such as '## [0.1.0] - YYYY-MM-DD')
```

A missing path means the link target does not exist at that relative location. A
link without a file extension is resolved as a page link with `.md` added, which
is how `docs/wiki/` is written.

**The build itself.** `set -euo pipefail` ends a script at the first failing
command. There is no summary line for that case; the last command output is the
report.

## A fault, with its number

A kernel fault prints one block and halts. The number after `exception` is the
CPU vector:

```text
[fault] exception 14 (page fault)  error=0x0
[fault] cpu=0 vector=14 error=0x0 ist=4
[fault] rip=0x0000000004026a36  rsp=0x000000005bf8fde8  cs=0x0008  rflags=0x0000000000000246
[fault] cr2=0xffff900000000000  (page fault linear address)
[fault] stack=0x00000000047dd070 frame=0x00000000047dd038  (cpu 0 IST4 stack)
[fault] fatal: stage 2 has no fault recovery - halting, context preserved on the IST stack
```

| Vector | Name | First thing to check |
| --- | --- | --- |
| 2 | NMI | the gate exists, but no delivery was ever observed |
| 3 | breakpoint | `fault` triggers this on purpose; `scripts/test.sh` expects it at the end |
| 8 | double fault | the stack itself is broken; vector 8 has its own 16 KiB IST stack |
| 13 | general protection | a bad selector or a privileged instruction |
| 14 | page fault | `cr2` holds the address that could not be mapped |
| 18 | machine check | a hardware report; its own 4 KiB IST stack |

`rip` is the instruction that faulted. If `cs & 3 == 3`, the fault came from
ring 3 and only that process is killed; the fatal line above appears for ring-0
faults. `fault` halts the kernel by design.

## Block write out of range

The block layer has typed errors. The one for an address past the end of a
device is `Error::OutOfRange`, and its text is `LBA outside the device`. It
appears in two places:

- `block stats` prints the last recorded error:
  `[block] stats      errors N | invalidations N | last 'LBA outside the device'`
- The block self-test reads one sector past the NVMe namespace on purpose and
  requires this error, so a `FAIL` on that check means the range check did not
  fire.

What to check:

- The LBA and the device. The check compares against the namespace size.
- The device type. For AHCI the capacity is not queried (`sectors 0`, reported
  as `blocks; capacity not queried`), and a zero size accepts every LBA. Only
  NVMe can report this error today.
- For a write, `block info` first: `available yes` and a non-zero sector count
  mean the device is usable. A 4K namespace is refused earlier, with
  `block layer supports only 512-byte NVMe LBAs`.

## See also

- [Build](02-build.md): the full build order and its messages.
- [Run in QEMU](03-run-in-qemu.md): reading the serial log.
- [Fault policy](../FAULTS.md): the five IST stacks and the report fields.
- [Debug guide](../guides/debug.md): GDB and the "log stops" table.
