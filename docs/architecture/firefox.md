# Firefox on AngelOS

The Linux ABI path reuses the existing ring-3 loader, scheduler, VFS and sockets.
A Gecko port would need a native platform layer for threads, sandboxing, graphics and I/O. SpiderMonkey alone supplies JavaScript without the browser engine.

The fixture is Debian Bookworm’s unmodified x86-64 Firefox ESR `140.12.0esr-1~deb12u1` PIE and glibc `2.36-9+deb14`. Mozilla’s Linux ESR 153.9 launcher is fixed at `0x200000`, inside the kernel’s supervisor identity map. Debian’s PIE can load in AngelOS’s existing user window (64 GiB Linux user limit). The tested executable requests glibc’s `/lib64/ld-linux-x86-64.so.2` and depends on libstdc++, libc, libm and libgcc_s; libxul and its GTK/X11 DSOs are loaded after startup.

## Runtime files

The kernel mounts a read-only GPT partition named `LinuxRuntime` at `/linux`. The partition is a small archive format (`ANGRLNX1`): a header sector, sorted 256-byte path records, then sector-aligned file data. Reads are served by offset directly from the AHCI device, so a large DSO like the 177 MiB `libxul.so` is never loaded whole.

```sh
python3 scripts/fetch-firefox-runtime.py
bash scripts/firefox-proof.sh
```

`fetch-firefox-runtime.py` downloads Firefox ESR, glibc and the transitive Debian library closure into `build/firefox-runtime/`. `build-linux-runtime.py` packs Firefox to `/linux/firefox`, glibc plus the system DSOs to `/linux/lib`, and DejaVu fonts plus a minimal `fonts.conf` to `/linux/etc/fonts/fonts.conf`. `firefox-proof.sh` builds a disposable GPT disk with an ESP and the runtime partition, then runs `browser firefox --headless --version` in QEMU. The kernel hands glibc `LD_LIBRARY_PATH=/linux/lib:/linux/firefox` and `FONTCONFIG_FILE=/linux/etc/fonts/fonts.conf`.

## What runs now

`browser firefox --headless --version` maps the unmodified Firefox ESR PIE and glibc loader, resolves `libstdc++.so.6` and the other DSOs through the loader, loads `libxul.so`, initializes XPCOM and prints `Mozilla Firefox 140.12.0esr` before exiting with status 0. [Serial](../images/latest/firefox-version-serial.txt) · [QEMU screenshot](../images/latest/firefox-version.png)

### Real headless content screenshot

`browser firefox --headless --screenshot /tmp/a.png <url>` now runs the original Firefox parent and child processes, loads both `omni.ja` archives in the content process, renders the page through Gecko and writes a valid 1366×768 RGBA PNG. The verified run used a `data:text/html` page with a blue background and white text; Firefox saved 36449 bytes to `/tmp/a.png`. [Gecko-rendered screenshot](../images/latest/firefox-headless.png) · [Serial proof](../images/latest/firefox-headless-serial.txt)

This is a real Gecko content-process screenshot saved by the unmodified Firefox binary inside AngelOS under `--headless`; it is **not** a visible GTK/X11/Wayland window on the AngelOS desktop.

Kernel support added for this milestone:

- Linux process creation (`clone`/`vfork` child processes, `execve` of runtime ELFs, descriptor cloning, `wait4`), `clone` threads with TLS and futex wait/wake, pipes, socketpairs, eventfd/epoll, and UNIX-socket `sendmsg`/`recvmsg` with `SCM_RIGHTS` descriptor passing (`kernel/src/linux_ipc.rs`).
- Linux mapping table grows to 2048 entries with 512 MiB single mappings, `MAP_FIXED` replacement, partial `munmap`, 8 MiB Linux stacks, `mprotect` for RELRO, and Linux W+X mappings for Gecko JIT code while native process mappings stay W^X.
- Correct `readlink(2)` semantics for existing non-symlinks (`EINVAL`) and `readlinkat(2)` (`SYS_READLINKAT = 267`). glibc `realpath()` in `XRE_GetFileFromPath` now succeeds, so content-process `Omnijar::ChildProcessInit` initializes both GRE and application archives and `resource:///modules/ScreenshotChild.sys.mjs` loads.
- `recvmsg(2)` writes back the updated `msghdr.msg_controllen` and `msg_flags`, so IPC descriptor passing completes.
- Per-thread FS base (`arch_prctl(2)`), `getrandom`, `access`, `prlimit64`, `prctl`, `madvise`, `set_tid_address`, `set_robust_list`, minimal `rt_sigaction`/`rt_sigprocmask`/`sigaltstack`, `statx`, `statfs`/`fstatfs`, `uname`, credential calls, timers, `getcwd`/`chdir`, `truncate`/`ftruncate`, `rename*`/`rmdir`, `umask`, `sysinfo`, affinity, `kill` and `/dev/null`, `/dev/zero`, `/dev/random`, `/dev/urandom`.
- Firefox's environment sets `HOME=/root`, `TMPDIR=/tmp`, `PATH=/bin:/usr/bin`, `GDK_BACKEND=x11`, `FONTCONFIG_FILE=/linux/etc/fonts/fonts.conf` and sandbox-disable switches. The writable VFS still has the existing 256 KiB file-size limit.

## Still missing

- **Visible Firefox window.** No GTK/X11/Wayland display path exists yet: `glxtest` reports no X server, so Firefox runs headless only. A window needs a Wayland compositor protocol with shared buffers and input, an X11 server, or a native AngelOS graphics/font port.
- **Signal frame delivery.** Non-fatal signals such as `SIGCHLD`, `SIGTERM` and `SIGUSR1` are accepted as process state but no user signal frame is built; `mremap` still returns `ENOSYS`.
- **UNIX socket completion.** `bind`/`connect`/`getsockname`/`getpeername` and some socket options needed by longer Gecko IPC sessions are missing.
- **Networking and sandboxes.** No NIC/NSS network setup for real web pages; namespaces, `seccomp`, full `prctl` state and `process_vm_readv` remain unimplemented.
