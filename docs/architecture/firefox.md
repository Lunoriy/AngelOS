# Firefox on AngelOS

The Linux ABI path reuses the existing ring-3 loader, scheduler, VFS and sockets.
A Gecko port would need a native platform layer for threads, sandboxing, graphics and I/O. SpiderMonkey alone supplies JavaScript without the browser engine.

The fixture is Debian Bookworm’s unmodified x86-64 Firefox ESR `140.12.0esr-1~deb12u1` PIE and glibc `2.36-9+deb14`. Mozilla’s Linux ESR 153.9 launcher is fixed at `0x200000`, inside the kernel’s supervisor identity map. Debian’s PIE can load in AngelOS’s existing user window. The tested executable requests glibc’s `/lib64/ld-linux-x86-64.so.2` and depends on libstdc++, libc, libm and libgcc_s; libxul and its GTK/X11 DSOs are loaded after startup.

## Runtime files

The kernel mounts a read-only GPT partition named `LinuxRuntime` at `/linux`. The partition is a small archive format (`ANGRLNX1`): a header sector, sorted 256-byte path records, then sector-aligned file data. Reads are served by offset directly from the AHCI device, so a large DSO like the 177 MiB `libxul.so` is never loaded whole.

```sh
python3 scripts/fetch-firefox-runtime.py
bash scripts/firefox-proof.sh
```

`fetch-firefox-runtime.py` downloads Firefox ESR, glibc and the transitive Debian library closure into `build/firefox-runtime/`. `build-linux-runtime.py` packs Firefox to `/linux/firefox` and glibc plus the system DSOs to `/linux/lib`. `firefox-proof.sh` builds a disposable GPT disk with an ESP and the runtime partition, then runs `browser firefox --headless --version` in QEMU. The kernel hands glibc `LD_LIBRARY_PATH=/linux/lib:/linux/firefox`.

## What runs now

`browser firefox --headless --version` maps the unmodified Firefox ESR PIE and glibc loader, resolves `libstdc++.so.6` and the other DSOs through the loader, loads `libxul.so`, initializes XPCOM and prints `Mozilla Firefox 140.12.0esr` before exiting with status 0. [Serial](../images/latest/firefox-version-serial.txt) · [QEMU screenshot](../images/latest/firefox-version.png)

Kernel support added for this milestone:

- Linux mapping table grows to 2048 entries with 512 MiB single mappings, `MAP_FIXED` replacement for anonymous and file mappings, partial anonymous `munmap`, 8 MiB Linux stacks, and `mprotect` on kernel-loaded PIE pages for RELRO.
- Per-thread FS base (`arch_prctl(2)` `ARCH_SET_FS`/`ARCH_GET_FS`, saved on every context switch).
- `clone` threads with `CLONE_SETTLS`, `CLONE_PARENT_SETTID`, `CLONE_CHILD_SETTID` and `CLONE_CHILD_CLEARTID`; futex wait/wake (including bitset forms); `getrandom`, `readlink(/proc/self/exe)`, `access`, `prlimit64`, `prctl`, `madvise`, `set_tid_address`, `set_robust_list` and minimal `rt_sigaction`/`rt_sigprocmask`/`sigaltstack` replies.

## Still missing

- **A real headless or windowed session.** `--version` exits during argument parsing. A browser session needs the remaining syscall surface: `dup`, `pipe2`, `poll`/`ppoll`, `epoll`, `eventfd`, `socketpair`, `uname`, `getuid`/`getgid`, `fcntl`, `gettimeofday`, `clock_getres`, `statx`, plus real signal delivery and timed futex waits. Firefox also expects `/dev/null`, a writable profile/home directory, config/clock data and NSS/network setup.
- **Display path.** A window needs a Wayland compositor protocol with shared buffers and input, an X11 server, or a native AngelOS graphics/font port. GTK is currently only loaded as a library; no GTK backend can connect to a display yet.
- **Sandbox and process features.** Namespaces, `seccomp`, `prctl` state, process creation via `fork`/`execve` beyond the initial PIE and UNIX sockets with descriptor passing remain unimplemented.
