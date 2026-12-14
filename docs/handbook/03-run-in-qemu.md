# 03 Run in QEMU

`scripts/run.sh` boots the kernel interactively. `scripts/test.sh` boots it
with scripted input. This page shows the commands they run, the flags that
matter and how to read the output.

`scripts/emulator-env.sh` finds QEMU and OVMF. It looks for
`qemu-system-x86_64` on `PATH` and for a firmware pair in `/usr/share/OVMF`,
`/usr/share/ovmf`, `/usr/share/edk2/x64` or `/usr/share/edk2-ovmf`. The file
names differ between distributions; it tries `OVMF_CODE.fd`,
`OVMF_CODE.2m.fd`, `OVMF_CODE_4M.fd` and `OVMF_CODE.secboot.fd`.

## Interactive: the ESP as a directory

```bash
$ make run
```

`scripts/run.sh` builds first, then runs this, with the defaults filled in:

```bash
$ qemu-system-x86_64 \
    -machine q35 -m 512M -cpu max -smp 4 \
    -display none -serial stdio -no-reboot \
    -drive if=pflash,format=raw,readonly=on,file=/usr/share/OVMF/OVMF_CODE.fd \
    -drive if=pflash,format=raw,file=build/OVMF_VARS.fd \
    -drive format=raw,file=fat:rw:build/esp
```

`ANGEL_CPUS`, `ANGEL_MEM` and `ANGEL_CPU` change the vCPU count, the RAM and
the CPU model. `build/OVMF_VARS.fd` is a copy, because OVMF rewrites the
variable store on every boot.

## Scripted: the real disk image

`scripts/test.sh` boots from the GPT image, adds an NVMe namespace, and uses two
16550 UARTs because the Bluetooth test double needs COM2:

```bash
$ qemu-system-x86_64 \
    -machine q35 -m 512M -cpu max -smp 2 \
    -display none \
    -chardev stdio,id=con,mux=off \
    -chardev socket,id=bt,path=build/bt-hci.sock \
    -device isa-serial,iobase=0x3f8,irq=4,chardev=con \
    -device isa-serial,iobase=0x2f8,irq=3,chardev=bt \
    -no-reboot \
    -drive if=pflash,format=raw,readonly=on,file=/usr/share/OVMF/OVMF_CODE.fd \
    -drive if=pflash,format=raw,file=build/OVMF_VARS.fd \
    -drive format=raw,file=build/AngelOS-baremetal.img \
    -drive file=build/nvme-test.img,if=none,format=raw,id=nvme0 \
    -device nvme,drive=nvme0,serial=ANGELNVME \
    -monitor unix:build/qemu-monitor.sock,server=on,wait=off
```

## The flags that matter

| Flag | Effect | What to know |
| --- | --- | --- |
| `-machine q35` | PCIe machine | MCFG is present, so the ECAM path runs; `-machine pc` has no MCFG and uses the legacy `0xCF8` path |
| `-m 512M` | guest RAM | every scripted run uses 512 MiB; the fault test uses more than 1 GiB |
| `-cpu max` | CPU model | exposes SMEP, SMAP and invariant TSC; other models take a path that has not been measured |
| `-smp 4` | vCPU count | with `-smp 1` the SMP self-test reports `FAIL` by design |
| `-display none` | no window | the framebuffer is still set up and drawn, but nothing shows it |
| `-serial stdio` | COM1 on the terminal | the console you read and type into |
| `-chardev` + `-device isa-serial` | two UARTs | what `test.sh` needs: COM1 at `0x3f8`, COM2 at `0x2f8` |
| `-no-reboot` | a reset ends QEMU | remove it to watch a boot loop instead of an exit |
| pflash pair | code and variables | the code side is read-only; the variables side must be writable |
| raw image drive | the disk | AHCI and the GPT parser run against a block device |
| `-device nvme` | an NVMe namespace | the 8 MiB backing file starts with a known pattern |

A `fat:rw:` directory is convenient and not realistic. There is no GPT and no
`AngelData` partition behind it, so the persistent store is unavailable.

## One serial log

`scripts/run.sh` writes to the terminal. To keep a copy:

```bash
$ scripts/run.sh 2>&1 | tee build/serial.log
$ sed 's/\x1b\[[0-9;]*m//g' build/serial.log > build/serial.txt
```

`scripts/test.sh` writes `build/serial.log` and an escape-free copy to
`build/serial-clean.log`. When an assertion fails it names the missing line and
that log, which is the fastest way to see where a boot stopped. Add
`-display gtk` and drop `-display none` to see the screen instead of the text.

## Reading the output

```text
AngelOS! UEFI loader
[loader] file       KERNEL.ELF
[loader] handoff    ExitBootServices
[ core ] loader       UEFI loader released firmware; kernel entry reached
[ boot ] ready        ... ms to shell prompt | profile ANGEL MAX PERFORMANCE
```

| Line | Meaning | If it is missing |
| --- | --- | --- |
| `AngelOS! UEFI loader` | firmware started `BOOTX64.EFI` | the medium was not picked, or there is no GOP console |
| `[loader] file` | the loader read the kernel | `KERNEL.ELF` is not on the loader's volume |
| `[loader] handoff` | `ExitBootServices` succeeded | firmware allocated memory in that window |
| `[ core ] loader` | the kernel runs and validated the handoff | the jump or the validation failed |
| `[ boot ] ready` | the shell is up | a boot stage stopped |

Addresses and timings change on every run. The prompt appears as
`root@angelos:/#` or `user@angelos:/$`. Type `help`.

## Stopping the machine

- `Ctrl+A` then `X` closes QEMU.
- `shutdown` disables interrupts and halts the CPU; QEMU stays alive, and the
test scripts send `quit` through the monitor socket for that reason.
- `reboot` resets through the ACPI reset register, and `-no-reboot` then makes
QEMU exit.

## Limits

- Every command here is from the scripts. I did not boot the kernel while
writing the page, so the output above is the documented example.
- The firmware names above are the Debian ones.
- No run used KVM; TCG timing dominates every timeout.

## See also

- [Build](02-build.md): the artifacts this page boots.
- [Install on hardware](04-install-on-hardware.md): the same image on a stick.
- [Debug guide](../guides/debug.md): GDB, the monitor socket, fault output.
