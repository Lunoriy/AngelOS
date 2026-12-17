# Firefox on AngelOS

The Linux ABI path reuses the existing ring-3 loader, scheduler, VFS and sockets.
A Gecko port would need a native platform layer for threads, sandboxing, graphics and I/O. SpiderMonkey alone supplies JavaScript without the browser engine.

The fixture is Debian Bookworm’s unmodified x86-64 Firefox ESR `140.12.0esr-1~deb12u1` PIE and glibc `2.36-9+deb12u14`. Mozilla’s Linux ESR 153.9 launcher is fixed at `0x200000`, inside the kernel’s supervisor identity map. Debian’s PIE can load in AngelOS’s existing user window. The tested executable requests glibc’s `/lib64/ld-linux-x86-64.so.2` and depends on libc, libstdc++, libm and libgcc_s. Its Gecko runtime also needs libxul, Firefox’s bundled libraries, GTK, GLib, graphics and font libraries. A musl loader cannot satisfy those glibc ABI dependencies.

```sh
bash scripts/firefox-proof.sh /path/to/usr/lib/firefox-esr/firefox-esr /path/to/lib/x86_64-linux-gnu/ld-linux-x86-64.so.2
```

The harness builds a disposable ESP and types `browser firefox --headless --version` in the desktop terminal. The kernel maps both ELF images and enters glibc with the executable’s Linux auxiliary vector. glibc reports missing `libstdc++.so.6` and exits 127 before Firefox’s entry point. [Serial](../images/latest/firefox-loader-serial.txt) · [QEMU screenshot](../images/latest/firefox-loader.png)

- AngelFS caps files at 256 KiB and Linux file mappings at 64 MiB. The tested `libxul.so` is about 169 MiB. A runtime filesystem needs room for the Firefox tree and its DSOs, plus loader-compatible mapping placement, ELF RELRO and per-thread FS/TLS.
- Linux clone and futex cover a subset of pthread behavior. Firefox still needs thread TLS and child-TID semantics, signals, process and sandbox support, and more descriptor and event APIs.
- Existing IPv4 TCP sockets are a starting point. Firefox needs Linux resolver inputs and UDP/TCP DNS, its own NSS TLS and trust data, and UNIX sockets with descriptor passing for Wayland.
- Headless startup is the first Gecko target. A window needs a Wayland compositor path with shared buffers and input, an X11 server, or a native graphics port. AngelOS’s framebuffer and desktop compositor provide the final display surface.
