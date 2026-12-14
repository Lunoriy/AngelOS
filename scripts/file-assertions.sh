#!/usr/bin/env bash
# File command, redirection and pipe assertions, sourced by scripts/test.sh
# after the boot.
#
# The shell block in test.sh writes /tmp/a, copies it with `>` into /tmp/b,
# appends with `>>`, copies it with `cp`, moves it with `mv`, lists the
# directory, sends it through a pipe and removes it again. Every label below
# appears only after the command returned; the pipe payload is longer than the
# engine's 64-byte buffer, so it also proves that neither side stalls.
#
# The caller defines `expect` and the `FAILED` counter; this file only adds
# assertions.

expect "one two three"
expect "[vfs] write     /tmp/a (13 bytes, mode=0o644)"
expect "[vfs] cat       /tmp/b (13 bytes)"
expect "[vfs] cat       /tmp/b (22 bytes)"
expect "one two threeappended"
expect "[vfs] cp        /tmp/b -> /tmp/c (22 bytes)"
expect "[vfs] mv        /tmp/c -> /tmp/d"
expect "[vfs] rm        /tmp/b"
expect "[vfs] rm        /tmp/a"
expect "[vfs] rm        /tmp/d"
expect "[vfs] error     cat /tmp/nothing: file does not exist"

# A plain `ls` prints names, one per line, with no `[vfs]` prefix.
expect_line() {
    if ! grep -qxF -- "$1" "$CLEAN"; then
        echo "  FAIL  missing line: $1"
        FAILED=$((FAILED + 1))
    else
        echo "  ok    line: $1"
    fi
}
expect_line "a"
expect_line "d"

# More than one buffer of data through `echo ... | cat`.
PIPE_PAYLOAD=""
for _piece in $(seq 24); do
    PIPE_PAYLOAD="${PIPE_PAYLOAD}abcdefgh"
done
expect "$PIPE_PAYLOAD"
