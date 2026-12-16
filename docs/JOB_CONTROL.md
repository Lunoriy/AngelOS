# Shell job control

The kernel shell (`angel`) starts each program it runs in its own process
group with the group id equal to the process id. The shell itself uses group 0,
which no process can have.

A foreground program owns the terminal. Ctrl+C (SIGINT), Ctrl+\ (SIGQUIT) and
Ctrl+Z (SIGTSTP) go only to the foreground group. The shell polls the console
while it waits for a foreground job, so these keys work even when the program
is not reading the terminal. A background program that reads the terminal
receives SIGTTIN for its group and stops without consuming input. Ctrl+C at
the shell prompt cancels the input line and does not signal the shell.

Commands:

- `cmd &` starts `cmd` in the background and prints `[n] pid`.
- `jobs` lists jobs with job number, state, pid, pgid and command.
- `fg %n` brings a stopped or background job to the foreground and continues
  it with SIGCONT.
- `bg %n` continues a stopped job in the background.
- `kill %n [sig]` sends a signal to the job's process group (SIGTERM by
  default).

`wait4` accepts `WUNTRACED` and reports a stopped child with the stop signal in
bits 8..15 and `0x7f` in the low byte. A stopped process keeps its address
space and continues on SIGCONT. A finished background job is reported before
the next prompt.

Host tests are in `tests/job_control.rs`. `scripts/job-control-test.sh` boots
the guest and checks background start, Ctrl+Z stop, `fg`/`bg`, SIGTTIN,
`kill %n` and Ctrl+C at the prompt.
