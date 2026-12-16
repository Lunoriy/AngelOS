# 06 Command reference

The kernel shell is `angel`. It splits a line into a command word and up to
eight arguments. This page lists every command the match accepts, with one
example each.

Root-only: `useradd`, `userdel`, `reboot`, `shutdown`, `halt`, `poweroff`,
`fault`, `pkg update`, `pkg install <name>` and `pkg remove <name>`. Without root the shell
prints
`angel: permission denied: '<command>' requires root (try fly <command>)`.

## System

| Command | Example | Purpose |
| --- | --- | --- |
| `help` | `help` | command list; `?` is an alias |
| `sysinfo` | `sysinfo` | system summary; `info` is an alias |
| `hw` | `hw` | CPU, topology, caches, ISA features; `cpu` is an alias |
| `arch` | `arch` | GDT, TSS, entry stack, double-fault IST |
| `splash` | `splash test` | GOP banner and renderer self-test; `info`, `test` |
| `acpi` | `acpi` | RSDP, MADT, MCFG, table list |
| `bootinfo` | `bootinfo` | the handoff block and its validation |
| `version` | `version` | kernel identification |
| `uptime` | `uptime` | time since boot |
| `history` | `history` | command history |
| `clear` | `clear` | clear the terminal |

## Memory and scheduling

| Command | Example | Purpose |
| --- | --- | --- |
| `mem` | `mem test` | frames and allocator; `map`, `alloc`, `free`, `test` |
| `heap` | `heap test` | slab heap; `info`, `test`, `trim`, `audit` |
| `vm` | `vm fault` | paging and self-test; `info`, `test`, `fault` |
| `smp` | `smp test` | MADT CPUs, AP states, parallel run |
| `sched` | `sched` | scheduler state and self-test |
| `profile` | `profile` | switch profile; `max`, `latency`, `network`, `storage`, `balanced` |
| `bench` | `bench all` | measurements; `tsc`, `mem`, `alu`, `alloc`, `all`; `perf` is an alias |

## Interrupts and timers

| Command | Example | Purpose |
| --- | --- | --- |
| `apic` | `apic test` | LAPIC, IOAPIC, timer delivery, ISA IRQ0, one-shot |
| `irq` | `irq info` | IRQ routing, vector allocation; `test [cpu]`, `alloc` |

## Buses and devices

| Command | Example | Purpose |
| --- | --- | --- |
| `pci` | `pci list` | ECAM devices, BARs, MSI/MSI-X; `info`, `list` |
| `manager` | `manager usb` | port inventory; `network`, `bluetooth`, `disk`, `nvme`, `usb`, `display`, `hdmi`, `displayport`; `ports` is an alias |
| `bluetooth` | `bluetooth init` | HCI over COM2; `info`, `init`, `test` |

## Storage

| Command | Example | Purpose |
| --- | --- | --- |
| `block` | `block test` | AHCI/NVMe sector layer; `info`, `stats`, `queue`, `test` |
| `ahci` | `ahci read` | AHCI port and sector read; `info`, `read` |
| `nvme` | `nvme test` | NVMe controller and LBA-0 read; `info`, `test`, `write` |
| `gpt` | `gpt list` | GPT header, CRCs, partitions; `info`, `list` |

## Files

| Command | Example | Purpose |
| --- | --- | --- |
| `vfs` | `vfs test` | persistent tree; `info`, `test`, `mount`, `unmount`, `fsck` |
| `angelfs` | `angelfs info` | AngelFS volume; `info`, `format`, `mount`, `unmount`, `fsck`, `test` |
| `git init` | `git init` | create `.git` in the current directory on branch `main` |
| `git status` | `git status` | staged, unstaged and untracked paths |
| `git add` | `git add note.txt` | stage one or more files or directories; `.` stages the tree |
| `git commit` | `git commit -m "first"` | commit the index with the current account as author and committer |
| `git log` | `git log` | commit history with hash, author, date and message |
| `git diff` | `git diff` | unified diff of the working tree against HEAD |
| `git checkout` | `git checkout feature` | switch branch and update files and index |
| `git branch` | `git branch feature` | list branches or create one at HEAD |
| `git rev-parse` | `git rev-parse HEAD` | print the current commit hash |
| `ls` | `ls /` | list a directory |
| `mkdir` | `mkdir /work` | create a directory |
| `rmdir` | `rmdir /work` | remove an empty directory |
| `write` | `write /work/note hello` | create or overwrite a file, at most 256 KiB on a mounted AngelFS volume |
| `cat` | `cat /work/note` | print a file |
| `rm` | `rm /work/note` | remove a file |
| `cd` | `cd /work` | change the working directory |
| `pwd` | `pwd` | print the working directory |

