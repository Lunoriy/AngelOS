# VFS

Read from commit `e091c09`. Line numbers refer to that tree.

`kernel/src/vfs.rs` is the path, node and permission layer. It keeps one
directory tree in RAM and writes a full snapshot to the AngelData partition
after every successful mutation.

> **Current update (AngelFS format version 2):** the VFS now accepts 1024 nodes,
> 620 files and 256 KiB per file. Files below a mounted AngelFS volume keep only
> name, owner, mode and size in the mirror; their content stays on the volume and
> is read block-wise (`vfs::read_at` -> `fs_mount::read_at` -> `Volume::read_at`).
> The legacy `ANGELFIL` table still persists at most 16 unmounted files of 4096
> bytes each and reports a warning otherwise. The filesystem layout is in
> `docs/ANGELFS.md`. The shell and the kernel use the same tree, so
`/root` and `/home/<user>` are real directories with owner and mode, not display
strings. The on-disk side is [AngelFS](angelfs.md); this page is the tree.

## Node model

Two structures carry everything:

| Type | Line | Role |
| --- | --- | --- |
| `Node` | `kernel/src/vfs.rs:59` | live node: name, parent index, children, owner, mode, content |
| `Entry` | `kernel/src/vfs.rs:34` | copy handed to callers: ino, parent ino, name, uid, gid, mode, child count, size, type |

A `Node` has no timestamps, no link count and no separate inode table. Its
index in the `nodes` vector is its inode number. The tree is one
`SpinLock<State>` (`kernel/src/vfs.rs:85`) that holds the node vector and the
current working directory index.

Invariants:

- Node 0 is `/`. Its parent is itself and its name is `/`.
- A live node is reachable from node 0 by walking `children`. Removal only
  clears `alive` and drops the index from the parent's child list.
- `nodes.len()` never shrinks. A removed node still occupies its slot and its
  inode number is never reused during a boot.
- `nodes.len()` is capped at `MAX_NODES` = 64 (`kernel/src/vfs.rs:22`), and the
  cap counts dead nodes too. Creating and deleting 64 times in one boot
  exhausts the table.
- Every directory has a parent index below its own index, because
  `push_node` (`kernel/src/vfs.rs:178`) appends.
- Path length is capped at `PATH_MAX` = 160 and one name at `NAME_MAX` = 32
  (`kernel/src/vfs.rs:20`).

## Path resolution

`resolve_in` (`kernel/src/vfs.rs:105`) turns a path into a node index:

1. A path that starts with `/` starts at node 0; anything else starts at the
   current working directory.
2. An empty path returns the start node.
3. Split on `/`. Empty components and `.` are skipped. `..` moves to the
   parent index, which for node 0 is node 0.
4. Any other component is matched against the live children by name.
5. A missing component, a dead node, or a non-directory in the middle returns
   `None`.

There is no symlink, no mount point and no case folding beyond byte equality.

`split_parent` (`kernel/src/vfs.rs:144`) is the reverse for creation and
removal: it trims trailing slashes, rejects a path that names the root, splits
at the last `/`, and validates the final component with `valid_component`
(`kernel/src/vfs.rs:136`). A component is valid when it is 1 to 32 bytes, not
`.` or `..`, and contains no `/` or NUL. That is why `mkdir /tmp/` fails while
`cd /tmp/` works: `cd` only resolves, `mkdir` splits.

## Permissions

`permitted` (`kernel/src/vfs.rs:91`) is the whole model:

- uid 0 is allowed everything, including execute on a directory it does not own.
- Otherwise the owner bits apply when `uid == node.uid`, the group bits when
  `gid == node.gid`, and the other bits otherwise. All requested bits must be
  present.

What each operation asks for:

| Operation | Node | Bits |
| --- | --- | --- |
| `list` | the directory | read + execute |
| `chdir` | the target directory | execute |
| `mkdir` | the parent | write + execute |
| `rmdir` | the parent | write + execute |
| `create_file` | the parent | write + execute |
| `write_file` | the file itself | write |
| `read_file` | the file itself | read |
| `unlink` | the parent | write + execute |

