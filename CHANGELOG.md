# Changelog

All notable changes to AngelOS! are documented in this file.

The format follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/) and
the project uses [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

Every change adds one line under `Unreleased`. A release moves those lines into
a new `## [<version>] - <date>` section.

## [Unreleased]
- Shell customisation: default `/etc/shell.conf` and `/etc/skel/.angelrc`, zsh-style prompt variables (`%n`/`%d`/`%#`, `$USER`/`$PWD`/`$TIME`), `theme next`, shell variables (`set`/`unset`/`var`), functions (`fn`, `$1`/`$@`), `source <file>` scripts with comments and quotes, file/directory Tab completion, host tests in `tests/shell_config.rs`, and QEMU proof `scripts/shell-rc-test.sh` with log `docs/images/latest/shell-rc.log`.
- IPv6: link-local EUI-64 address, router advertisements and duplicate address detection, neighbor discovery cache, ICMPv6 echo and errors, IPv6 TCP/UDP codecs and sockets, AAAA DNS with `dns` host lookup, shell `ip6`/`ping6`, host tests in `tests/ipv6.rs` and `tests/dns.rs`, and QEMU proof `scripts/test-ipv6.sh`.
- IPv6 rebased onto current main: the stack uses the NIC registry (`e1000`/`e1000e`/`r8169`) and the new socket table, the multi-server DNS config and `ip renew` shell output stay, and old e1000-only helpers were dropped.
- System update: shell `update check` / `update status` and `update apply <url>`; downloads a kernel image and `.minisig` over HTTP/HTTPS, verifies size, the loader's ELF layout and the Ed25519 minisign signature with the release key built into the image (no unsigned or bad-signature update is written), stages the image as `EFI/BOOT/KERNEL.NEW` on the FAT32 ESP with readback verification, writes the shared `EFI/BOOT/UPDATE.STA` marker, and confirms it after the new image starts; the UEFI loader reads the marker, boots `KERNEL.NEW`, and rolls back to `KERNEL.ELF` after a rejected image or two unconfirmed starts; host tests for signature refusal and the marker state machine plus a QEMU/OVMF local-server proof with log `docs/images/latest/sys-update.log`; the proof uses a throwaway `local-update-key` build feature and the normal release key stays unchanged.
- AngelFS page cache: 64-page LRU for regular files with write-back, dirty-page eviction and a 250 ms background flush, `cache` shell command, `fsync(74)`, truncate/unlink invalidation, host tests and guest probes.
- Page-cache rebased onto current main: `fsync(74)` and the flush hooks now sit in the split syscall layer and native dispatch, and main's v3 remount expectations in the permissions test stay.
- Job control: process groups, foreground terminal routing (SIGINT/SIGQUIT/SIGTSTP), SIGCONT/SIGTSTP/SIGTTIN, WUNTRACED wait status, shell `cmd &`, `jobs`, `fg %n`, `bg %n`, `kill %n` and job-aware `run`, `user run`, `ps`, `linux-run` and installed programs; host tests in `tests/job_control.rs` and QEMU proof `scripts/job-control-test.sh` with log `docs/images/latest/job-control.log`.
- HTTPS: reuse the verified TLS 1.3 client and public roots through a small kernel fetch API; negotiate HTTP/1.1 with ALPN and add shell `wget https://... [-O path]`; QEMU proof `scripts/https-wget-test.sh` with log `docs/images/latest/https-wget.log`.
- HTTPS: stream downloads chunk by chunk into growing VFS files (RAM files to 16 MiB, AngelFS stays at its 256 KiB format limit) with progress lines, abort and truncation errors and `wget -O -` to stdout; add the Linux syscall `angel_https_get(url, buf, cap)` (number 1000) with the same certificate and hostname checks, host tests in `tests/https_stream.rs` and `tests/linux_syscall.rs`, and extend `scripts/https-wget-test.sh` to a 360775-byte real download with log `docs/images/latest/https-download.log`.
- UI refresh: add host-generated anti-aliased Aileron font atlases (`angel-ui`, `angel-mono`, `angel-display`) and use them for the terminal, top bar, Quick Settings, start menu, right-click context menu, login card, settings window, file window, boot splash and boot menu; redraw the menus in monochrome with clearer cards, power buttons and a GNOME-style right-hand status pill, start button and right-click desktop menu; draw the boot log in the left third with the banner on the right and an anti-aliased larger title; add host tests for the font atlases and monochrome menu painting.
- Browser B4 DOM part 2: add DOM fragment and adjacent insertion, replace/remove/contains/matches/closest/class and tag queries, dataset, layout-backed geometry and scroll requests, event prevent/stop/once handling, frame-driven timers/intervals/animation frames, JSON/storage/date helpers, common array predicates/reduce, navigator languages and basic flex/grid row and column layout; add local DOM/timer/layout fixture tests and public HTTPS QEMU checks for example.com, example.org and IANA. Progressive JPEG decoding remains unsupported and falls back cleanly.

- Ring 3 syscalls: shell `run <name> [args...]` loads `argv` onto the native user stack, and native programs get `open`/`read`/`write`/`close`/`readdir` with VFS permission checks, 16-descriptor limits and validated user pointers plus lazy zero-page `brk` heap growth; boot-volume `R3CAT.ELF` and `R3HEAP.ELF`, host tests in `tests/ring3_userland.rs`, extended QEMU proof in `scripts/ring3-proof.sh` with `docs/images/ring3-proof-serial.log` and `docs/images/ring3-proof.png`, see [docs/RING3.md](docs/RING3.md).
- Browser B4 part 2: make real HTTPS pages render — add HTTP/1.1 chunked framing with extensions/trailers, gzip/deflate decompression (`browser/compress.rs`), bounded redirects (301/302/303/307/308) with final-URL tracking, `Host` and cookie headers, clean connection close per request and truncated-body rejection; add in-memory per-host `Set-Cookie` parsing/expiry/sending (`browser/cookies.rs`); extend `fetch(url, {method, headers, body})` with POST, same-origin checks, simple cross-origin GET CORS and status/ok/text/json responses; add baseline JPEG (grayscale + 4:2:0/4:2:2/4:4:4 YCbCr, progressive refused) and GIF first-frame decoders, relative/absolute `img` loading and CSS `background-image`; add external stylesheet fetching/injection, `float`/`clear`, `overflow:hidden`, rem/decimal font sizes, background painting and long-page scrollbars; add remote back/forward history and link navigation; add host tests in `tests/browser_b4_web.rs` and wire them into `scripts/test-browser.sh`; add QEMU local-fixture proof (redirect + chunked gzip + cookie + JPEG/GIF + external CSS + POST fetch) and a real `https://example.com/` proof over user networking with screenshots under `docs/images/browser-b4-web-*.png`; keep-alive connection pooling, HTTP/2, progressive JPEG and full JS DOM APIs (for example `insertAdjacentHTML`) remain open.
- SMP: extract the MADT enabled-CPU parser into `kernel/src/madt.rs`, validate the committed AP trampoline bytes against `kernel/src/smp_abi.rs` before bring-up, move the fixed per-CPU run queue into `kernel/src/runqueue.rs`, count ring-3 process dispatches per CPU and add the shell `cpus` command (online CPUs, APIC IDs, processes run per CPU); park APs whose APIC ID is not a started MADT slot instead of overwriting CPU 0, add targeted per-root CR3 shootdown for shared address spaces, add host tests in `tests/smp.rs` (MADT list, trampoline layout, run queue and spinlock) wired into `scripts/test.sh`, and add `scripts/test-smp.sh` with QEMU `-smp 4` and `-smp 1` proof logs/screenshot under `docs/images/`; physical multi-core hardware remains untested.
- Real-hardware NIC support: add a PCI NIC registry (`kernel/src/net/nic.rs`) that binds Intel e1000 (82540/82544/82545), Intel e1000e (82574L, 82566/82567, 82571/82572/82573/82583, 82577/82578/82579, I217/I218 and I219 IDs including `10d3`, `15b7`, `15b8`, `15bb`, `15bc`, `15df`) and Realtek r8169 (RTL8168/8111/810x/8125 IDs) behind one polling transmit/receive interface; share e1000/e1000e ring logic in `kernel/src/net/e1000_ring.rs` with RAH.AV/EEPROM MAC lookup, legacy-descriptor RCTL and IMS masking, add the Realtek register/descriptor driver in `kernel/src/net/r8169_core.rs` and `r8169.rs`, add shell `ping <ipv4>`, host fake-register-bus tests in `tests/net_drivers.rs` (18 cases), QEMU e1000/e1000e DHCP and ping proofs in `scripts/test-net.sh` and `scripts/test-net-drivers.sh`, and document the support matrix in `docs/NETWORK.md` and `docs/hardware/support-matrix.md`; r8169 and all real hardware remain untested (QEMU 7.2 has no rtl8168 model).
- Browser B4 part 1: extend the no_std JavaScript subset with template literals, `instanceof`, `finally`, `class extends`/`super()`/`static` methods and fields, arrows, `for...of`, spread in arrays/calls, default/rest parameters, block-scoped `let`/`const`, optional chaining and nullish coalescing; add a backtracking regex engine (`js/regex.rs`) used by `RegExp.test`/`exec` and String `match`/`replace`/`replaceAll`/`search`/`split`; add Promise basics (`new Promise`, `then`, `catch`, `resolve`, `reject`, `all`), microtasks, `async`/`await` and `fetch` with JSON/text Responses plus bounded `web::fetch` prefetch of literal `fetch('...')` resources; add DOM/event support for `input`/`change`/`submit`/`keydown`, multiple listeners, document/window listeners, checkbox/form defaults, local browser typing/Backspace/Enter into focused inputs, `querySelectorAll`, `textContent`, `innerHTML`, element creation/removal and style assignment; add `tests/browser_b4_js.rs`, extend `tests/browser_b3_js.rs` and `scripts/test-browser.sh`, add the local HTTPS fixture in `tests/assets/b4_*`, and a QEMU proof with screenshots in `docs/images/browser-b4-initial.png`, `browser-b4-filtered.png` and `browser-b4-empty.png`; full network fetch options/POST/CORS, getters/setters, modules and Ring-3 isolation remain open.
- Disk installer NVMe targets: the same installer now lists SATA and NVMe disks in one stable list with `sata`/`nvme` labels and exact MiB/GiB sizes, writes GPT, FAT32 ESP and AngelData AngelFS through the NVMe namespace 1 driver, prints progress for partition table, ESP, loader, kernel, data partition and verification, refuses NVMe boot disks and small or non-512-byte namespaces, and proves NVMe install plus persistence across reboot under QEMU/OVMF with `docs/images/install-nvme-target.png` and `docs/images/install-nvme-serial.log`; real NVMe firmware paths and Secure Boot remain unsupported.
- Disk installer from the ISO shell: `install` / `install list` / `install <n>` / `install <n> ERASE` lists AHCI ATA disks with model and size, refuses the boot disk and disks under 128 MiB, requires typed `ERASE`, reads the running loader and kernel from the boot medium (CD, USB or disk, including the ISO FAT16 El Torito ESP), writes a GPT with a 64 MiB FAT32 ESP (`EFI/BOOT/BOOTX64.EFI`, `EFI/BOOT/KERNEL.ELF`) and an `AngelData` partition with a fresh AngelFS volume, verifies both files by CRC-32 and the volume by mount, and states that it erases the whole disk and does not support Secure Boot or dual-boot; BootInfo v3 carries the boot medium so CD boot keeps reading the ISO while AHCI disks stay installable; host tests in `tests/installer.rs`, QEMU/OVMF proof `scripts/install-disk-proof.sh`, screenshot `docs/images/install-disk-target.png`, and short `docs/INSTALL.md` linked from the README.
- Release ISO signing: `scripts/release-iso.sh` builds the hybrid UEFI ISO with `README.md` and `LICENSE`, writes the checksum, signs it with the existing Ed25519 minisign release key (`528903C2D3F6CC92`, private key ignored under `keys/angelos/` or `ANGELOS_SIGN_KEY`), copies the public key next to the artifact and verifies checksum and signature; `scripts/sign-release.sh` and `scripts/verify-release.sh` handle detached `.minisig` files, `scripts/test-release-sign.sh` covers naming, checksum, valid signature and tampered-image failures with a throwaway key, and the `iso` workflow signs when the `ANGELOS_SIGN_KEY` secret is set (`docs/SIGNING.md`, `docs/ISO.md`).
- Test reliability: fix the `tests/auth_gate.rs` host build for the current `serial.rs` splash hooks and wire it into `scripts/test.sh`; let the kernel shell wait for long-running guest programs to exit instead of returning `-1` after 5 s, reap the `ipc_test` watchdog before summary, and advance the `testlib.sh` wait cursor only past the matched output so later lines in the same poll window are not skipped, and count the embedded H.264 unit tests in the compositor host test.
- Browser B3 part 3: add P-384 ECDSA keys, signatures and CertificateVerify (`ecdsa_secp384r1_sha384`), 10 more public ECDSA roots (19 compiled anchors total; default builds still use public roots only), CRL Distribution Point parsing and bounded best-effort CRL fallback after non-good OCSP (authentic revoked CRL fails closed, missing/unreachable/stale/bad-signature/wrong-issuer soft-fails), host tests in `tests/x509.rs`, `tests/tls13.rs` and `tests/revocation.rs` with P-384 chain and CRL fixtures under `tests/certs/`; extend the JavaScript subset with classes/constructor/methods, `new`/`this`/prototype lookup, `Object.keys`/`values`/`entries`, Array `map`/`filter`/`concat`/`splice`, String `replace`, `switch`, `try`/`catch`/`throw`, attribute selectors and comma selector lists, `classList`, and `window.innerWidth`/`innerHeight`, with new host tests and a local P-384 HTTPS fixture in `tests/assets/b3_p3_fixture.html`/`b3_p3_app.js`; add a QEMU proof loading the P-384 local HTTPS fixture and screenshots in `docs/images/browser-b3-p3-*.png`; template literals, `class extends`/`static`, async/promises, regex and Ring-3 isolation remain open.
- Browser B3 part 2: add a from-scratch no_std JavaScript subset (lexer, recursive-descent parser and tree-walking interpreter with var/let/const, functions and closures, arrays and plain objects, arithmetic/comparison/logical operators, if/else, for, while, break/continue, return, member access and assignment, Math/String/Array/JSON/console built-ins, and hard 100000-instruction and 32-call-depth budgets), a DOM bridge (`getElementById`, `querySelector`/`querySelectorAll`, `createElement`/`appendChild`/`removeChild`, `textContent`, `innerHTML`, `style`, `document.write`, `onclick`/`addEventListener` bubbling, read-only `window.location` and a deferred `setTimeout` queue), inline and HTTPS `<script src>` loading, click focus plus Enter activation, CSS/layout re-render after DOM/style changes, an in-page error banner and serial `[js ]` logging, host tests in `tests/browser_b3_js.rs` with a local script fixture under `tests/assets/`, and a QEMU proof loading a local HTTPS page with inline and external scripts and mouse click/Enter counter screenshots in `docs/images/browser-b3-js-initial.png`, `browser-b3-js-clicked.png` and `browser-b3-js-enter.png`; P-384/ECDSA roots and Ring-3 isolation remain open.
- Release hardening: mask every shell and login password prompt with one `*` per character and correct Backspace, and apply Europe/Berlin daylight saving time (CET/CEST) instead of a fixed offset.
- Ring 3 userland: add the shell `run <name>` command that loads an ELF64 program from the boot volume (FAT32 ESP, 8.3 name), the built-in program set or the VFS, waits for it and always prints its exit status; add boot-volume programs `R3HELLO.ELF` (serial write, exit 42), `R3FAULT.ELF` (unmapped write killed by #PF) and `R3PRIV.ELF` (`cli` from ring 3 killed by #GP); pure page-table flag, kernel-PDPT clone and user-range helpers in `kernel/src/ring3.rs` with host tests in `tests/ring3_userland.rs`, ESP image copies of the three programs in `scripts/make-image.sh`, QEMU proof `scripts/ring3-proof.sh` and screenshot `docs/images/ring3-proof.png`.
- Browser B3 part 1: add a no_std CSS parser/cascade (tag/class/id/descendant selectors, specificity, inline styles, inheritance and the layout properties), an HTML DOM and block/inline layout engine (margins/padding/borders, word wrap, headings, lists, `<pre>`, link markers, tables, `<hr>` and `<img>` boxes), BMP and PNG decoding with a zlib inflater, HTTPS image fetching with alt-text fallback, host tests in `tests/browser_b3.rs` and an extended `tests/browser_local.rs`, and a QEMU proof loading a local HTTPS CSS/PNG fixture with screenshots in `docs/images/browser-b3-*.png`; JavaScript, Ring-3 isolation and P-384/ECDSA roots remain open.
- Browser B2: add OCSP certificate revocation (DER request/response, direct-issuer and delegated-responder signature checks, SHA-1/SHA-256 CertID match, trusted-time checks, enforced TLS `status_request` stapling and best-effort soft-fail OCSP fetch with authentic revoked hard-fail and no CRL fetch), add ChaCha20-Poly1305, P-256 ECDHE and RSA-PSS SHA-384/512 `CertificateVerify` while keeping the 9 root trust anchors and no accept-all path, host tests in `tests/revocation.rs` and `tests/tls13.rs` with local OpenSSL revoked/expired/good-staple servers, and a QEMU proof loading real DuckDuckGo with `OCSP stapled good` plus a refused local HTTPS case (`docs/images/browser-b2-*.png`).
- Wallpaper: from-scratch `no_std` baseline H.264 decoder and ISO BMFF MP4 reader, in-kernel player driven by `wallpaper::runtime::poll()`, shell commands `video mp4 <path|boot>` and `video pause`/`resume`/`stop`, 18 host tests in `tests/h264.rs` against ffmpeg reference fixtures, and a QEMU probe playing `WALL.MP4`.
- P8 native outputs and multi-touch: independent native bochs-display outputs with PCIe hotplug and per-output workspaces, deliberate click and keyboard active-output switching, workspace migration on unplug and stored-mode restore on replug without stealing focus, HID report-protocol tablet/touch parsing with per-finger contacts, and three-finger horizontal swipe gestures with thresholds, cooldown and unplug cancel; host tests in `tests/output.rs`, `tests/multitouch.rs` and `tests/usb_hotplug.rs`, and QEMU proof `scripts/test-p8-display.sh` with 12 screenshots under `docs/media/screens/p8-*.png`.
- Native ORBITAL boot: render the approved monochrome AngelOS! artwork in the kernel after GOP handoff, preserve a live left-side log, use elapsed-time motion, and release scanout immediately for login or panic.

- DHCP client: boot starts DISCOVER/OFFER/REQUEST/ACK in the background with 1/2/4 s backoff and a 7 s timeout, applies address, netmask, gateway and option 6 DNS servers, renews unicast at half the lease time, falls back to a 169.254 link-local address with a log line; `ip`, `ip renew`, `dns` server list and `dns set`, expanded host tests in `libs/angeldhcp`, and a 30 s QEMU proof in `scripts/test-dhcp.sh`.
- Intel HD Audio output: PCI class 04/03 controller with BAR0 MMIO, reset and codec probing through CORB/RIRB, speaker/headphone/line-out path selection with unmuted amplifier gain, a 48 kHz 16-bit stereo BDL/DMA ring stream refilled from the LPIB timer poll, `audio::play_tone(hz, ms)`, shell `tone <hz> <ms>`, a boot beep, host tests in `tests/audio.rs`, and a WAV capture probe in `scripts/test-audio.sh` wired into `scripts/test.sh`; see `docs/audio.md`.
- P5 IPC services: route owner-scoped PTY handles through bounded master/slave queues, route network handles through the TCP socket table, grant parent-owned PTY and message-channel peers to child processes, and test round trips and crash cleanup in QEMU.
- P5 groundwork: add bounded owner-scoped ring-3 IPC handles for surface, event, PTY and network message types, reject malformed packets, release handles on exit, cap native anonymous mappings at 16 MiB, and exercise fault recovery in QEMU.
- Desktop graphics: validate GOP bitmask scanout and add a bounded, monochrome video frame handoff with drop, memory and pause/resume policies; a ring-3 fixture decoder exercises the transport; MP4/H.264 wallpaper playback is added separately below.
- Linux user-space sockets: one kernel socket table with process-exit cleanup, TCP client/server (including two accepted connections), UDP sendto/recvfrom, AF_UNIX socket pairs, blocking and non-blocking calls, poll(7)/select(23) waits and Linux errno results for syscalls 41-55, with host tests, guest probe `/system/bin/socket-probe` and QEMU proof `scripts/socket-probe-proof.sh`.
- Sockets-userland rebased onto current main: the IPC network handles call the new TCP socket table API, the split syscall layer also keeps the main thread/msync/file-mmap calls, and `scripts/socket-probe-proof.sh` drops the obsolete lone Escape (now a shell escape prefix), waits for the boot DHCP lease and raises its slow-TCG probe limit to 90 s.
- Linux syscall layer (part 4): execve(59) for static AngelFS ELFs with copied argv/envp, Linux stack layout and close-on-exec, ioctl(16) TCGETS/TCSETS console termios, AF_INET SOCK_STREAM socket/bind/listen/connect/accept/sendto/recvfrom with blocking scheduler waits and non-blocking `-EAGAIN`, probe `--exec`/`--net` modes and host tests in `tests/linux_syscall_part4.rs`.
- Threads: shared-memory clone with per-thread stacks, gettid/tgkill/futex/sched_yield, process-wide fault/exit_group kill, grouped `ps` thread rows and `linux-probe --threads` tests.
- File-backed Linux `mmap`: lazy page-in from the VFS/AngelFS inode, `MAP_PRIVATE` copy-on-write, `MAP_SHARED` writeback on `munmap`, mappings survive descriptor close, `mprotect` on anonymous and file mappings refuses writes on read-only shared mappings with `-EACCES`, `munmap` drops pages and reuses ranges, `msync` is a no-op returning success, probe `mmap` mode, host tests in `tests/linux_mmap.rs`; see `docs/MMAP.md`.
- Login gate: the Files window and browser autostart now start only after a
  successful login, pre-auth user file access and desktop surface creation are
  refused, installer/recovery and serial/panic output stay available; host
  tests in `tests/auth_gate.rs`.
- Files: AngelFS v3 stores created, modified and accessed times per inode, the VFS keeps and shows them, and the shell adds `stat <path>` and `ls -l` times.
- Fault recovery: ring-3 #PF/#GP/#UD/#DE/#BR/#OF/#NM/#AC kill only the faulting process and release its memory, surfaces and handles; a second fault in the same slot becomes not responding, while ring-0 faults and double faults still panic.
- Native Git: add the `no_std` `angelgit` crate (SHA-1 objects, v2 index, init/status/add/commit/log/diff/checkout/branch/rev-parse), wire the kernel shell `git` command to the VFS and clock, and raise the AngelFS/VFS name limit to 56 bytes for loose object names.
- Linux syscall layer (part 1): an ELF with OSABI 3 uses a separate Linux x86-64 table for read, write, brk, getpid, exit, exit_group and arch_prctl (`-ENOSYS`), with negative errno results, a console fd table and validated user pointers; native syscalls are unchanged; host tests in `tests/linux_syscall.rs`.
- Linux syscall layer (part 2): open, close, fstat, newfstatat, lseek, pread64, pwrite64, mkdir, unlink, getdents64, mmap/munmap (anonymous private only, complete unmaps only), mprotect (`-ENOSYS`), clock_gettime and nanosleep; the per-process Linux fd table has 32 entries with lowest-free allocation, paths are capped at 240 bytes and validated, and fstat writes the Linux x86-64 `struct stat` layout; host tests in `tests/linux_syscall.rs`.
- Linux probe (part 3): freestanding OSABI-3 ELF in `user/linux-probe/`, static-only loader checks that reject wrong machine, OSABI, dynamic/interpreter requests cleanly, separate Linux stack/brk layout, kernel shell `linux-run <path>` (ELFOSABI_NONE needs `--osabi-none-linux`) with built-in `/system/bin/linux-probe`, QEMU proof `scripts/linux-probe-proof.sh`, and extended host tests in `tests/linux_syscall_part3.rs`.
- Design: specify the native monochrome glass desktop, tiling, browser, login, shell, ORBITAL and low-resource fallback; documentation only (docs/design/desktop-glass-spec.md).

### Added

- DNS: a network-tick-driven resolver state machine with 1 s/3 s retries, a 32-entry oldest-replaced TTL cache, `dns cache` listing and browser/package lookups through the kernel resolver.
- File permissions: mode, owner and group in AngelFS inodes (version 3, old images mount as root with 0755/0644 defaults), enforced VFS checks with groups and umask, chmod/chown/umask/stat/lstat syscalls, `ls -l`, `chmod`, `chown`, `umask`, and permission tests.
- Pipes and signals: 4096-byte ring-buffer pipes with blocking read/write, dup/dup2, EOF and EPIPE; pending signal masks with default actions for TERM, INT, KILL, STOP, CONT, CHLD, wait4 and a shell kill command.
- Boot splash: the loader and first kernel steps draw the AngelOS mark, wordmark, four-step progress line and `Starting ...` from code with the existing 13x15 font, and clear the surface before the normal console; see `docs/media/splash/`.
- Real init: `/etc/init.conf` services with args, restart policy and `after` order, cycle errors, 100-1600 ms restart backoff, `init status`, ordered stop on `shutdown now` and host tests in `tests/init.c`.
- Refreshed the angel and ush prompts, welcome banner and grouped help.

- Package management: `pkg list`, `pkg available`, `pkg install <name>`,
  `pkg remove <name>` and `pkg info <name>` install plain ustar packages from
  `/system/packages` into `/usr/pkgs/<name>/<version>/`, check the index
  sha256 and size before unpacking and each unpacked file after it, write
  through a staging directory with rollback on failure, refuse install and
  remove for non-root users, refuse removal while another installed package
  depends on it, select the newest installed version on the program search
  path, and ship `hello`, `id` and a corrupted `broken` package under
  `build/packages`; see `docs/PACKAGES.md` and `tests/packages.rs`.
- Package mirrors: `pkg update` fetches and verifies a minisign-signed index
  from one `mirror=` line in `/etc/pkg.conf`, and `pkg install` falls back to
  the mirror when the local volume lacks the index, archive or sidecar.
  Downloads have a 5000 ms attempt timeout, two retries on stall, timeout or
  truncation, size and sha256 checks before anything is written, an optional
  package signature, a typed `yes` warning for an unsigned index, and a
  transfer line with bytes and speed; see `docs/PACKAGES.md` and
  `tests/packages.rs`.
- The hybrid ISO carries a 17 MiB `AngelData` GPT partition with an empty preformatted AngelFS v2 volume: a USB stick written with `dd` keeps files across reboots, a CD boot marks the partition read-only and the shell refuses writes with `read-only media (CD-ROM)`, `scripts/make-iso.sh` patches the GPT label and checks its label and size in `iso-layout.txt`, and `scripts/iso-boot-proof.sh` proves the CD refusal, USB write and USB reboot/delete/free-space in three timed QEMU runs.
- A hybrid UEFI ISO: the `iso` workflow builds and boot-tests `AngelOS-<version>-x86_64.iso` for CD-ROM and USB (`docs/ISO.md`).
- Runtime USB hot plug on root ports: a port status event runs reset, Enable
  Slot, Address Device, descriptor read and configuration for that one port, so
  a keyboard, mouse or storage stick plugged in after boot is seen without a
  reboot. A disconnect releases only that device's slot and endpoints and drops
  transfers for the removed slot; `usbdev` lists port, slot, class and state,
  and `docs/architecture/usb.md` documents the plug and pull path, slot rules
  and limits. Host tests are in `tests/usb_hotplug.rs`, 12 cases.
- A repository wiki under `docs/wiki/` with pages for build and run, boot, kernel, files, shell, login, packages, drivers, graphics, network, testing and an FAQ, linked from the README.
- The clock can be set and shown in local time: `date` prints the tick-driven
  clock with the offset from `/etc/settings.conf` (Europe/Berlin, +60 minutes
  by default), `date set <yyyy-mm-dd> <hh:mm:ss>` writes UTC back to the RTC as
  root and re-anchors the tick clock, `date rtc` compares the chip with the
  tick clock, `date offset <minutes>` stores the offset, and `sysinfo` shows
  the date. Host tests in `tests/rtc.rs` replay recorded CMOS register dumps
  (BCD, binary, 12 and 24 hour, update-in-progress retry, torn read, invalid
  values), the offset across month and year changes, the `date set` parser and
  its root check, and a simulated day without drift. See `docs/CLOCK.md`.
- A repository wiki under `docs/wiki/` with pages for build and run, boot, kernel,
  files, shell, login, packages, drivers, graphics, network, testing and an FAQ,
  linked from the README.
- The Files window can copy, rename and delete. Delete asks `y/n` first, F2 and
  F5 open a name line, and one status line reports done or the error. Copy and
  rename are a host-tested tree walk over the calls AngelFS already has; the
  window itself still needs a real boot.
- A login gate in front of the shell. The boot ends at an `angelos login:`
  prompt that asks for a user name and a password; the password read echoes
  nothing, a wrong password prints `Login incorrect.` and asks again, and the
  shell does not start until one login succeeds. A fresh image has no root
  password: the first boot prints a one-time setup screen that asks for it
  twice, so no default password ships. Passwords are stored as an 8-byte salt
  plus a 32-byte PBKDF2-HMAC-SHA256 hash with 50 000 iterations
  (`kernel/src/login.rs`, `kernel/src/crypto.rs`), in the `ANGELUSR` table on
  `AngelData` (format version 2); the plain password is never written. Three
  wrong passwords lock the account for 30 seconds and every refusal is logged,
  and the boot prompt, `su`, `sudo` and `passwd` share the same check. Host
  tests: `tests/crypto.rs` against the NIST, RFC 4231 and RFC 7914 vectors and
  `tests/login.rs` for the password rules, the lockout and the no-echo prompt;
  `docs/LOGIN.md` explains the path and what is still weak.
- A login card in front of the login gate. When the compositor has a framebuffer
  of at least 640x480, the boot draws a 420 px card instead of the prompt: a 2 px
  accent border, rounded corners, an empty emblem slot, `AngelOS`,
  `version 0.1.0`, the `user` and `password` fields with an underline that lights
  up on the focused one, an error line and the footer `Enter to sign in`, over a
  veil that asks the compositor for the terminal's box blur and darkens it by
  40 %. The password shows one dot per character and nothing else; Tab moves
  between the fields, Enter signs in from either one; a wrong password clears the
  field and shows `wrong user or password`, a lockout counts down in the same
  line, and a correct one fades the card out over 200 ms. The text prompt stays
  the fallback: no compositor, no framebuffer, a small screen, the first-boot
  setup, or Esc on the card all end in `login::run` as before, so the screen can
  never hold the boot. Palette, layout and the fallback decision live in
  `kernel/src/login_screen/mod.rs`, the drawing in `paint.rs`; host tests are in
  `tests/login_screen.rs`.
- The Files window can copy, rename and delete. Delete asks `y/n` first, F2 and
  F5 open a name line, and one status line reports done or the error. Copy and
  rename are a host-tested tree walk over the calls AngelFS already has; the
  window itself still needs a real boot.
- A terminal widget for the compositor, in `kernel/src/terminal/`: an embedded
  8x16 bitmap font for ASCII 32..126, a text grid of character and attribute
  cells with a deferred wrap at the right edge, line feed, carriage return,
  backspace, tab and a scroll at the last row, a 512-line scrollback ring, an
  88 % see-through background that the compositor's alpha path blends under
  fully opaque text, 12 px corners clipped with the compositor's integer
  coverage, a block or bar cursor whose blink damages one cell, an amber accent
  for the cursor and the selection, and `push_key` as the call site for the
  keyboard. Creating the widget at boot is still planned. Host tests are in
  `tests/terminal.rs`, 22 cases.
- ACPI power: one FADT decoder feeds ACPI info and power control, DSDT `_S5` supplies the S5 `SLP_TYP` values, shutdown stops APs, flushes AngelFS, writes PM1b/PM1a and halts after two seconds instead of triple-faulting, reboot tries the FADT reset register, keyboard controller and triple fault, and `poweroff`/`reboot` confirm unless given `-y`; host tests and QEMU poweroff/reboot proofs cover the path.
- A compositor over the GOP framebuffer: a back buffer with the screen
  geometry, surfaces with z-order, opacity and a clip rectangle, straight-alpha
  blending in integer math with an opaque copy path, damage tracking that
  presents only changed rectangles, a cursor surface with a test hook, and a
  frame budget counter measured with the TSC. The module is declared in
  `kernel/src/main.rs` and nothing starts it there yet, so the boot console is
  still the only output. The `gfx` command that prints the counters is ready in
  `gfx::shell` but not registered. Blur is not part of this and stays planned.
- xHCI bring-up and one USB HID boot keyboard: `kernel/src/xhci.rs` resets the
  controller, runs its command and event rings, addresses a device on a root
  port, selects the HID boot interface and keeps one interrupt IN endpoint
  armed; key bytes go through `keymap.rs`, the table the PS/2 path uses, and a
  USB keyboard only outranks PS/2 after it has delivered a key
  (`docs/architecture/usb.md`).

- A wall clock: `kernel/src/rtc.rs` reads the CMOS RTC once at boot, keeps
  time from the timer ticks, formats UTC and carries a settable local offset
  (`docs/architecture/time.md`).
- CI gates as GitHub Actions: `verify` (pinned toolchain, `cargo check
  --workspace`, `scripts/build.sh`, boot smoke test, serial log as an artifact),
  `docs` (relative links and a changelog section for the current version),
  `auto-merge` (squash merge only when the owner's pull request is green),
  `release` (draft release on a `v*` tag with a `SHA256SUMS` file) and
  `nightly` (full `scripts/test.sh` run with an artifact and a job summary).
- `scripts/check-docs.py`: checks every relative link in `README.md` and
  `docs/**`, and fails when the changelog has no section for the version in
  `Cargo.toml`.
- The README front page, the community files, the UEFI and hardware notes and
  the project audit are merged into `main`.
- A base network stack: `kernel/src/net/` brings the e1000 up and moves Ethernet,
  ARP, IPv4 and ICMP packets into an in-memory ring, with a config layer,
  `docs/NETWORK.md` and `scripts/test-net.sh`.
- AngelFS on disk: the `libs/angelfs` crate formats, allocates and checks an
  image, `kernel/src/fs_mount.rs` mounts it through the VFS, `angelfs test` runs
  the self-test inside the kernel and `scripts/test-angelfs.sh` runs the host
  suite and a real boot.
- A persistent boot log: `kernel/src/log.rs` buffers every console line in a
  static 4 KiB ring and appends it to `/var/log/boot.log` on the AngelFS volume,
  with one marker line per boot and the oldest half dropped at the size cap.
  `tests/boot_log.rs` and `scripts/test-bootlog.sh` cover the ring, the marker,
  the cap and the single-report write fault on the host.
- `scripts/test-storage.sh`: the descriptor plan as a host unit test plus a real
  boot that reads, writes and reads back through AHCI.
- Name resolution: `kernel/src/net/udp.rs` frames datagrams,
  `kernel/src/net/dns.rs` resolves a name over port 53 with a deadline and one
  retry, and the `libs/angeldns` crate carries the query builder, the response
  parser and a 32-entry TTL cache with host tests.
- A kernel installer for one chosen AHCI disk: a host-tested disk picker, GPT
  and FAT32 plan, a typed confirmation and a bounded copy of the running boot
  loader and kernel with a CRC-32 readback; the hardware path is unverified.

### Changed

- AngelFS format version 2 raises the filesystem limits to 620 inodes, 32
  chained directory blocks and 256 KiB per file with an 8-entry direct map plus
  an indirect block; version 1 images still mount with their old geometry. The
  VFS accepts 1024 nodes, 620 files and 256 KiB per file, mirrors mounted files
  without loading their content, and reads them block-wise. Host tests cover the
  block map, limits, 512 files, version 1 compatibility, free-space accounting,
  out-of-space handling and crashes; a real boot with the new format is still
  open. The legacy `ANGELFIL` fallback keeps 16 files of 4096 bytes.
- `reboot`, `shutdown`, `halt` and `poweroff` in the kernel shell need the word
  `now` after the command name, so a stray line cannot reset or halt the
  machine.
- `manager usb` reports the xHCI controller state and the HID boot keyboard
  instead of claiming that no USB driver exists.
- The boot tests wait for the shell prompt with a timeout instead of sleeping
  a fixed time, so a slow emulator no longer turns a good boot red.
- `scripts/test-storage.sh` boots the raw GPT/FAT image with an NVMe namespace
  instead of a vvfat ESP, so its block self-test runs all sixteen checks rather
  than the nine the device set left it.

### Fixed

- `scripts/check-docs.py` accepts wiki-style links without a file extension, so
  the pages under `docs/wiki/` resolve.
- The documentation now matches the tree: the README separates what was seen in
  a boot from what is only code, the hardware matrix marks USB and the network
  as untested, and the roadmap and the wiki no longer point at pages that do
  not exist.

### Removed

- `feat/smp-balance` is out of `main` again: `sched test` faults with a general
  protection fault, so the branch waits for a fix on its own branch.

## [0.1.0] - 2026-12-13

First public snapshot of the kernel. Everything listed here was run on a booted
machine before the release.

### Added

- UEFI-native boot: `angel-boot` loader, versioned `BootInfo` handoff and a
  separate kernel ELF loaded from the EFI System Partition.
- Kernel core with its own GDT, TSS, IDT, exception policy and panic path.
- 4-level paging with its own `CR3`, NX/W^X enforcement and SMEP/SMAP.
- Frame allocator, slab heap behind `GlobalAlloc`, and a map/unmap path with
  self-tests.
- ACPI discovery (RSDP, MADT, MCFG, FADT, HPET) and LAPIC/IOAPIC routing with
  vector allocation and reuse.
- SMP bring-up through a real-mode trampoline, per-CPU state and IPIs for
  reschedule, wake and TLB shootdown.
- Kernel thread scheduler with per-CPU queues, work stealing and benchmarks.
- Storage stack: PCIe ECAM enumeration, AHCI and NVMe drivers, GPT parsing and
  a synchronous block layer.
- AngelFS: directories, files, permissions, inode numbers, account records and
  a backup superblock, behind a real kernel VFS.
- Ring 3: ELF64 loader with W^X validation, per-process address spaces, a system
  call boundary and a freestanding C runtime.
- `init` service supervisor with a restart policy, and a persistent account
  database with `su`, `sudo`/`fly` and home directories.
- Two shells: the kernel shell `angel` and the ring-3 shell `ush`.
- GOP splash, framebuffer console and the `ANGEL ULTRA LOW LATENCY` profile.
- Test tooling: `scripts/test.sh`, `scripts/smoke.sh`, `scripts/screenshot.sh`
  and `scripts/fetch-emulator.py` (QEMU + OVMF without root).
- Packaging: a `Makefile` with `build`, `check`, `run`, `smoke`, `test`,
  `release`, `screenshot` and `clean` and `scripts/release.sh` producing a
  versioned GPT disk image with a checksum.

### Changed

- The project documentation is one front page: the README covers what works, how
  to build and run it, the architecture and the limitations.
- Version metadata is `0.1.0` in every crate and in the kernel banner.
- `scripts/emulator-env.sh` also exports the merged-usr library directory, so
  QEMU installed by `scripts/fetch-emulator.py` starts on Debian-style hosts.

### Removed

- The separate status, blocker, queue and architecture documents that had drifted
  apart. Their content lives in the README now.

### Known limitations

- AngelFS files are limited to 4096 bytes; no journal, no `fsck`.
- A ring-3 fault ends the session; no per-process fault recovery yet.
- No network stack. Bluetooth is a protocol test double over COM2.
- x86_64 UEFI only, Secure Boot off.

[Unreleased]: https://github.com/Lunoriy/AngelOS/compare/v0.1.0...HEAD
[0.1.0]: https://github.com/Lunoriy/AngelOS/releases/tag/v0.1.0
