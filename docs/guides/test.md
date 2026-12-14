# Test

Read from commit `e091c09`. Line numbers refer to that tree.

Every test here boots the kernel in QEMU with OVMF, types commands into the
serial console and greps the serial log. There is no unit-test framework in the
tree: the kernel's own self-tests run at the shell prompt and print `PASS` or
`FAIL`, and the host scripts assert on those lines.

## What runs

| Script | `make` target | Boots | Hard cap | Assertions | Extra tools |
| --- | --- | --- | --- | --- | --- |
| `scripts/smoke.sh` | `make smoke` | 1 | 45 s | 9 | none |
| `scripts/test.sh` | `make test` | 1 | 600 s | 193 + 1 host check | `parted`, `dosfstools`, `mtools`, `python3` |
| `scripts/test-installer.sh` | `make test-installer` | 3 | 38 s, 30 s, 30 s | 16 | image tools |
| `scripts/test-persistence.sh` | `make test-persistence` | 4 | 45 s each | 21 | image tools |
| `scripts/test-recovery.sh` | `make test-recovery` | 3 | 45 s each | 7 | image tools, `python3` |
| `scripts/test-storage.sh` | none | 1 | 45 s (QEMU), then the host test | 5 | `rustc`, `python3` |
| `scripts/test-fault.sh` | none | 1 | 420 s | 20 | none |
| `scripts/screenshot.sh` | `make screenshot` | 4 | 45 s each | 0 | `Pillow` |

The two newest scripts have no `make` target. Run them directly.
`scripts/test-storage.sh` runs a host unit test (`tests/ahci_prdt.rs`, compiled
with `rustc`) and then one QEMU boot; `scripts/test-fault.sh` boots a machine
with 1536 MiB and 4 vCPUs and stops QEMU from the monitor once the fatal line
is on the log (`scripts/test-fault.sh:24`, `scripts/test-fault.sh:25`).

`scripts/smoke.sh`, `scripts/test.sh` and `scripts/debug.sh` build first
(`scripts/smoke.sh:20`, `scripts/test.sh:19`, `scripts/debug.sh:21`) and all of
them source `scripts/emulator-env.sh` to find QEMU and OVMF.
`scripts/test-persistence.sh` builds nothing: it copies
`build/AngelOS-baremetal.img`, so run `make image` (or `make test`) first.

## smoke: the fast gate

`scripts/smoke.sh` boots the ESP as a QEMU `fat:rw:` directory
(`scripts/smoke.sh:79`), not the disk image, so it needs no image tools. Settings
are fixed: `q35`, 512 MiB, `-cpu max`, one vCPU (`scripts/smoke.sh:72`), no
display, COM1 on stdio (`scripts/smoke.sh:68`).

It sends seven keystroke batches and asserts nine strings: six with `expect`
(`scripts/smoke.sh:108`-`111`, `scripts/smoke.sh:115`, `scripts/smoke.sh:116`)
and three with `expect_re` (`scripts/smoke.sh:112`-`114`). The
regular expressions exist because some kernel lines pad columns with several
spaces.

```
firmware released
Kernel initialization successful.
to shell prompt
AngelOS! 0.1.0
[vfs] self-test +40 checks, 0 failures: PASS
[heap] self-test +50 checks: PASS
[vfs] list +/tmp
ush> 
Hello AngelOS! from Ring 3
```

A green smoke run proves the loader handed off, the kernel reached ring 3 and
the ring-3 shell answered. It does not touch storage, SMP, the users or the
installer.

## test: the full run

`scripts/test.sh` is the full suite. Steps in order:

| Step | Where |
| --- | --- |
| build everything into `build/` | `scripts/test.sh:19` |
| build the raw GPT image `build/AngelOS-baremetal.img` | `scripts/test.sh:22` |
| write an 8 MiB NVMe image with `ANGEL-NVME-TEST!` at LBA 0 | `scripts/test.sh:27` |
| start `scripts/bt-hci-emulator.py` on a Unix socket as a COM2 HCI controller | `scripts/test.sh:42` |
| copy OVMF vars, boot with 2 vCPUs by default | `scripts/test.sh:66` |
| type 100 `printf` commands with fixed sleeps | `scripts/test.sh:70`-`270` |
| stop QEMU after `VECTOR_ALLOC_DONE` and the fatal report | `scripts/test.sh:287` |
| strip ANSI escapes to `build/serial-clean.log` | `scripts/test.sh:333` |
| host-side NVMe LBA 1 pattern readback | above `scripts/test.sh:357` |
| 193 string assertions | `scripts/test.sh:359`-`577` |