There is no sticky bit, no setuid, no ACL and no ownership change call. The
sticky-bit behaviour of `/tmp` is therefore absent: any user who can write a
directory can unlink any file in it that they can see.

## Operations

| Call | Line | Notes |
| --- | --- | --- |
| `stat` | `kernel/src/vfs.rs:561` | no permission check, no path normalisation |
| `list` | `kernel/src/vfs.rs:567` | sorted by name, live children only |
| `mkdir` | `kernel/src/vfs.rs:583` | mode is always `0755`, ignoring the caller |
| `rmdir` | `kernel/src/vfs.rs:595` | refuses non-empty, root, and any directory on the cwd chain |
| `create_file` | `kernel/src/vfs.rs:606` | mode is always `0644`, content up to 256 KiB (`vfs::FILE_CONTENT_MAX`) |
| `write_file` | `kernel/src/vfs.rs:638` | replaces the whole content, no offset and no append |
| `read_file` | `kernel/src/vfs.rs:664` | returns a copy of the content |
| `unlink` | `kernel/src/vfs.rs:676` | files only, permission checked on the parent |
| `chdir` | `kernel/src/vfs.rs:699` | updates the shared cwd |
| `cwd_into` | `kernel/src/vfs.rs:716` | writes the canonical path into a caller buffer |
| `create_home` | `kernel/src/vfs.rs:750` | `/home/<name>`, owner forced to the account |
| `remove_home` | `kernel/src/vfs.rs:771` | removes an empty home, leaves a non-empty one |

Missing on purpose: `rename`, `link`, `chmod`, `chown`, `truncate`, `open`,
`close`, `readdir` with a cursor, and any file descriptor. Errors are
`&'static str` values, not an enum (`kernel/src/vfs.rs:583`). The strings are
the messages the shell prints, for example `permission denied`,
`directory is not empty` and `name already exists`.

`rmdir` has one extra rule (`kernel/src/vfs.rs:272`): it walks the parent chain
from the current working directory and refuses to remove a directory that
contains it. Removing `/tmp/vfs-selftest` while the cwd is inside it fails with
`directory contains the current working directory`.

## Persistence

- `persist` (`kernel/src/vfs.rs:430`) writes every live directory: for each
  live directory node it builds the canonical path with `path_of`
  (`kernel/src/vfs.rs:363`) and hands a `Record` list to `store::save`.
- `persist_files` (`kernel/src/vfs.rs:439`) does the same for files, with
  content, through `store::save_files`.
- Both are called from inside the mutating call, after the tree changed and the
  lock was released. The result is discarded (`let _ = persist()`), so a failed
  commit does not fail the call. The shell prints a warning instead:
  `store_warning` at `kernel/src/shell.rs:948`.
- Without an `AngelData` partition the tree stays in RAM and `vfs info` says
  `memory-only: <reason>`.

At boot, `vfs::init` (`kernel/src/vfs.rs:446`) does this:

1. Create node 0 for `/`.
2. Load `ANGELDIR`, sort the records by the number of `/` in the path so
   parents come first, and restore each one (`kernel/src/vfs.rs:317`).
3. Load `ANGELFIL` and restore each file (`kernel/src/vfs.rs:334`).
4. Ensure `/root`, `/home`, `/home/angel`, `/tmp`, `/etc`, `/bin`, `/dev`
   (`ensure_dir`, `kernel/src/vfs.rs:305`).
5. Set the cwd to `/root`.
6. Persist both tables again, unconditionally, when the store is available.

Step 6 means every boot rewrites the directory and file tables, even when
nothing changed. It also means a table that failed to load is overwritten by
the default tree on the first boot after the damage.

`init` returns false only when a default directory could not be created, or
when records were loaded but none of them restored. `main.rs` prints
`root/owner/mode checks: PASS` or `FAIL` from that value
(`kernel/src/main.rs:660`).

## Inode numbers

