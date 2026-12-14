# Shell guide

This guide shows the file commands of the kernel shell, `angelos`, with one
worked example each. The ring-3 shell `ush` is a different program with a
smaller command set; see [ush shell](../wiki/ush-Shell.md).

Every command below runs against the VFS, keeps the identity of the logged-in
account, and answers with a readable reason when it fails. The shell keeps
running after an error.

## ls

`ls <path>` prints one name per line. `ls -l <path>` prints the long form:
owner, group, mode, type and size.

```text
angelos:root> ls /tmp
filecheck
dircheck
angelos:root> ls -l /tmp
[vfs] list      /tmp (2 entries)
[vfs] entry     dircheck         uid=0 gid=0 mode=0o755 dir size=0
[vfs] entry     filecheck        uid=0 gid=0 mode=0o644 file size=21
```

The long form is the only form that prints the `[vfs]` prefix lines. The plain
form prints the names with no decoration, so it can feed a file or a pipe.

## write

`write <path> [text...]` creates or overwrites a file. The text is the words
after the path, joined with single spaces. The VFS caps a file at 4096 bytes.

```text
angelos:root> write /tmp/greeting hello world
[vfs] write     /tmp/greeting (11 bytes, mode=0o644)
```

## cat

`cat <path>` prints a file.

```text
angelos:root> cat /tmp/greeting
[vfs] cat       /tmp/greeting (11 bytes)
hello world
```

`cat` with no argument copies descriptor 0 to descriptor 1. With `<` the input
is the file:

```text
angelos:root> cat < /tmp/greeting
hello world
```

## cp

`cp <source> <destination>` creates the destination and copies every byte.

```text
angelos:root> cp /tmp/greeting /tmp/copy
[vfs] cp        /tmp/greeting -> /tmp/copy (11 bytes)
```

## mv

`mv <source> <destination>` removes the source after the destination holds the
same bytes. AngelFS has no rename record yet, so a move is a copy followed by
an unlink. It is not atomic: if the unlink fails, both names stay.

```text
angelos:root> mv /tmp/copy /tmp/renamed
[vfs] mv        /tmp/copy -> /tmp/renamed
```

## rm

`rm <path>` removes a file.

```text
angelos:root> rm /tmp/renamed
[vfs] rm        /tmp/renamed
```

## mkdir and rmdir

`mkdir <path>` creates a directory with the current identity. `rmdir <path>`
removes an empty directory.

```text
angelos:root> mkdir /tmp/work
[vfs] mkdir     /tmp/work owner=0:0 mode=0o755
angelos:root> rmdir /tmp/work
[vfs] rmdir     /tmp/work
```

## Redirection

The shell rebinds descriptors 0, 1 and 2 for one command. The command writes to
descriptor 1 and never learns that the destination is a file.

| Operator | Effect |
| --- | --- |
| `command > file` | descriptor 1 is `file`, opened with `O_CREAT` and `O_TRUNC` |
| `command >> file` | descriptor 1 is `file`, opened with `O_CREAT` and `O_APPEND` |
| `command < file` | descriptor 0 is `file`, opened `O_RDONLY` |
| `command 2> file` | descriptor 2 is `file`, opened with `O_CREAT` and `O_TRUNC` |

The operator may touch its neighbour (`>file`, `2>file`), but there is no
quoting, so a space always ends a word.

```text
angelos:root> ls /tmp > /tmp/names
angelos:root> cat /tmp/names
filecheck
angelos:root> echo one > /tmp/log
angelos:root> echo two >> /tmp/log
angelos:root> cat /tmp/log
one
two
```

A command that fails still prints its reason on the console. With `2>` the
reason goes into the file instead.

## Pipes

`left | right` connects descriptor 1 of the left command to descriptor 0 of the
right command. The commands are built-in stages of the shell, both in the same
process, so the stages run one after the other.

```text
angelos:root> ls /tmp | cat
filecheck
angelos:root> echo hello | cat > /tmp/out
angelos:root> cat /tmp/out
hello
```

Limits of this pipe:

- The buffer holds 64 bytes. When a stage writes more, the extra bytes wait in
  the same buffer after the cap and the engine counts them as spill. The writer
  never blocks, because a blocked writer and a reader in one process would
  deadlock.
- A reader sees end of file after the writer closed and the buffer is empty.
- No more than four stages, and every stage must be one of the shell commands.
- A real blocking pipe between two processes comes with process-to-process
  pipes; this one is between command contexts in one process.

## Errors

A failure prints the reason, not a number, and the shell continues.

```text
angelos:root> cat /tmp/missing
[vfs] error     cat /tmp/missing: file does not exist
angelos:root> mkdir /root/denied
[vfs] error     mkdir /root/denied: permission denied
```