QEMU settings: `q35`, 512 MiB, `-cpu max`, `-smp 2`, two ISA serial ports
(COM1 `0x3f8` irq 4 to stdio, COM2 `0x2f8` irq 3 to the HCI socket), the bare
metal image on the AHCI path, a separate `nvme` device, a monitor socket
(`scripts/test.sh:307`).

The run ends with `fault`, which executes `int3` in the kernel. The driver waits
for the unique `VECTOR_ALLOC_DONE` marker and the line
`fatal: stage 2 has no fault recovery` before it quits QEMU, so a slow TCG run
does not lose queued output.

### What the 193 assertions cover

The script has 192 `expect` calls and one `expect_absent` call
(`scripts/test.sh:368`); the `expect_absent` call itself is at
`scripts/test.sh:467` and forbids `FAIL` anywhere in the log. Grouped:

| Area | Example assertion |
| --- | --- |
| boot and banner | `own IDT, PIC remapped`, `to shell prompt`, `AngelOS! 0.1.0  (release build` |
| exception entry | `exception 3 (breakpoint)`, `fatal: stage 2 has no fault recovery` |
| memory | `NX/W^X: 9 checks: PASS`, `map/translate/unmap: PASS`, `alloc/free cycles, 1000 coalescing rounds: PASS` |
| heap | `[heap] self-test`, `GlobalAlloc: Box, Vec` |
| framebuffer | `[splash] self-test    21 checks, 0 failures: PASS` |
| ACPI and APIC | `MADT cpus=$CPUS`, `[apic] irq        ISA IRQ0 -> GSI 2 -> vector 0x50` |
| IRQ routing | `159 vectors allocated, 159 free after, reuse=yes unique=yes: PASS` |
| PCI, AHCI, GPT | `[pci] 00:1f.2`, `signature 0xaa55`, `header CRC yes`, `entries CRC yes` |
| NVMe and block layer | `[nvme] write      LBA 1` with 512 bytes, `[block] self-test  16 checks, 0 failures: PASS` |
| SMP and scheduler | `APs online $APS/$APS`, `[sched] steal`, `[sched] bench` |
| benchmark and profile | `ANGEL BENCH`, `3 samples per metric, median`, `tick         1000 Hz` |
| ring 3 | `[user] summary 15 checks, 0 failures: PASS`, `ring: cs=51 CPL=3 PASS` |
| service supervisor | `[init] restart policy: starting next attempt`, `[ps] pid=2 ppid=1 state=run` |
| accounts | `[users] self-test 20 checks, 0 failures: PASS`, `permission denied: 'useradd' requires root` |
| VFS | `[vfs] self-test 40 checks, 0 failures: PASS`, `[vfs] error     mkdir /root/denied: permission denied` |

The profile lines come from the `profile latency` command in the input
schedule: the run switches from the boot profile to `ANGEL ULTRA LOW LATENCY`
(1000 Hz) before the benchmark.

### The one host-side check

After QEMU exits, a Python snippet reads the NVMe backing file and requires LBA 1
to start with `ANGEL-BLOCK-WRITE` followed by `(i ^ 0xA5)` for the rest of the
sector. That is the only assertion that does not read the serial log, and it
catches a driver that reports success without writing.

## The extra suites

| Suite | Boots | What each boot does |
| --- | --- | --- |
| `test-storage.sh` | 1 | builds, then types `block info` and `block test` and requires the descriptor line `prdtl 1 \| prdbc 4096` (`scripts/test-storage.sh:135`) |
| `test-fault.sh` | 1 | boots with 1536 MiB and 4 vCPUs, requires RAM above 1 GiB mapped, per-CPU IST stacks and a full `[fault]` report, and forbids `kernel panic` |
| `test-installer.sh` | 3 | install onto a blank 128 MiB disk and require `install     disk 1: PASS`; boot the target alone; boot it again and find the directory and the account |
| `test-persistence.sh` | 4 | create a directory, a file and a password-protected account; find them again; delete the file; delete the directory and the account; require both gone |
| `test-recovery.sh` | 3 | create data; zero the primary `ANGELDIR` superblock on the host; boot twice and require the tree from the backup plus a healed primary |

