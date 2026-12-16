# Settings

The settings window is the one place a user changes the basic system settings
without editing a file. It opens with the shell command `settings` or with
**Ctrl+S** at the prompt. The window lists the pages on the left and shows the
chosen page on the right.

Everything the window shows comes from the running system. There is no control
that only looks real: each row either changes a stored value, runs a kernel
action, or reports a value it cannot change.

## Keys

| Key | What it does |
| --- | --- |
| Up / Down | move between the rows of the page |
| Left / Right | previous / next page |
| Enter | act on the selected row: pick the next value, or run the button |
| Escape | close the window |
| Ctrl+C | close the window |

There is no pointer driver in this tree yet, so the window is keyboard only. The
compositor cursor exists, but nothing routes it to the window.

The window owns the keyboard while it is open. The shell line is kept, and the
prompt is redrawn when the window closes.

## Pages

### Appearance

| Row | Value | What Enter does |
| --- | --- | --- |
| Wallpaper | `WALL.BMP (boot volume)` or `Solid background` | picks the next one |
| Card accent | `Light` or `Dark` | swaps the accent of the window cards |
| Terminal transparency | 0-80 %, step 10, wraps at the top | sets the terminal background opacity |

The transparency also has a preview on the page: the terminal background colour
at the exact opacity the terminal widget will use, with two sample lines on it.

The wallpaper list holds the wallpapers that exist. `WALL.BMP` on the boot
volume is the only image the kernel can read (`scripts/gen-wallpaper.py` builds
it). The second entry is the flat compositor background, which is what the
desktop shows when no image is loaded.

### Display

Read only.

| Row | Value |
| --- | --- |
| Resolution | the GOP width and height, e.g. `1280x800` |
| Colour depth | the GOP pixel format, e.g. `BGRx 32 bpp` |
| Mode source | `set by the firmware` |

The note under the rows says the mode comes from the GOP the firmware set before
handoff, and that AngelOS does not change it yet. There is no mode setting
because the kernel has no mode-set path: showing one would be a control that
does nothing.

### Network

| Row | Value |
| --- | --- |
| Link | `up` or `down`, from the e1000 driver |
| IPv4 address | address and prefix, from the net module |
| Gateway | the configured gateway |
| DNS | the configured resolver |
| DHCP lease | `dhcp, 65.0 s old`, or `no DHCP lease this boot, address from ...` |
| Renew lease | Enter runs one DHCP client pass |

The lease age counts from the moment this boot adopted a lease. A boot that
never ran the DHCP client has no lease, and the row says so instead of printing
an age taken from nothing.

### Account

| Row | Value |
| --- | --- |
| Signed-in user | the name in the shell account |
| Change password | Enter opens the password prompt the login code already has |

The button runs the same prompt `passwd` runs: the current password when the
account is not root, then the new password and its retype. The account name is
the shell identity, not the login record of the whole machine.

### About

| Row | Value |
| --- | --- |
| Version | `0.1.0`, from `kernel/src/main.rs` |
| Build date | `ANGEL_BUILD_DATE`, set by `scripts/build.sh` |
| Memory | usable memory, from the memory map |
| Disk | size of the largest block device the kernel found |
| Boot time | firmware entry to shell prompt, in milliseconds |

A build without `ANGEL_BUILD_DATE` shows `not recorded (build without
ANGEL_BUILD_DATE)` rather than a date that is not real.

## Where each value is stored

All stored settings live in one file on the AngelData partition:

```
/etc/settings.conf
```

It is plain `key=value` text, one key per line:

```text
wallpaper=boot
accent=dark
transparency=12
```

| Key | Values | Read by |
| --- | --- | --- |
| `wallpaper` | `boot`, `solid` | `wallpaper::boot::apply` |
| `accent` | `light`, `dark` | the settings window cards |
| `transparency` | 0-80 | `terminal::platform::init` and `apply_transparency` |

The file goes through the existing store: `vfs::write_file` and
`vfs::read_file`, the same file table that holds `/etc/network.conf` and the
home directories, so the values survive a reboot.

A missing file, an unknown key or a value this build cannot use keeps the
default for that key. The transparency is clamped to 0-80 % on every read and
every write.

The window refuses to open when the AngelData store is not available, because a
settings window that cannot keep a change would only pretend.

## How a change reaches the system

1. Enter changes the value in the model and returns the action.
2. The window writes the whole file back to the store.
3. The action is applied: the wallpaper is redrawn, the terminal grid is
   repainted at the new opacity.
4. The window repaints itself.

The terminal reads the same stored value at start, so the value the window wrote
is the value the next boot paints.

## Tests

`tests/settings.rs` compiles the model without a screen and checks:

- the page list and its order,
- every control: its page, its kind, and the stored key or kernel action behind
  it,
- the transparency clamp and its wrap,
- the persistence round trip through a store in memory,
- what the About page reports for a known state,
- what the Display and Network pages report for a known state,
- the cursor's row and page wrapping, and Enter on each kind of row.

`scripts/test.sh` runs it as the `settings host test` and fails when the number
of tests that ran is not the number the file declares.

## What is still missing

- A pointer path, so the window can also be used with a mouse.
- A real mode-set path. Display is read only until the kernel can change the GOP
  mode.
- A desktop shell to open the window without the terminal: today it comes from
  the shell prompt or Ctrl+S.
- An accent value that reaches other windows. The accent changes the settings
  cards; the terminal keeps its own amber accent.
- More wallpapers. The boot volume holds one image, and the loader reads an 8.3
  short name only.
- A reboot prompt. A wallpaper change is applied at once; nothing else waits for
  a restart.
- No screenshot yet: the window has not been seen on a real display or in QEMU.
