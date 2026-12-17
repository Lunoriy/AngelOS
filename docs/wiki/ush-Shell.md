# ush shell

There are two shells in AngelOS. They are different programs and the difference
matters.

## The kernel shell

`kernel/src/shell.rs` is the interactive console. It runs inside the kernel, its
name is `angel` and its prompt is `angelos:<user>>`, for example
`angelos:root>` after a root login and `angelos:max>` for the default account.

It is the real environment: process control, files, accounts, hardware
diagnostics and the self-tests. `help` prints the table. Groups of commands:

- system: `sysinfo`, `hw`, `arch`, `bootinfo`, `uptime`, `version`, `bench`,
  `mem`, `heap`, `profile`, `clear`, `reboot`, `shutdown`;
- devices: `pci`, `acpi`, `apic`, `irq`, `smp`, `cpus`, `ahci`, `nvme`, `block`, `gpt`,
  `bluetooth`, `manager`;
- processes: `user run <name>`, `user test`, `ps`;
- files: `ls`, `mkdir`, `rmdir`, `write`, `cat`, `rm`, `cd`, `pwd`, `vfs`;
- accounts: `users`, `useradd`, `userdel`, `passwd`, `whoami`, `id`, `home`,
  `su`, `fly` (`sudo` is an alias) ;
- tests: `splash test`, `vm test`, `mem test`, `heap test`, `vfs test`,
  `users test`, `user test`, `smp test`, `apic test`.

Input arrives from the PS/2 keyboard (`kernel/src/input.rs`) or from COM1. Output
goes to the framebuffer console and to the serial port.

## The user shell

`user/ush.c` is a ring-3 program. It is built like any other user image by
`scripts/build-user.sh`, is embedded in the kernel and is started from the
kernel shell:

```text
angelos:max> user run ush
angel-ush: type hello, info, memtest, exit
ush> hello
Hello AngelOS! from Ring 3
ush> exit
[user] ush PASS
```

It has four commands: `hello`, `info`, `memtest` and `exit`. Each of the first
three is started with `spawn(name)` and collected with `wait(pid)`. The prompt is
`ush> `.

How it works: it prints the banner, reads one byte at a time from file
descriptor 0 into a 64-byte line, stops at CR or LF, and calls `yield` while no
byte is available, because `read` does not block. When the line matches a
command it spawns the embedded image, waits for it, and loops. `exit` returns
from `main`, and the runtime calls `exit(0)`.

What `ush` does not have: path handling, a working directory, quoting, globbing,
pipes, redirection, job control, file I/O, history or command completion. It runs
only images that are already embedded in the kernel. It exists to show that a
shell can live in ring 3 and use the same syscalls as any other process, not to
be a usable shell.

The larger user environment is not there yet. `init` (PID 1 supervisor),
`service` and `ps` exist; user-space file coreutils, pipes, redirection and
scripting do not. See [Roadmap](Roadmap) and `docs/USER_RUNTIME.md`.