`test-storage.sh` has five checks: one for the host test result and four
strings in the serial log. Its build step is unconditional
(`scripts/test-storage.sh:57`), so a syntax error in the planner fails the
script before QEMU starts.

`test-fault.sh` has 18 `expect` calls and two `expect_absent` calls, so 20
checks. It needs no extra tool, but it needs a kernel that halts on a ring-0
page fault, which is the current policy.

`test-installer.sh` counts 16 checks: six on the install log, seven on the first
boot of the target, three on the second. It refuses `install 0` because that is
the installer's own medium.

`test-persistence.sh` runs four boots against one writable image and its 21
checks include two negative ones: the removed directory and the removed account
must not appear in the fourth log.

`test-recovery.sh` finds the `AngelData` LBA by parsing the GPT on the host,
writes 512 zero bytes over the primary superblock, and then requires
`persistent directories: PASS` in both following boots. The last check reads the
first eight bytes of the primary superblock back and requires `ANGELDIR`.

## Reading a failure

| Symptom | Meaning |
| --- | --- |
| `  FAIL  missing: <text>` | the string never reached the serial log |
| `  FAIL  unexpected: FAIL` | the log contains `FAIL` somewhere the suite forbids it |
| `[test] N assertion(s) failed; log: build/serial-clean.log` | at least one assertion failed; exit status 1 |
| `[test] qemu exited with status N` | QEMU died early; 124 (the `timeout` kill) and 0 are accepted |
| `[env] qemu-system-x86_64 not found` | no emulator; run `python3 scripts/fetch-emulator.py` |

The clean log is the one to read. Strip escapes by hand with:

```
sed 's/\x1b\[[0-9;]*m//g' build/serial.log > /tmp/serial.txt
```

There is no way to run a single group. `scripts/test.sh` always types the whole
schedule. To check one area, grep the clean log for its lines.

## Documentation gate

`scripts/check-docs.py` fails when a relative link in `README.md` or
`docs/**/*.md` points at a missing path, or when `CHANGELOG.md` has no section
for the version in `kernel/Cargo.toml`. A link with no extension is treated as a
wiki page and `.md` is appended. Extension-less links are the only case where a
suffix is added; `docs/wiki/` relies on that rule.

Run it directly:

```
python3 scripts/check-docs.py
```

## CI

| Workflow | Trigger | Runs |
| --- | --- | --- |
| `.github/workflows/verify.yml` | every push, every pull request | `scripts/build.sh`, `cargo check --workspace`, `scripts/smoke.sh`; uploads serial logs on failure |
| `.github/workflows/nightly.yml` | `17 3 * * *` and manual | build, check, smoke, `test.sh`, persistence, recovery, installer |
| `.github/workflows/docs.yml` | every push, every pull request | `python3 scripts/check-docs.py` |
| `.github/workflows/release.yml` | tag `v*` | image and checksum, draft release |

`verify.yml` skips the boot step and passes when the runner has no
`qemu-system-x86_64`; the nightly job always runs the full set.

## Limits

- QEMU with OVMF only. No test in the tree touches a physical machine.
- Timing is fixed sleeps. A slow host can type a command before the shell is
  ready; the caps (45 s smoke, 600 s full) hide a hang, they do not diagnose it.
- Assertions read the serial log. A self-test that prints `PASS` without testing
  anything passes too.
- `scripts/smoke.sh` boots the ESP directory, not the disk image, so the GPT,
  AHCI and AngelFS paths are only covered by the slower suites.
- `scripts/test-storage.sh` and `scripts/test-fault.sh` are not in CI and have no
  `make` target, so they only run when someone types them.
- `scripts/test-fault.sh` expects the specific memory total: a machine with a
  different `ANGEL_FAULT_MEM` needs the `393216 frames` line changed too.
- No coverage measurement, no fuzzing, and no test for a machine without COM1.

## See also

- [Build](build.md)
- [Debug](debug.md)
- [Release](release.md)
- [Contribute](contribute.md)
- [Boot](../architecture/boot.md)
- [Storage](../architecture/storage.md)
- [Security](../architecture/security.md)
- [Support matrix](../hardware/support-matrix.md)
- [Baseline](../performance/baseline.md)
