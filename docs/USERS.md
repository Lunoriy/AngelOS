# Accounts on AngelOS

After first-start setup, an administrator can add accounts, change passwords and
remove accounts without editing a file by hand.
`useradd`, `userdel`, `passwd` and `users`. Password hashing, the login prompt
and the lockout are described in [the login](LOGIN.md); this page is the
management side.

The code is in `kernel/src/useradmin.rs` (who may do what, the questions, the
refusals), `kernel/src/users.rs` (the account table), `kernel/src/vfs.rs` (the
home directory and the default files) and `kernel/src/shell.rs` (the four
commands and the console they use).

## First-start account

The setup wizard creates the first administrator with a salted password hash and a
real `/home/<name>` directory. Writable installed systems do not have an `angel`
demo account. The `angel`/`angel` account exists only on read-only live media.

## The four commands

| Command | Who may run it | What it does |
| --- | --- | --- |
| `useradd <name>` | root only | Asks for a masked password twice, creates the account, its hash and `/home/<name>` with the default files |
| `userdel <name>` | root only | Removes the account and its home if the home is empty. Refuses root and refuses an account that has a session |
| `passwd [name]` | own password: the caller, after the old password. Another account: root only | Asks for the new password twice, masked |
| `users` | anybody | Lists name, uid, gid, home, shell, state and whether a password is set |

`passwd -l <name>`, `passwd -u <name>` and `passwd -s [name]` still lock, unlock
and show an account; only root may lock or unlock.

### Adding an account

```
# useradd ada
New password:
Retype new password:
[users] useradd   ada uid=1001 gid=1001 home=/home/ada shell=/bin/ush (password set)
[users] home-dir  /home/ada owner=1001:1001 mode=0o755 entries=1
```

Each typed password character is masked with one `*`, and Backspace erases one.
The password characters themselves never appear, so the password stays off the
glass. The account works at the login prompt as soon as the
command returns. A name is 1 to 15 characters of `a-z`, `0-9`, `_` and `-`, and
may not start with `-`, so it can never be read as an option.

Refusals are one line, and they say why:

```
# useradd ada
[users] useradd   an account with that name already exists
# useradd Bob
[users] useradd   invalid name: 1 to 15 characters, a-z, 0-9, '_' or '-', not starting with '-'
```

### Changing a password

```
ada@angelos:/home/ada$ passwd
Current password:
New password:
Retype new password:
[users] passwd    ada updated
```

The old password is checked with the same function as the login prompt, so it
uses the stored salt, the same iteration count and the same failure counter. A
wrong old password prints `the old password is wrong` and changes nothing.

```
# passwd ada
New password:
Retype new password:
[users] passwd    ada updated
```

That path needs root and does not ask for ada's old password: root is the account
that may set any password. root is also not asked for an old password when it
changes its own, for the same reason.

### Removing an account

```
# userdel ada
[users] userdel   ada uid=1001 removed
```

Three things are refused:

```
# userdel root
[users] userdel   refusing to remove root: it is the account that can add others
# userdel ada
[users] userdel   that account has a session; log it out first
# userdel ada            (from ada's own shell)
[users] userdel   permission denied: only root can add or remove accounts
```

"Has a session" means the shell is logged in as that account, or a running
process owns its uid. A finished process (a zombie) is not a session. The home
directory is removed only when it is empty; a home with files in it stays, so an
operator can look at what was there before deleting it by hand.

### Listing accounts

```
# users
ANGEL USER MANAGER  persistent account store; real VFS home directories
[users] account   root uid=0 gid=0 home=/root shell=/bin/angel state=root password=set
[users] account   ada uid=1001 gid=1001 home=/home/ada shell=/bin/ush state=user password=set
```

`state` is `root`, `locked` or `user`; `password` is `set` or `not set`. An
account with no password can never log in (`login` refuses it before it compares
anything), which is how a new account starts when the password prompt is
cancelled.

## The home directory and the default files

`/home/<name>` is a real directory in the persistent tree, owned by the new
account, mode `0o755`. Its default files come from `/etc/skel`: every regular
file in that directory is copied into the new home and given to the new account.
A tree without `/etc/skel` gives an empty home. The first boot installs one file,
`/etc/skel/welcome.txt`, so a fresh machine has a default set; an operator
changes it by editing `/etc/skel`, and nothing rewrites an existing file.