`ino` is `index as u64` (`kernel/src/vfs.rs:160`), and `parent` is the parent
index. `vfs inodes` prints the live table. Numbers are stable only for one boot
and are not stored on disk; persistence is path based. A restored tree assigns
new indices in restore order, so inode numbers change across boots even when the
paths are identical.

## Self-test coverage

`vfs::self_test` (`kernel/src/vfs.rs:780`) runs 40 checks and returns
`(checks, failures)`. The shell prints them as
`[vfs] self-test 40 checks, 0 failures: PASS` (`kernel/src/shell.rs:1118`).

| Area | Checks | What is proven |
| --- | --- | --- |
| base tree | 4 | `/` is a directory, `/home/angel` uid 1000, `/root` 0700, `/tmp` 0777 |
| create and duplicate | 3 | `mkdir` succeeds, a second create fails, a nested create succeeds |
| resolution | 2 | `..` from a child, `list` returns only the live child |
| permission denial | 4 | uid 1000 cannot `chdir` or create in `/root`, root cannot rmdir `/` or a non-empty `/tmp/vfs-selftest` |
| ownership | 6 | owner creates and removes, a foreign uid cannot create inside, non-empty remove fails |
| cleanup of the ownership probe | 2 | child and parent are removed in order |
| home directories | 4 | `create_home` sets the owner, `remove_home` removes it, the path stats as `None` |
| missing and bad paths | 3 | a missing path stats as `None`, an empty path and `/tmp/` are rejected |
| file operations | 11 | create, duplicate, size, read, replace, list, unlink, stat |
| file permission | 1 | owner writes and unlinks, a foreign uid is denied |

The test mutates the live tree (it creates `/tmp/vfs-selftest`,
`/tmp/vfs-owned`, `/tmp/vfs-filetest`, `/home/vfsprobe` and two files) and
removes all of them again. `vfsprobe` and the files are also written to disk by
`create_home` and `create_file`, so a test run leaves no nodes but does rewrite
the persistent tables.

## Shell commands

`vfs` with no argument prints the tree. The subcommands are `info`, `test`,
`format`, `inodes`, `ls`, `mkdir`, `rmdir`, `write`, `cat`, `rm`, `cd`, `pwd`
(`kernel/src/shell.rs:1090`, usage string at `kernel/src/shell.rs:1156`).
`ls`, `mkdir`, `rmdir`, `write`, `cat`, `rm`, `cd` and `pwd` also exist as
top-level commands and call the same handlers (`kernel/src/shell.rs:944`).
Every handler passes the shell account's uid and gid, so `su` changes what the
filesystem lets the shell do.

## Limits

- 1024 nodes per boot, dead nodes included; 620 files; 256 KiB per file (`vfs::FILE_CONTENT_MAX`, matching AngelFS version 2); 32 bytes per name; 160 bytes per path. Unmounted files still persist only through the legacy store's 16 slots of 4096 bytes each, with a warning when they do not fit.
- One lock for the whole tree. Every mutation takes it, and `persist` runs after
  the lock is released but still synchronously, so a `mkdir` costs a 12 KiB
  rewrite before the prompt returns.
- No rename, no timestamps, no links, no chmod or chown, no truncate, no append.
- No file descriptor table. Ring 3 cannot open, read or write files; `read` and
  `write` syscalls are stdio only. Only the kernel shell touches this tree.
- Permissions are checked against the arguments, not against a credential held
  by the caller. The uid and gid are passed in by the shell or the syscall
  layer; there is no per-thread identity in the VFS.
- uid 0 bypasses every check, including execute on a directory, so the root path
  is never exercised for the owner bits.
- A directory and a file with the same name cannot coexist, because both look
  the same way to the child match.

## See also

- [AngelFS](angelfs.md)
- [Storage](storage.md)
- [Syscalls](syscalls.md)
- [Security](security.md)
- [Process](process.md)
- [Userland](userland.md)
- [Test guide](../guides/test.md)
- [Documentation index](../README.md)
