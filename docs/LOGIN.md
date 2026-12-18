# The AngelOS login

AngelOS asks who is there before it gives a shell. This page describes what the
user sees, how a password becomes a stored hash, where that hash lives, and what
is still weak. The code is in `kernel/src/login.rs` (prompt, policy, lockout),
`kernel/src/login_screen/` (the card and its rules), `kernel/src/crypto.rs`
(SHA-256, HMAC-SHA-256, PBKDF2), `kernel/src/users.rs` (account table) and
`kernel/src/store.rs` (on-disk format).

## What the user sees

**First boot.** A fresh image has no account table that holds a password, so the
boot ends with a one-time setup screen instead of a shell:

```
  AngelOS! first boot. No password is set for root.
  Set one now; the shell starts after the next login.
New password:
Retype new password:
  Password set for root.

angelos login:
```

**Every boot.** After the setup screen (first boot only) the login prompt asks
for the user name, then for the password:

```
angelos login: root
Password: ****
Welcome, root.
```

The password is masked: each typed character shows as one `*`, and Backspace
removes one character and erases one `*`. The real characters never reach the
screen. `su`, `sudo`, `fly`, `useradd`, `passwd` and the graphical card use the
same rule. A wrong password prints `Login incorrect.` and the prompt asks again.
An unknown user prints exactly the same line, so the screen does not tell a
stranger which accounts exist.

The setup screen is the first-boot choice from the two that were available: the
root account ships with **no password set**. The alternative, a documented
default password, was rejected because a default password is a password that
works on every machine that forgot to change it, and the tests would keep
working with it long after a real user would not.

**First-boot assistant.** After the first root login, and only while
`/etc/first-boot.done` is absent or does not contain `v1`, the text console asks
five questions: language and keyboard layout (`en`/US or `de`/DE), the daily
account name and masked password, the time zone (UTC, Europe/Berlin or a fixed
offset), whether to replace a static network file with DHCP, and the hostname.
Passwords are masked in both the text and graphical login paths. The assistant
saves the accounts and settings, locks the unchanged factory `angel` account
when another account is chosen, writes `/etc/hostname`, `/etc/settings.conf`,
`/etc/network.conf` and only then the completion marker. If a step fails, the
marker is not written and the assistant returns on the next boot. On the next
logins only the normal card or text prompt appears. The shell prompt shows the
saved hostname, the chosen layout and the signed-in account.

A real QEMU/OVMF first start and restart on `AngelData` is recorded in
[first-boot-assistant.log](images/latest/first-boot-assistant.log): the text
assistant, AngelData persistence, account and permission checks, DHCP, the
time zone and DE keyboard layout, the graphical login card, and the next boot
without the assistant.

## The login screen

When the machine has a working compositor and a framebuffer of at least
640x480, the boot draws a card instead of the prompt: 420 px wide, rounded
corners, a 2 px accent border, centred over a blurred and darkened copy of the
boot screen. The logo slot, the name `AngelOS`, the subtitle `version 0.1.0`,
the `user` and `password` fields with their underlines, the error line and the
footer `Enter to sign in` are drawn from one palette and one set of numbers in
`kernel/src/login_screen/mod.rs`.

- Tab moves between the two fields; Enter signs in from either one.
- The password is drawn as one `*` per character. The characters never reach
  the framebuffer.
- A wrong password clears the password field and shows `wrong user or password`
  under it. The line never says which part was wrong.
- Three wrong passwords close the account for 30 seconds; the error line counts
  the seconds down (`locked, 27 s`) and the fields ignore keys until it ends.
  Esc still leaves the card during a wait.
- After a correct password the card and the blurred background fade out over
  200 ms and the shell starts.

The text prompt is still there, and it is still the fallback. Without a
compositor, without a framebuffer, on a screen smaller than 640x480, or when the
first boot has no root password yet, `login_screen::paint::run` returns
`Outcome::Fallback` before it touches a pixel and `main` runs `login::run` as
before. Esc or Ctrl-C on the card leaves it the same way, so a screen that
cannot be drawn never holds the boot.

The login screen samples the desktop wallpaper at quarter resolution and runs
the same box filter as desktop glass, with a radius equivalent to 24 screen
pixels. It scales the result back up and dims it by 40%. This cached background
shows through the card's translucent tint and is reused while the fields
redraw. Without a wallpaper surface, login uses a flat monochrome background.

