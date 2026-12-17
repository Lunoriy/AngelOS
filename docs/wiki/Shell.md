# Shell

AngelOS has two shells. The kernel shell `angel` runs inside the kernel and owns storage, accounts and configuration. The ring-3 shell `ush` is a normal user process and reaches the kernel only through the 15 syscalls. The boot sequence puts the login gate in front of the kernel shell, so `angel` is what you use after `angelos login:`.

The prompt is `name@angelos:/current/path#` for root and `name@angelos:/current/path$` for other accounts. The line editor handles Backspace, Ctrl+C (abort), Ctrl+L (clear and redraw), Ctrl+U (clear line), Tab completion and escape sequences for history. The history list is in memory only and is lost on reset; `history` prints it. A line is split on whitespace into a command plus at most 8 arguments. An unknown command prints a not-found line.

## Commands on main

`help` (alias `?`) prints the built-in list. The same commands are grouped here by what they are for. Aliases in parentheses are accepted by the dispatcher; `sched`, `echo` and `perf` work even though they are not in the printed help table.

| Job | Commands |
| --- | --- |
| System and firmware | `help` (`?`), `sysinfo` (`info`), `hw` (`cpu`), `arch`, `bootinfo`, `acpi`, `apic`, `irq`, `smp`, `cpus`, `bluetooth`, `splash`, `version`, `uptime`, `date`, `time`, `clear`, `echo` |
| Memory and performance | `mem`, `heap`, `vm`, `profile`, `bench` (`perf`), `sched` |
| CPUs, buses and devices | `pci`, `manager` (`ports`), `block`, `ahci`, `nvme`, `gpt` |
| Files and filesystems | `vfs`, `angelfs`, `ls`, `mkdir`, `rmdir`, `write`, `cat`, `edit`, `rm`, `cd`, `pwd`, `home` |
| Accounts and sessions | `whoami`, `id`, `user`, `users`, `useradd`, `userdel`, `passwd`, `su`, `fly`, `sudo` |
| Processes and services | `user`, `ps`, `sched` |
| Network | `dns`, `dhcp` |
| Installer | `install` |
| Power and fault test | `reboot now`, `shutdown now`, `halt now`, `poweroff now`, `fault` |

`useradd`, `userdel`, `reboot`, `shutdown`, `halt`, `poweroff`, `fault` and `install` require root. A non-root account gets `permission denied: '<command>' requires root (try fly <command>)`. `reboot`, `shutdown`, `halt` and `poweroff` require the literal word `now`; a stray line does nothing. `fault` executes `int3` on purpose to check that the exception path works, and the kernel halts from there by design.

Some commands worth calling out:

- `mem`, `heap`, `vm`, `vfs`, `angelfs`, `users`, `user`, `sched` and `block` have their own self-test or subcommand forms. `vfs` and `angelfs` mount, check and test the storage layers described in [Files](Files.md).
- `edit <file>` is a small full-screen text editor with its own key handling and save path; the limits are in [Editor](../architecture/editor.md).
- `install` starts the kernel installer. It lists disks, asks for a disk number and a typed confirmation, writes the running loader and kernel with a CRC-32 readback, and refuses the disk it booted from. It needs an AHCI disk and is untested on real hardware.
- `dns <name>` resolves one name through the UDP resolver; `dhcp` runs one DHCP client pass over the e1000. Both need the network stack and a NIC, and both appear in [Network](Network.md).
- `profile` switches policy objects such as the tick rate; `bench` runs the scheduler benchmark. `bootinfo` prints the handoff fields; `splash` prints or tests the framebuffer console.

The exact command reference with arguments is [the handbook command reference](../handbook/06-command-reference.md). If that page and the dispatcher disagree, the dispatcher in `kernel/src/shell/part12.rs` wins.

## The ring-3 shell

`ush` is a user program. Start it with `user run ush` from the kernel shell; when it exits, control returns to `angel`. The old four commands are `hello`, `info`, `memtest` and `exit`; see [ush shell](ush-Shell.md). User programs also include a test image used by `user test`, and packages on the package branch can add commands to the program search path.

## Keyboard layout switch

On `main`, the keyboard map in `kernel/src/keymap.rs` is US ASCII only. It translates PS/2 set-1 scancodes with Shift, Ctrl and Caps Lock, and maps F2, F5 and Delete to escape sequences for the editor. There is no layout switch and no dead-key handling.

A German layout is on the unmerged branch `origin/feat/keymap` (files `kernel/src/keymap.rs`, `kernel/src/keymap/text.rs`, `docs/KEYBOARD.md`, `tests/keymap.rs`):

- The map holds US and DE tables. DE adds the German punctuation, umlauts and `ß`, and AltGr for the third-level characters. Dead keys and Compose are not implemented; AltGr+Shift is not a separate level.
- Ctrl+Alt+L toggles the layout at runtime.
- The `layout` command shows the current layout or switches it (`layout us`, `layout de`).
- The choice is stored as `layout=us` or `layout=de` in `/etc/settings.conf` and restored at boot. The prompt shows `[US]` or `[DE]`.
- Input on the serial console is decoded as UTF-8 into code points, and the terminal font gets an extended glyph table (`kernel/src/terminal/font8x16_ext.rs`) for the characters that do not fit the ASCII 8x16 font. The editor and xHCI path are updated to carry the same bytes.
- The `tests/keymap.rs` host test covers both tables, AltGr, the toggle, persistence and UTF-8 decoding. The branch has not been run on a physical German keyboard and is not in `main`.

## Commands on other branches

These commands are not in `main`. They belong to the branch named beside them and are documented on the linked pages:

| Command | Branch | What it does |
| --- | --- | --- |
| `layout [us\|de]` | `feat/keymap` | Show or switch the keyboard layout |
| `settings` (and Ctrl+S at the prompt) | `feat/settings` | Open the settings window; see [Graphics](Graphics.md) |
| `pkg list`, `available`, `update`, `install`, `remove`, `info` | `feat/pkg-net` | Package manager; see [Packages](Packages.md) |
| `usb`, `usbdev`, `mount usb` | `feat/hotplug` | USB sticks and hot-plug; see [Drivers](Drivers.md) |

## Limits

- One shell session at a time, no job control, no pipes, no redirection, no shell scripting, no quoting; arguments are split on whitespace into at most 8 words.
- No `logout`; the shell runs until the machine resets. History is in memory only.
- The kernel shell shares the serial and framebuffer console with the login prompt. On a machine with neither a keyboard nor a serial line there is no way to log in.
- Changing settings on `main` means writing files with the shell or `edit`; there is no settings command until the `feat/settings` branch.
