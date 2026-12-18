# Shell

AngelOS has two shells. The kernel shell `angel` runs inside the kernel and owns storage, accounts and configuration. The ring-3 shell `ush` is a user process and reaches the kernel through syscalls. The boot sequence puts the login gate in front of the kernel shell, so `angel` is what you use after `angelos login:` or the graphical login card.

The default prompt is `[US] user@angelos:path#` for root and `[US] user@angelos:path$` for other accounts; the path is shortened with `~` inside the home directory. The line editor handles Backspace, Ctrl+C (abort), Ctrl+L (clear and redraw), Ctrl+U (clear line), Tab completion and escape sequences for history. History is in memory only and is lost on reset; `history` prints it. A line is split on whitespace into a command plus at most 8 arguments.

Prompt themes are `studio` (default), `classic`, `compact` and `diagnostic`; `theme [name|next]` selects or cycles them. `/etc/shell.conf` (installed by default with `ll`, `la`, `cls` aliases and a zsh-style prompt) is read first, then `~/.angelrc`. Both use `key = "value"` lines with `#` comments: `theme`, `banner`, `greeting`, `prompt`, `alias NAME = "command"`, `fn NAME = "command $1"`, `var NAME = "value"`, `env NAME = "value"` and `startup = "command"`. Prompts take `{layout}`, `{user}`, `{host}`, `{path}`, `{time}`, `{exit}`, `{priv}`, or zsh-style `%n`, `%m`, `%d`, `%~`, `%#`, `%t`, `$USER`, `$PWD`, `$HOME`, `$TIME` and `$VAR`. `reload` and `source ~/.angelrc` re-read the configuration; `source <file>` runs a script line by line. `alias`/`unalias` and `set`/`unset` (also `export`) change aliases and shell variables for the session. A syntax error prints a message and the shell keeps running. Tab completes commands, aliases, functions, theme names and file or directory paths (for `cd`, `ls`, `cat`, `write`, `source` and other path commands).

## Commands

`help` prints the built-in list. The main groups are:

| Job | Commands |
| --- | --- |
| Shell and configuration | `help`, `banner`, `reload`, `theme`, `alias`, `unalias`, `source`, `history`, `clear`, `echo` |
| System and firmware | `sysinfo`, `hw`, `arch`, `bootinfo`, `acpi`, `apic`, `irq`, `smp`, `cpus`, `bluetooth`, `splash`, `version`, `uptime`, `date`, `tone` |
| Memory and performance | `mem`, `heap`, `vm`, `profile`, `bench` (`perf`), `sched` |
| CPUs, buses and devices | `pci`, `manager`, `block`, `ahci`, `nvme`, `gpt`, `gpu`, `video` |
| Files and filesystems | `vfs`, `angelfs`, `git`, `ls`, `mkdir`, `rmdir`, `write`, `cat`, `edit`, `rm`, `cd`, `pwd`, `home` |
| Accounts and sessions | `whoami`, `id`, `user`, `users`, `useradd`, `userdel`, `passwd`, `su`, `fly`, `sudo` |
| Processes and services | `run`, `linux-run`, `ps`, `init`, `kill` |
| Packages | `pkg` |
| Network | `ip`, `ping`, `dns`, `dhcp` |
| Display and input | `gfx`, `settings`, `layout` |
| USB | `usb`, `usbdev`, `mount usb` |
| Installer and power | `install`, `reboot now`, `shutdown now`, `halt now`, `poweroff now`, `fault` |

`useradd`, `userdel`, `pkg update|install|remove`, `reboot`, `shutdown`, `halt`, `poweroff`, `fault`, `install`, `mount` and `edit` follow the kernel's account rules; a non-root account gets a permission-denied message that suggests `fly <command>`.

Some commands worth calling out:

- `mem`, `heap`, `vm`, `vfs`, `angelfs`, `users`, `user`, `sched` and `block` have self-test or subcommand forms.
- `edit <file>` is a small full-screen text editor with its own key handling and save path; see `docs/architecture/editor.md`.
- `install` starts the kernel installer. It lists disks, asks for a disk number and a typed confirmation, writes the running loader and kernel with a CRC-32 readback, and refuses the disk it booted from. It needs an AHCI or NVMe disk and is untested on real hardware.
- `dns <name>`, `ip`, `ip renew`, `ping` and `dhcp` use the network stack; see [Network](Network.md).
- `settings` opens the settings window; see [Settings](../SETTINGS.md). `gpu` reports PCI display devices and the active scanout; `video mp4 boot` plays the H.264 wallpaper.
- `pkg` installs, lists and removes packages; see [Packages](Packages.md).
- `linux-run <path>` runs a static Linux x86-64 ELF through the partial Linux ABI layer.

The exact command reference with arguments is [the handbook command reference](../handbook/06-command-reference.md). If that page and the dispatcher disagree, `kernel/src/shell/part12.rs` and `kernel/src/shell/part02.rs` win.

## The ring-3 shell

`ush` is a user program. Start it with `run ush` from the kernel shell; when it exits, control returns to `angel`. It accepts `help`, `banner`, `hello`, `info`, `memtest` and `exit`; see [ush shell](ush-Shell.md). Packaged programs are added to the program search path under `/usr/pkgs`.

## Keyboard layout switch

The keyboard map in `kernel/src/keymap.rs` holds US and German tables. DE adds German punctuation, umlauts and `ß`, and AltGr for third-level characters. Dead keys and Compose are not implemented.

- Ctrl+Alt+L toggles the layout at runtime.
- `layout` shows the current layout; `layout us` and `layout de` switch it.
- The choice is stored as `layout=us` or `layout=de` in `/etc/settings.conf` and restored at boot. The prompt shows `[US]` or `[DE]`.
- Input on the serial console is decoded as UTF-8 into code points, and the terminal font has an extended glyph table (`kernel/src/terminal/font8x16_ext.rs`) for characters outside ASCII.
- The `tests/keymap.rs` host test covers both tables, AltGr, the toggle, persistence and UTF-8 decoding. The layout has not been run on a physical German keyboard.

See [Keyboard](../KEYBOARD.md) for the key tables.

## Limits

- One kernel shell session at a time; scripts run line by line with at most 8 arguments per command, no pipes or redirection in the kernel shell.
- No `logout`; the shell runs until the machine resets.
- The kernel shell shares the serial and framebuffer console with the login prompt. On a machine with neither a keyboard nor a serial line there is no way to log in.
