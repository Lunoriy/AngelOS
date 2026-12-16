# Processes

`ps`, `top`, `kill` and `killall` are the shell commands that show what runs on
the machine and stop a program. They work on the process table in
`kernel/src/process.rs` and on the scheduler in `kernel/src/sched.rs`.

| Command | What it does |
| --- | --- |
| `ps` | One table of the running processes, sorted by pid. |
| `ps -a` | The same table plus the kernel threads. |
| `top` | The same list, redrawn every second, with a summary line. Any key stops it. |
| `kill <pid>` | Asks one process to stop. |
| `kill -9 <pid>` | Forces the same stop. |
| `killall <name>` | Asks every process with that name to stop, as far as the caller may. |
| `killall -9 <name>` | Forces the same stops. |

## `ps`: the columns

```
PID USER  STATE CPU      COMMAND
--- ----- ----- -------- -------
  1 root  run   0:00.184 init
  2 root  run   0:00.052 service
  7 angel stop  0:00.310 editor
```

| Column | Meaning |
| --- | --- |
| `PID` | The process id. A kernel thread with `-a` shows its thread id instead. |
| `USER` | The account that owns the process, or `kernel` for a kernel thread. |
| `STATE` | `run`, `stop`, `zombie`, or `ready` / `run` / `block` / `dead` for a kernel thread. |
| `CPU` | Processor time the process has used, as `minutes:seconds.milliseconds`. A dash for a kernel thread, because the kernel does not measure them. |
| `COMMAND` | The process name, or the name of the kernel thread. |

The header names every column and the widths follow the data, so a long name
pushes only the last column. Rows are sorted by pid. Processes come first and
kernel threads after them, because a process is the thing a user may stop.

Processor time is charged by the scheduler: every timer tick that interrupts a
ring-3 thread adds one tick to its process. `CPU` is therefore real time on a
processor, not wall-clock time.

Below the table, one line gives the totals:

```
[ps] 3 process(es), 2 kernel thread(s) | frames free 101376 of 129024
```

## `top`: the summary and the redraw

`top` draws the same table once a second inside the terminal window:

```
[top] uptime 0:01:12 | processes 3 | load 2 | free memory 396 MiB

 PID USER  STATE CPU      COMMAND
 ...

[top] press any key to stop
```

| Field | Meaning |
| --- | --- |
| `uptime` | Time since boot, from the scheduler's own tick counter. |
| `processes` | Entries in the process table, stopped ones included. |
| `load` | Runnable threads: running plus ready in a run queue, idle and sleeping threads excluded. The scheduler counts them, nothing estimates them. |
| `free memory` | Free physical frames, in MiB. |

The frame clears the grid and redraws it through the terminal widget, so only
the damaged cells reach the screen. On a machine without a compositor or a
terminal window there is nothing to redraw on: `top` prints one snapshot
instead and says so in its first line, then returns to the prompt.

`top` stops on any key from the serial console or the keyboard. It also stops by
itself after 600 frames, so a machine whose input is dead still reaches a prompt.

## Permission rules

`kill` and `killall` use the shell's login identity (`whoami`).

| Caller | May stop |
| --- | --- |
| root (uid 0) | any process |
| any other account | only its own processes |
| anybody | never pid 1 |
| anybody | never a kernel thread |

`pid 1` is the init service supervisor: it starts and restarts services, so it
is not a thing to stop from the shell. Kernel threads have no address space and
no pid, so `kill` refuses them by name when the number matches a thread id.

Every refusal has its own line, and nothing is killed when it appears:

```
angel: pid 1 is the init supervisor; it cannot be stopped
angel: 'idle' is a kernel thread; kernel threads cannot be stopped
angel: not allowed: 'service' belongs to uid 0, you are uid 1000; use fly to become root
angel: no such process
```

## What a stop does

`kill` records a stop request in the process table. It does not reach into
another processor's stack:

1. The target thread meets the request at its next timer tick. A thread that
   spins in ring 3 meets it there; a thread that sleeps is woken early, so a
   `kill` reaches a waiting process instead of the end of its sleep.
2. The process lands in state `stop` and keeps the exit code of the request:
   `-15` for `kill`, `-9` for `kill -9`.
3. The thread leaves through the normal exit path. The idle reaper destroys its
   address space, so the memory is released, not leaked.
4. A parent that waits for the child gets the exit code back instead of waiting
   forever. `ps` keeps showing the entry in `stop`; the next process that needs
   a table slot takes it. When the table is full, `kill` is still what removes a
   stopped entry.

A second `kill` on a stopped process answers `angel: 'x' already exited`.

`killall` matches the name exactly, stops every match the caller may stop, and
says how many:

```
[killall] stopped 2 process(es) named 'hello'
[killall] stopped 2 process(es) named 'hello', 1 refused
[killall] stopped 0 processes named 'service' (1 refused)
[killall] stopped 0 processes: nothing is named 'hello'
```

## Where the code lives

| File | Holds |
| --- | --- |
| `kernel/src/proctools.rs` | The columns, the widths, the order, the permission rules, the stop state machine, the `top` text, and the kernel bridge that reads the tables and draws the frame. |
| `kernel/src/process.rs` | The process table, the `stop` state, the stop request, the processor time and the snapshot `ps` reads. |
| `kernel/src/sched.rs` | The stop hook in the timer gate, the sleeper wake-up, the thread snapshot and the load count. |
| `tests/process_tools.rs` | The host tests. |

## Applying the wiring

This branch commits the new files — `kernel/src/proctools.rs`, `tests/process_tools.rs`
and this document — directly. The edits to `kernel/src/sched.rs`,
`kernel/src/process.rs`, `kernel/src/shell.rs`, `kernel/src/main.rs` and
`scripts/test.sh` are in `patches/proctools-wiring.patch`, because those files
are larger than one write through the file API. Apply it before you build:

```
git apply patches/proctools-wiring.patch
```

After that the four commands are in the shell, and `ps` shows the kernel table
instead of the ring-3 coreutil. `user run ps` still reaches the coreutil.

## Tests

The pure half of the module needs no boot. It takes plain rows and writes text,
so it compiles on the host:

```
rustc --edition 2021 --test tests/process_tools.rs -o build/process_tools_test
./build/process_tools_test
```

19 tests cover the header and the column widths, the pid order, the CPU time
format, kernel threads with `-a` and their place after the processes, the
permission rules for root and for an ordinary account, the refusal for pid 1 and
for kernel threads, the stop state machine including a waiting parent, the
`killall` counts, the `top` summary with a known state, and the single-snapshot
fallback.

`scripts/test.sh` types `ps` at the prompt and then `user run ps`, which is the
ring-3 coreutil that reads the same table through the syscall ABI.

## What is still missing

- No way to continue a stopped process: `stop` is final, there is no `cont` or
  `SIGCONT`. A stopped entry is only ever reused by a new process.
- Kernel threads have no processor time of their own, so `ps -a` shows a dash.
- No memory column: `ps` shows how many frames are free overall, not how many a
  process holds.
- `top` has no sorting keys, no per-column highlight and no refresh interval
  option.
- The stop request is a two-state flag, not a signal table: no `SIGTERM`
  handler, no signal numbers as arguments beyond `-9`, and no queue of pending
  signals.
- `kill` finds a kernel thread only when the number matches its thread id. There
  is no `ps` column that prints it, so the name in the refusal is the only clue.
- Nothing here has been checked on a real boot from this branch: the host tests
  cover the text and the rules, the scheduler hook and the widget need QEMU.

## See also

- [Processes and threads](architecture/process.md)
- [Scheduler](architecture/scheduler.md)
- [Test guide](guides/test.md)