[Login screen with blurred wallpaper](images/latest/login-blur.png)

## The hash

| Part | Value |
| --- | --- |
| Key derivation | PBKDF2-HMAC-SHA256 (RFC 8018) with HMAC-SHA-256 (RFC 2104) |
| Iterations | 50 000 (`kernel/src/login.rs`, `PBKDF2_ITERATIONS`) |
| Salt | 8 bytes, one per account, stored next to the hash |
| Output | 32 bytes (one SHA-256 block) |
| Comparison | constant time over the whole 32 bytes |

One derivation costs about 50 ms on the development host at the kernel's
`opt-level = 1` (measured with `rustc -C opt-level=1`, 50 000 iterations,
`cargo check` toolchain 1.100.1). The same work inside QEMU with TCG is slower;
it was **not measured here**, and the boot test's fixed sleeps are set with
room for it. OWASP's current guidance for PBKDF2-HMAC-SHA256 is 600 000
iterations, so this number is deliberately twelve times smaller. That is a
documented trade-off, not a mistake: the login runs in the boot path on a
single-threaded kernel debug build, and a prompt that freezes for ten seconds on
a slow machine pushes users towards turning the prompt off. Raising the number
is one constant, and the host test would still pass.

The salt is not secret and does not have to be. It is derived from a per-account
counter mixed with SplitMix64 (`users::salt_bytes`), not from a hardware random
source, because AngelOS has no entropy pool yet. That gives every account a
different salt and nothing more; see the weak points below.

## Where the bytes live

There is no `/etc/shadow` file yet, and there is no `passwd`/`shadow` split. The
credential lives in the account table of the persistent store on the `AngelData`
partition:

| Sector | Content |
| --- | --- |
| 26 | `ANGELUSR` superblock: magic, version 2, record count, CRC32 of the records |
| 27 | backup copy of the same superblock |
| 28-29 | eight 128-byte account records |

One record (`store.rs`, `AccountRecord`) is laid out as:

```
0..16    name                80..88   salt (8 bytes)
16..20   uid                 88..120  PBKDF2-HMAC-SHA256 hash (32 bytes)
20..24   gid                 120      flags: bit 0 locked, bit 1 password set
24..60   home                121..128  reserved, zero
60..80   shell
```

Only the salt and the hash reach the disk. The plain password exists in the
kernel's line buffer for the length of one verification and is overwritten by
the next read; it is never written anywhere, never logged, and never copied into
the shell history.

The table is written with the same order as the rest of the store: records
first, superblock second, primary and backup, then flush. A torn write fails the
CRC32 and the next boot treats the table as missing, which means the setup screen
runs again instead of a login with a half-written credential.

The record version is **2**. A version 1 table from the prototype (64-bit FNV
tag) is refused: those tags cannot be converted without the password, so the
system falls back to the built-in accounts and asks for a new root password.

## The failure lockout

- Three wrong passwords in a row close the account for 30 seconds
  (`MAX_FAILURES`, `LOCKOUT_SECS`).
- While the account is closed, even the correct password is refused; otherwise
  the lockout would be a hint that the last guess was right.
- The boot prompt waits the remaining seconds before it reads again. `su` and
  `sudo` do not sleep: they refuse with the line they always used and return to
  the prompt, so a locked account cannot freeze the interactive shell. The
  console log says how long the lockout has left.
- Every refusal is logged on the console and in the serial log:
  `[login] failure   root wrong password (2/3)` and
  `[login] lockout   root after 3 wrong passwords, next try in 30 s`.
- Unknown user names have their own counter and their own lockout, so guessing
  account names is not cheaper than guessing passwords.
- A success, or `passwd` setting a new password, resets the counter.
- The counter lives in memory. A reboot clears it; see below.

## `su`, `sudo` and `passwd` use the same check

There is one `users::authenticate` path. The boot prompt, the card, `su`,
`sudo`/`fly` and the current-password question of `passwd` all call it, so they
share the salt, the iteration count, the constant-time comparison and the
lockout counter. `passwd` derives a new salt and a new hash and stores it; it
never stores the previous password, and an empty new password is refused.

The account commands on top of this check are in [the accounts page](USERS.md):
`useradd`, `userdel`, `passwd` and `users`. They live in
`kernel/src/users/useradmin.rs` and use the same masked editor as `su`: one `*`
per character and Backspace erases one mark.

