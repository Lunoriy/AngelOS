# Users and login

AngelOS does not drop you at a root prompt on a fresh image. The boot ends at `angelos login:` or at the graphical login card, and the kernel shell starts only after one login succeeds. A fresh image has no password for root, so the first boot runs a one-time setup screen that asks for a new password twice before the login prompt appears. No default root password ships.

The full narrative, including security discussion, is in [The AngelOS login](../LOGIN.md). The code is in `kernel/src/users.rs`, `kernel/src/users/useradmin.rs` (accounts and management), `kernel/src/login.rs` (prompt, policy, lockout), `kernel/src/login_screen/` (the graphical card), `kernel/src/crypto.rs` (SHA-256, HMAC-SHA-256, PBKDF2) and `kernel/src/store.rs` (the on-disk table).

## What you see

The first boot:

```text
  AngelOS! first boot. No password is set for root.
  Set one now; the shell starts after the next login.
New password:
Retype new password:
  Password set for root.

angelos login:
```

Later boots go to `angelos login:` or to the graphical card when a compositor and a framebuffer of at least 640x480 are present. The card draws the `AngelOS` title, user and password fields, an error line and the footer over a blurred and darkened copy of the boot screen. Tab moves between the fields and Enter signs in. The password is drawn as one `*` per character. A wrong password and an unknown user name both show the same message and never reveal which accounts exist. The text prompt is the fallback when the card cannot be drawn.

## Accounts

Accounts live in the `ANGELUSR` table on the legacy `AngelData` store, format version 2. The table holds at most 8 accounts. A record carries the name (up to 16 bytes), uid, gid, home directory, shell, an 8-byte salt, a 32-byte hash and two flag bits: locked, and password set. Root is uid 0 with home `/root`; normal accounts get uid 1000 and up with `/home/<name>`. The table lives at sectors 26 to 29 of the partition, with a primary and backup superblock and a CRC32. Version 1 records from the prototype are refused, not converted.

`useradd <name>` asks for the password twice, creates the account and commits it, so it can log in at once. `userdel <name>` removes the account and its home when the home is empty; it refuses root and an account with a session. `passwd` changes your own password after the current one; root may set another account's password. `users` lists the accounts and has a self-test.

## Password hashing

| Part | Value |
| --- | --- |
| KDF | PBKDF2-HMAC-SHA256 (RFC 8018, HMAC-SHA-256 per RFC 2104) |
| Iterations | 50 000 |
| Salt | 8 bytes per account, stored beside the hash |
| Output | 32 bytes |
| Comparison | constant time over all 32 bytes |

The salt comes from a per-account counter mixed with SplitMix64, not from a hardware random source, because AngelOS has no entropy pool yet. Derivation takes about 50 ms on the development host at the kernel's `opt-level = 1`; it is slower under QEMU with TCG and was not measured there. There is no `/etc/shadow` and no passwd/shadow split. The plain password exists in the kernel's line buffer for one verification and is overwritten by the next read.

## Lockout

Three wrong passwords close that account for 30 seconds. While locked, the correct password is refused too. The boot prompt waits out the remaining seconds before reading again. Every refusal and every lockout is printed on the console and serial log, for example `[login] failure   root wrong password (2/3)` and `[login] lockout   root after 3 wrong passwords, next try in 30 s`. Unknown user names have their own counter, so guessing names costs the same as guessing passwords.

A successful login or a `passwd` change resets the counter. The counter is in memory only: a reboot clears it. `su`, `sudo`/`fly` and the current-password check in `passwd` share the same `users::authenticate` path and the same lockout counter. The masked prompt shows one `*` per character and Backspace erases one.

## Commands

`useradd`, `userdel`, `su`, `fly`, `sudo` and `passwd` are in the kernel shell. `useradd` and `userdel` require root; `su` asks for the target account's password unless the caller is root; `sudo` and `fly` ask for the caller's password and run one command as root. `fly` is the primary name and `sudo` is a compatibility alias.

| Command | Effect |
| --- | --- |
| `useradd <name>` | Create an account, asking for the password twice |
| `userdel <name>` | Delete an account and an empty home; root itself is refused |
| `passwd` | Change your own password after asking for the current one |
| `passwd <name>` | Set another account's new password (root) |
| `passwd -l [name]` | Lock an account |
| `passwd -u [name]` | Unlock an account |
| `passwd -s [name]` | Show the account's status |
| `su [user]` | Switch the shell identity to that account (root by default) |
| `fly <command> [args...]` / `sudo ...` | Authenticate the caller and run one command as root |

The `users` command prints the account list. The `run` command handles ring-3 user programs, not accounts. `whoami` and `id` print the current identity; `home` changes to your home directory. See [Accounts](../USERS.md) for examples.

## Tests and weak points

`tests/crypto.rs` checks SHA-256, HMAC-SHA-256 and PBKDF2 against NIST, RFC 4231 and RFC 7914 vectors. `tests/login.rs` checks the prompt, wrong passwords, empty-password refusal, unknown users, the lockout and that the stored credential is a hash. `tests/login_screen.rs` checks the card layout, focus, masking, lockout line and fallback rules. `tests/useradmin.rs` checks `useradd`, `userdel` and `passwd`; an in-kernel `users test` checks the account table and the gate. `scripts/test.sh` runs the host tests, then boots and logs in with the test password from `scripts/login-input.sh`.

What is still weak, in the words of [LOGIN.md](../LOGIN.md):

- No entropy source. The salt is derived from a counter, not a random number generator.
- 50 000 iterations is below current guidance for PBKDF2-HMAC-SHA256, and PBKDF2 is not memory-hard.
- `AngelData` is unencrypted and unsigned. Anyone who can write it can replace the hash, and anyone who can read it can attack it offline. There is no Secure Boot and no disk encryption.
- The lockout is per boot and the counter is in memory.
- User names are ASCII only at the text prompt and the graphical card accepts ASCII keys only.
- There are no password rules beyond refusing an empty password, no session records, no idle timeout and no logout.
- Everything above was tested on the host or under QEMU. No physical machine has run the login path with a real keyboard.
