# Testing

The boot tests treat the serial log as the source of truth. A fixed sleep
guesses how long the guest needs; under a slow emulator the guess is often
wrong, the test types into a shell that is not ready, and the run reports a
failure that does not exist. `scripts/testlib.sh` polls instead: `wait_for`
returns only after the pattern reached the log, `wait_for_prompt` waits for the
prompt the kernel really prints, and the password steps wait for the question
the shell asks. Every wait has a timeout that names the step and prints the last
20 log lines, so a timeout fails the run instead of passing it. No sleep orders
two steps; the only sleeps are short pauses inside poll loops. Run
`bash scripts/test-testlib.sh` to check the helper without QEMU: it grows a log
in the background and shows a passing wait and a timeout that returns 1.