## Packages

| Command | Example | Purpose |
| --- | --- | --- |
| `pkg` | `pkg update` | packages: `list`, `available`, `update`, `install <name> [version]`, `remove <name>`, `info <name>`; update, install and remove need root; install uses local files first, then the mirror in `/etc/pkg.conf` |

## Accounts

| Command | Example | Purpose |
| --- | --- | --- |
| `users` | `users list` | accounts and home directories; `list`, `test` |
| `whoami` | `whoami` | current account |
| `id` | `id` | UID and GID |
| `home` | `home` | home path and directory |
| `useradd` | `useradd bob` | create a locked account, root only |
| `userdel` | `userdel bob` | remove an account, root only |
| `passwd` | `passwd -s bob` | password; `-l`, `-u`, `-s` |
| `su` | `su root` | switch the login identity |
| `fly` | `fly reboot` | run one command as root |
| `sudo` | `sudo reboot` | alias for `fly` |

## Processes and machine control

| Command | Example | Purpose |
| --- | --- | --- |
| `user` | `user run ush` | ring-3 processes; `run <name>`, `test`, `badelf` |
| `ps` | `ps` | process listing |
| `reboot` | `reboot now` | reset through the ACPI reset register; needs `now` |
| `shutdown` | `shutdown now` | stop the kernel; `halt`, `poweroff` are aliases; needs `now` |
| `fault` | `fault` | breakpoint to test exception entry; halts |
| `echo` | `echo hello` | print the arguments |

## Examples

On a directory-backed ESP, where the persistent store is unavailable:

```text
root@angelos:/# sysinfo
root@angelos:/# vfs test
root@angelos:/# user run ush
```

On the disk image, with a file written and read back:

```text
root@angelos:/# mkdir /work
root@angelos:/# write /work/note hello world
root@angelos:/# cat /work/note
hello world
```

A Git repository on a mounted AngelFS directory:

```text
root@angelos:/# angelfs mount /mnt
root@angelos:/# mkdir /mnt/project
root@angelos:/# cd /mnt/project
root@angelos:/# write note.txt hello
root@angelos:/# git init
root@angelos:/# git add note.txt
root@angelos:/# git commit -m "first commit"
root@angelos:/# git branch feature
root@angelos:/# git checkout feature
```

The repository uses the standard layout: `.git/HEAD`, `.git/refs/heads/*`,
`.git/objects/xx/yyyy` and `.git/index` version 2. Commits record the current
account as `name <name@angelos.local>` for author and committer, plus the kernel
wall-clock time and the message. `git add` reports a clear error when a loose
object would exceed the AngelFS file limit (256 KiB).

## Notes

- `help` prints 66 entries. `sched` and `echo` are implemented and are not in
  that list.
- `reboot`, `shutdown`, `halt` and `poweroff` do nothing without the word `now`
  after the command name; a bare name prints one line and leaves the machine
  running.
- `manager usb` also prints the xHCI controller state and the HID boot keyboard
  state.
- Aliases the match accepts and `help` does not show: `?`, `info`, `cpu`,
  `ports`, `perf`, `halt`, `poweroff`.
- An unknown command prints `angel: command not found: <word>`.
- Arguments after the eighth are dropped.
- The prompt is `root@angelos:/#` for root and `user@angelos:/$` otherwise.

## See also

- [Run in QEMU](03-run-in-qemu.md): how to reach the prompt.
- [Troubleshooting](05-troubleshooting.md): a fault and a block error explained.
