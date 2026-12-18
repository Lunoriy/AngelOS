# FAQ

1. **Is AngelOS a Linux distribution?**
   No. It has its own UEFI loader, kernel, page tables, scheduler, filesystem and syscall ABI. The kernel is `no_std` Rust with no external crates, and there is no Linux kernel, no libc and no POSIX layer underneath. The shell is `angel` in the kernel and `ush` in ring 3. A partial Linux ABI layer lets `linux-run` start simple static Linux binaries, but it is not a Linux system.

2. **Will it boot on my real PC from a USB stick?**
   Not proven. Every recorded boot used QEMU with OVMF, and no physical machine has run AngelOS. It is x86-64 UEFI only, Secure Boot must be off, and the installer path exists but has been tested on QEMU disk images only. Keep a Linux live stick around if you try it.

3. **Can I run Linux programs?**
   Not in general. Native user programs are freestanding ELF64 images built with this tree's runtime and linked at `0x80_0000_0000`; they use the native syscalls for files, processes, memory, pipes, signals, IPC and threads. `linux-run` adds a partial Linux x86-64 syscall ABI (console, memory, files, process start and some sockets) for simple static binaries. There is no libc, no full POSIX layer and no dynamic ELF interpreter on `main`.

4. **What do I need to build it, and is there an ISO build?**
   Rust stable with the `x86_64-unknown-none` and `x86_64-unknown-uefi` targets, `gcc`/`g++`, `python3` with Pillow, and QEMU with OVMF. Disk images additionally need `parted`, `dosfstools` and `mtools`. Run `make build`, `make run` and `make smoke`. If QEMU is missing, `python3 scripts/fetch-emulator.py` fetches a local copy without root. `scripts/build-uefi.sh` builds the UEFI artifacts and ISO; ordinary development uses the directory ESP with `make run`.

5. **What is the difference between `angel` and `ush`?**
   `angel` is the kernel shell. It owns storage, accounts, configuration and most diagnostics, and it starts only after `angelos login:` or the graphical login card. `ush` is a user program started with `run ush`; it reaches the kernel only through syscalls and returns to `angel` when it exits. On a fresh image the first boot asks you to set a root password before any shell appears.

6. **Where are my files and how much can I store?**
   On the `AngelData` GPT partition. The VFS accepts 1024 nodes, 620 files and 256 KiB per file. AngelFS version 2 is the block filesystem inside `AngelData` (starts at sector 2048) with 620 inodes, 32 directory blocks per directory, 8 direct plus one indirect block per file and a 256 KiB file limit. The legacy fixed store holds up to 64 directories, 16 files of 4096 bytes and 8 accounts and is the fallback for paths outside a mount. See [Files](Files.md).

7. **Why do changes disappear when I run `make run`?**
   `scripts/run.sh` attaches `build/esp` as a FAT directory. That boot has no raw disk image and no `AngelData` partition, so there is nowhere persistent for the store to write. Build and boot a GPT image (`make image` or the installer image) to get persistent files and accounts.

8. **Does networking work, and can it fetch HTTPS?**
   On `main` there is a polled stack with Ethernet, ARP, IPv4, ICMP, UDP, DNS and a DHCP client over Intel e1000/e1000e (QEMU tested) and Realtek r8169 (host fake-bus tests only); no physical NIC has been tried. The kernel also has TCP/UDP socket state in `kernel/src/net/`. The browser has its own TCP client and a TLS 1.3 client that validates certificate chains against 19 compiled trust anchors, checks host names and validity dates and performs OCSP/CRL revocation checks. There is no IPv6 and no native socket syscall; `linux-run` has a partial Linux socket ABI.

9. **Can I install extra programs?**
   Yes, with `pkg`. The package manager is in `main`: `pkg list|available|update|install|remove|info`. Packages are ustar archives with a manifest, a `.sha256` sidecar and an index; `pkg update` checks a minisign/Ed25519 signature on the index, and installs check HTTP 200, size, SHA-256 and an optional `.minisig`. Files and archives must fit the VFS limits (256 KiB per file). See [Packages](Packages.md).

10. **Does USB work, and is anything tested on real hardware?**
    On `main`, the xHCI driver handles a HID boot keyboard, a HID boot mouse and up to two read-only mass-storage sticks on root ports. Keyboard and mouse were observed in QEMU with `-device qemu-xhci`; storage reads, GPT/FAT32 mounting at `/usb` and hot-plug have host tests only. There are no hubs. PS/2 keyboard, mouse and multi-touch are polled. Nothing in this repository has ever been tested on physical hardware; every boot proof is QEMU with OVMF plus host unit tests.

### Can it run Linux or POSIX programs?

No full Linux or POSIX environment. There is no libc, no dynamic linker and no ELF interpreter on `main`. Native programs are static ELF64 images. `linux-run` implements a subset of the Linux x86-64 syscall ABI for simple static binaries.

### Which languages can user programs be written in?

C11, C++17 without libstdc++, `no_std` Rust, and a native Python 3 subset that is not CPython. All of them produce the same freestanding ELF64 image. See [Ring 3](../RING3.md).

### What is `ush`?

A small ring-3 shell started from the kernel shell with `run ush`. It accepts `help`, `banner`, `hello`, `info`, `memtest` and `exit`. The interactive environment is the kernel shell, `angel`. See [Shell](Shell.md).

### Why are there no crates?

The kernel has zero external dependencies by decision, recorded in [ADR-0002](../adr/0002-no-std-no-crates.md). A small own implementation is preferred while it stays maintainable. The kernel depends only on the workspace crates under `libs/`.

### Is it safe to install on a disk I care about?

No. The installer replaces the partition table, the ESP and the `AngelData` partition, offers no dual-boot and no rollback, and has never run on real hardware. Use a spare disk or a stick.

### How do I build it?

See [Build and Run](Build-and-Run.md). Short form: `rustup target add x86_64-unknown-none x86_64-unknown-uefi`, then `make build` and `make run`.

### How do I report a bug or propose a change?

Open an issue with the templates in the repository. Code is written and merged by the owner only; see `CONTRIBUTING.md` and `docs/COMMUNITY.md`.

### Are the PASS results reproducible?

They come from `scripts/test.sh` and the related scripts, on the QEMU and OVMF versions named in `docs/NETWORK.md` and the test logs. They are evidence for that emulator, not for other hardware. The scripts print the log paths after a run.
More detail: [Home](Home.md), [Testing](Testing.md), [Network](Network.md), [Packages](Packages.md), [Drivers](Drivers.md).