## Tests

| Test | Covers |
| --- | --- |
| `tests/crypto.rs` (host, 16 tests) | SHA-256 against the NIST examples (empty, one block, two blocks, one million `a`, every streaming split), HMAC-SHA-256 against RFC 4231 cases 1, 2, 3, 6 and 7, PBKDF2-HMAC-SHA256 against RFC 7914 section 11 and the `password`/`salt` vectors at 1, 2 and 4096 iterations |
| `tests/login.rs` (host, 13 tests) | correct and wrong password, empty password refused, unknown user, the lockout counter and its expiry, the prompt never showing a password, the first-boot screen, and that the stored credential is a hash |
| `tests/login_screen.rs` (host, 23 tests) | the card at 1024x768 and at 800x600 (width, centring, radius, border, the stack from title to footer), the focus order, Enter from either field, star masking, the length cap, the error line for every refusal, the lockout line and its seconds, disabled fields, the fallback decision for each missing device, the veil that darkens the wallpaper by 40 %, the fade and the pulse |
| `tests/useradmin.rs` (host, 16 tests) | `useradd`, `userdel` and `passwd`: who may call them, the twice-asked masked password, duplicate and invalid names, root refused, an account with a session refused, the old password for your own account, and the `users` table |
| `users test` (in the kernel) | 27 checks, including an unknown user and the gate closing on the third failure |

Run the host tests directly:

```
rustc --edition 2021 --test tests/crypto.rs -o build/crypto_test && ./build/crypto_test
rustc --edition 2021 --test tests/login.rs  -o build/login_test  && ./build/login_test
rustc --edition 2021 --test tests/login_screen.rs -o build/login_screen_test && ./build/login_screen_test
```

`scripts/test.sh` runs the crypto, login, login_screen and useradmin host tests
with the rest of the host suite and fails the run when one of them fails or does
not run; it then boots the kernel and logs in with the test password from
`scripts/login-input.sh`.

## What is still weak

- **ASCII user names and card input.** `login::TerminalConsole::read_line`
  accepts ASCII 0x20..=0x7E for a user name and drops everything above, so a
  user name with German characters (an umlaut, `ß`) cannot be typed. The text
  prompt's password path uses `MaskedEditor`, which decodes UTF-8 and masks
  each code point; the graphical card still accepts ASCII keys only.
- **No entropy source.** The salt comes from a counter, not from a random
  number generator. It is unique per account, but an attacker who knows the
  counter range can build one dictionary of the likely values; a real random
  salt removes that. This is the largest gap.
- **50 000 iterations is below current guidance.** Twelve times cheaper than
  OWASP's 600 000 for PBKDF2-HMAC-SHA256, and PBKDF2 is not memory hard at all.
  GPU and ASIC attackers are not slowed by memory cost here.
- **Physical access wins.** `AngelData` is unencrypted and unsigned. Anyone who
  can write the partition can replace the hash, and anyone who can read it can
  attack it offline. There is no secure boot and no disk encryption.
- **The lockout is per boot.** The counter is not stored, so a reboot clears it
  and an attacker with console access can reboot between guesses. It slows a
  person typing, not a script with a reset button.
- **No password rules.** Only an empty password is refused. Length, a minimum
  length, a dictionary check and a reuse check do not exist.
- **No session record and no idle timeout.** There is no `lastlog`, no `w`-style
  list of sessions, no automatic lock after inactivity and no way to log out and
  return to the prompt; the shell runs until the machine is reset.
- **The card has no logo and its pulse cannot run during the check.** The brief
  asks for a 96x96 mark, and the tree carries no square asset to draw, so the
  slot stays empty and the card draws no emblem. The checking pulse is painted
  before the PBKDF2 check, not during it, because the check blocks the CPU for
  its whole run.
- **The console hint is a label.** `Ctrl+Alt+F2` is drawn at the bottom of the
  screen, but the byte input path has no modifier state, so the card lets Esc
  and Ctrl-C leave for the text prompt instead of pretending to switch VT.
- **Not tested on hardware.** Every test above was a host test or a QEMU run.
  The first real boot with a real keyboard is still to be done.
- **`su` and `sudo` keep their old behaviour otherwise.** `su` still does not
  ask the target account for a password when the caller is root, and `sudo`
  still asks for the caller's password, not the target's.
