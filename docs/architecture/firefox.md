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

### Headless startup progress

`browser firefox --headless --screenshot /tmp/a.png about:blank` now starts past argument parsing and prints `*** You are running in headless mode.`. It creates pipes, socketpairs, eventfd/epoll objects, reads `/dev/urandom`, uses `/root` and `/tmp` as writable home/temp directories and disables Gecko sandboxes with `MOZ_DISABLE_*_SANDBOX=1`. Startup then stops at the first child-process launch: Firefox calls `clone(CLONE_VM|CLONE_VFORK|SIGCHLD)` to spawn `/linux/firefox/glxtest`, the kernel currently rejects process clone with `-EINVAL`, and Firefox aborts in `MOZ_CRASH`. [Serial](../images/latest/firefox-startup-serial.txt) · [QEMU screenshot](../images/latest/firefox-startup.png)

Kernel support added in this milestone:

- `dup`/`dup2`/`dup3`, `fcntl` descriptor commands, `pipe`/`pipe2`, `poll`/`ppoll`, `epoll_create1`/`epoll_ctl`/`epoll_wait`/`epoll_pwait`, `eventfd`/`eventfd2`, and `socketpair(AF_UNIX)` with bidirectional `read`/`write` and `poll` readiness in `kernel/src/linux_ipc.rs`.
- `statx`, `statfs`/`fstatfs`, `uname`, `getuid`/`geteuid`/`getgid`/`getegid`, `getresuid`/`getresgid`, `getppid`, `gettimeofday`/`time`, `clock_getres`, `getcwd`/`chdir`, `truncate`/`ftruncate`, `rename`/`renameat`/`renameat2`, `rmdir`, `umask`, `getrlimit`/`setrlimit`/`prlimit64`, `getrusage`, `sysinfo`, affinity calls, `sched_getattr`/`sched_setattr`, `kill`, `sigpending`, `fadvise64`, `fsync`/`fdatasync`, `setsockopt`/`getsockopt`, `symlink` (stored as a stand-in file because the VFS has no symlink nodes yet), and `/dev/null`, `/dev/zero`, `/dev/random`, `/dev/urandom`.
- Firefox's environment now sets `HOME=/root`, `TMPDIR=/tmp`, `PATH=/bin:/usr/bin` and sandbox-disable switches; the writable VFS directories still have the existing 256 KiB file-size limit.

## Still missing

- **Process creation for child programs.** Firefox's next call is `clone(CLONE_VM|CLONE_VFORK|SIGCHLD)` to launch `glxtest`, followed later by content, GPU and utility processes. Real `fork`/`vfork`/`clone` process creation with address-space sharing or copying, descriptor-table cloning and `wait4` semantics are needed.
- **Real headless or windowed session.** Firefox also needs real signal frame delivery (including `SIGCHLD`, `SIGTERM`, `SIGUSR1`), timed futex waits, `memfd_create` with seal support, `mremap`, `timerfd`/`signalfd`, `sendmsg`/`recvmsg` with `SCM_RIGHTS`, UNIX socket `connect`/`bind`/`getsockname` and socket options needed by Gecko IPC, plus NSS/network setup and a writable profile with larger files.
- **Display path.** A window needs a Wayland compositor protocol with shared buffers and input, an X11 server, or a native AngelOS graphics/font port. GTK is currently only loaded as a library; no GTK backend can connect to a display yet.
- **Sandbox and process features.** Namespaces, `seccomp`, `prctl` state, `process_vm_readv`, and UNIX sockets with descriptor passing remain unimplemented.
