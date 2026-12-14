# Security policy

AngelOS is an experimental operating system. It runs on the machine with full
privileges and it has no signature check, no ASLR and no Secure Boot support.
Treat it as untrusted code that you boot on purpose.

## Reporting a vulnerability

Do not open a public issue. Use the private reporting of this repository: go to
the **Security** tab and choose **Report a vulnerability**. That opens a private
advisory that only the owner can read.

Include:

- the commit you built and how you built it;
- the QEMU command line, or the hardware model and firmware version;
- what an attacker gains: kernel memory read or write, ring-3 to ring-0 escape,
  disk corruption, or something else;
- the shortest reproduction you have, with the serial log.

Expect an answer when the owner has one. This is a one-person project and there
is no paid response time, no bounty and no CVE process.

## In scope

- The kernel: syscall argument validation, user pointer checks, page table
  handling, the ELF loader, the heap and the scheduler.
- The ring-3 boundary: anything that lets a user process read or write kernel
  memory, mark its own pages writable and executable, or act as another account.
- The UEFI loader and the installer: image parsing, payload readback, partition
  table writes, and any write to a disk other than the selected target.
- The persistent stores on `AngelData`: corrupting the superblocks or a record,
  or writing outside the partition.
- The build: a source file that produces a binary which behaves differently from
  what the source says.

## Out of scope

- Bugs in QEMU, OVMF or other firmware. Report those upstream.
- Missing features that are documented as missing: no Secure Boot, no ASLR, no
  signature check, no socket layer or TCP, no USB storage, no mouse driver, no
  4K-native disks, no protection against an attacker with physical access.
- A crash, panic or fault that needs no privilege and gives no memory access:
  send it as a normal bug report.
- Anything that needs a modified build, a debugger attached or a modified
  emulator.

## What is not a vulnerability here

- A user process that can halt the machine through a documented syscall.
- The installer destroying the selected disk. It says so and asks for `ERASE`.
- Reading the serial log. The log is the console.
