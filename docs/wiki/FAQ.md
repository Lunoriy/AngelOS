# FAQ

1. **Is AngelOS a Linux distribution?**
   No. It has its own UEFI loader, kernel, page tables, scheduler, filesystem and syscall ABI. The kernel is `no_std` Rust with no external crates, and there is no Linux kernel, no libc and no POSIX layer underneath. The shell is `angel` in the kernel and `ush` in ring 3.

2. **Will it boot on my real PC from a USB stick?**
   Not proven. Every recorded boot used QEMU with OVMF, and no physical machine has run AngelOS. It is x86-64 UEFI only, Secure Boot must be off, and the installer path exists but has only been tested on QEMU disk images. Keep a Linux live stick around if you try it.

3. **Can I run Linux programs?**
   No. User programs are freestanding ELF64 images built with this tree's runtime and linked at `0x80_0000_0000`. They talk to the kernel through 15 syscalls (`write`, `read`, `exit`, `getpid`, `yield`, `sleep`, `mmap`, `munmap`, `spawn`, `wait`, `close`, `spawn_args`, `getuid`, `getgid`, `proc_list`). There is no dynamic loader, no libc, no `fork` and no `exec`. The ring-3 shell `ush` has four small commands.

4. **What do I need to build it, and is there an ISO build?**
   Rust stable with the `x86_64-unknown-none` and `x86_64-unknown-uefi` targets, `gcc`/`g++`, `python3` with Pillow, and QEMU with OVMF. Disk images additionally need `parted`, `dosfstools` and `mtools`. Run `make build`, `make run` and `make smoke`. If QEMU is missing, `python3 scripts/fetch-emulator.py` fetches a local copy without root. `scripts/build-uefi.sh` builds the UEFI artifacts and ISO; ordinary development uses the directory ESP with `make run`.

5. **What is the difference between `angel` and `ush`?**
   `angel` is the kernel shell. It owns storage, accounts, configuration and most diagnostics, and it starts only after `angelos login:`. `ush` is a user program started with `user run ush`; it reaches the kernel only through syscalls and returns to `angel` when it exits. On a fresh image the first boot asks you to set a root password before any shell appears.

6. **Where are my files and how much can I store?**
   On the `AngelData` GPT partition. The legacy store holds up to 64 directories, 16 files of 4096 bytes and 8 accounts; the VFS mirror caps at 64 nodes, 16 files and 4096 bytes per file. AngelFS is the block filesystem inside `AngelData` (starts at sector 2048), with 124 inodes, 64 KiB max file, about 128 MiB addressable by the format, and a 16 MiB mount cap in this kernel. See [Files](Files.md).

7. **Why do changes disappear when I run `make run`?**
   `scripts/run.sh` attaches `build/esp` as a FAT directory. That boot has no raw disk image and no `AngelData` partition, so there is nowhere persistent for the store to write. Build and boot a GPT image (`make image` or the installer image) to get persistent files and accounts.

8. **Does networking work, and can it fetch HTTPS?**
   On `main` there is a polled Intel e1000 stack with Ethernet, ARP, IPv4, ICMP, UDP, DNS and a DHCP client, observed only in QEMU. The kernel stack has no TCP, no IPv6 and no socket syscalls; the browser has its own minimal TCP client and a TLS 1.3 client that only trusts pinned leaf certificates, with `example.com` as the sole pin. There is no CA chain, expiry or revocation check, and redirects are not followed. A full TCP/UDP socket layer is on the unmerged `feat/net-tcp` branch.

9. **Can I install extra programs?**
   Not from `main`. The package manager, `pkg list|available|update|install|remove|info`, is on the unmerged `feat/pkg-net` branch. Packages are ustar archives with a manifest, a `.sha256` sidecar and an index; `pkg update` checks a minisign/Ed25519 signature on the index, and installs check HTTP 200, size, SHA-256 and an optional `.minisig`. The VFS limits (4096 bytes per file, 16 files, 64 nodes) mean only tiny programs fit, and there is no boot integration for built packages.

10. **Does USB work, and is anything tested on real hardware?**
    On `main`, the xHCI driver handles one HID boot keyboard and one boot mouse, and there are host tests for the report decoders; no xHCI controller has been driven in a recorded boot, and there are no hubs. USB mass storage, hot-plug, more devices and `mount usb` are on the unmerged `feat/hotplug` branch, also untested on a real controller. PS/2 keyboard and mouse are polled on `main`. Nothing in this repository has ever been tested on physical hardware; every boot proof is QEMU with OVMF plus host unit tests.

More detail: [Home](Home.md), [Testing](Testing.md), [Network](Network.md), [Packages](Packages.md), [Drivers](Drivers.md).