Directories inside `/etc/skel` are skipped in this slice: a home is one level
deep.

## Where the passwords live

The storage format is the one from [the login](LOGIN.md) and it did not change:
one 128-byte record per account in the `ANGELUSR` table, salt and
PBKDF2-HMAC-SHA256 hash, never the password.

```
0..16    name                80..88   salt (8 bytes)
16..20   uid                 88..120  PBKDF2-HMAC-SHA256 hash (32 bytes)
20..24   gid                 120      flags: bit 0 locked, bit 1 password set
24..60   home                121..128  reserved, zero
60..80   shell
```

`useradd` derives the hash from a fresh salt, `passwd` derives a new salt and a
new hash, and `userdel` removes the record. Every change is committed to
`AngelData` before the command returns, so the account survives a reboot.

## Tests

`tests/useradmin.rs` is a host test: it compiles `useradmin.rs`, `login.rs` and
`crypto.rs` into a normal binary and drives the commands with a scripted console
and a fake account table. Sixteen tests cover:

| Test | Covers |
| --- | --- |
| `useradd_creates_the_account_with_the_typed_password` | the account, the uid, the home, both reads masked, the password verifies, the password never reaches the screen |
| `useradd_refuses_a_duplicate_name` | a duplicate adds nothing and asks for no password |
| `useradd_refuses_an_invalid_name` | empty, upper case, punctuation, a space, a leading `-`, too long |
| `useradd_refuses_a_mismatch_and_gives_up` | three tries, then a refusal and no account |
| `useradd_refuses_an_empty_password` | an empty password is never stored |
| `useradd_requires_root` | a non-root caller is refused with "only root" and is not asked for a password |
| `userdel_removes_the_account` | the record is gone, the line reports the uid |
| `userdel_refuses_root_even_from_the_root_session` | root cannot be removed, and the answer is not "has a session" |
| `userdel_refuses_an_account_with_a_session` | the account stays |
| `userdel_requires_root` | a non-root caller is refused |
| `userdel_refuses_an_unknown_account` | "no such account" |
| `passwd_on_your_own_account_needs_the_old_password` | a wrong old password changes nothing; the right one changes everything; all three reads are masked |
| `passwd_on_another_account_needs_root` | a non-root caller is refused, root succeeds without the old password |
| `passwd_refuses_a_mismatch_and_keeps_the_old_password` | three tries, then the old password still works |
| `users_lists_name_id_home_and_whether_a_password_is_set` | the table lines |
| `the_name_rule_is_what_the_record_can_hold` | the name rule |

```
rustc -O --edition 2021 --test tests/useradmin.rs -o build/useradmin_test && ./build/useradmin_test
rustc -O --edition 2021 --test tests/login.rs     -o build/login_test     && ./build/login_test
```

The QEMU suites `scripts/test.sh` and `scripts/test-persistence.sh` now type the
two password lines that `useradd` asks for; they still check that adding,
changing and removing an account survive real reboots.

## What is still missing

- **No groups.** Every account is its own group (`gid` equals `uid`), there is no
  `groupadd`, no membership list and no file that would hold one. A shared
  directory for several people is not expressible except through a world mode.
- **No quotas.** A home is limited only by `MAX_NODES` (64 directories) and the
  file table of the store. There is no per-account byte count, no warning, no
  refusal when a home grows, and `users` cannot show usage.
- **Eight accounts at most** (`MAX_USERS`), and the table is fixed in size.
- **No password rules.** Only an empty password is refused: no minimum length,
  no dictionary check, no reuse check, and a password is not aged out.
- **No `chage`, no expiry, no forced first change.** Nothing makes a new account
  pick its own password, and nothing expires an unused one.
- **No rename.** `usermod` does not exist; changing a name means a new account.
- **No `sudo` policy file.** `fly`/`sudo` allow any account to become root with
  its own password. There is no `/etc/sudoers` and no per-command list.
- **No session logout.** The shell runs until the machine resets, so "has a
  session" can only be answered for the shell and for running processes.
- **`userdel` keeps a non-empty home on purpose.** Turn it into a flag
  (`userdel -r`) before anybody expects the other behaviour.
- **The demo account is still there.** `angel` ships with the password `angel`
  for the account tests; it must be removed or locked before anybody else runs
  this build.
