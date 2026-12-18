# ush shell

There are two shells in AngelOS. They are different programs and the difference matters.

## The kernel shell

`kernel/src/shell/` is the interactive console. It runs inside the kernel, its name is `angel` and its prompt is `[US] user@angelos:path#` by default, for example `[US] root@angelos:~#` after a root login. The layout tag changes to `[DE]` when the German keymap is active.

It is the real environment: process control, files, accounts, hardware diagnostics and the self-tests. `help` prints the command table. The groups and commands are listed on the [Shell](Shell.md) page.

Input arrives from the serial console, PS/2 keyboard or USB HID keyboard. Output goes to the framebuffer compositor and the serial port.

## The user shell

`user/ush.c` is a ring-3 program built by `scripts/build-user.sh` and started from the kernel shell with `run ush`:

```text
angel> run ush
AngelOS
angel-ush: ... | x86-64 | ring 3
ush [US] root@angelos:/# help
Shell
  help             Show commands
  banner [on|off]  Show the welcome or clear the screen
  exit             Return to angel
Programs
  hello            Print a greeting
  info             Show process information
  memtest          Test memory
```

`hello`, `info` and `memtest` spawn the matching ring-3 image and wait for it. `exit` returns to the kernel shell.

## Limits

`ush` has a 64-byte line buffer, splits on whole lines only, and has no arguments, pipes, redirection, environment or file access. See [Shell](Shell.md) and [Ring 3](../RING3.md).
