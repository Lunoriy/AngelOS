# Packages

AngelOS can install, list and remove extra programs without rebuilding the
kernel. The package manager lives in `kernel/src/pkg.rs` and the shell glue in
`kernel/src/pkg_shell.rs`. The format is plain: a directory with a manifest
and the program files, packed as a ustar tar, with a `.sha256` file next to it.

This is a local package manager for the persistent VFS store on the `AngelData`
partition. It has no network client and no signature check yet.

## Paths

| Path | Purpose |
| --- | --- |
| `/system/packages/index` | the index file: name, version, sha256, size per package |
| `/system/packages/<name>-<version>.tar` | the package archive |
| `/system/packages/<name>-<version>.tar.sha256` | checksum next to the archive |
| `/system/packages/<name>/<version>/manifest` | installed metadata, one directory per installed package |
| `/usr/pkgs/<name>/<version>/` | installed program files and manifest |
| `/usr/pkgs` | the program search path root |

`/system/packages`, `/usr` and `/usr/pkgs` are created at boot as VFS
directories on the `AngelData` store. Packages are installed with the same VFS
files, so `ls`, `cat` and the system limits apply to them too.

## Index format

`/system/packages/index` is text. Blank lines and lines whose first non-space
character is `#` are skipped. Every other line has exactly four fields
separated by spaces or tabs:

```text
# name version sha256 size
hello 1.0.0 c8591e5e6780c5e6fd46e71be9ed57da04c1eaae6d13dea90333e59cdbcbddda 3584
id 1.0.0 0f2a8e1c73b1c4a71d3560e4f4e6b4bb8c20ed3f4c0b1e1a4d5c2f91a4b5c6d7 3584
```

- `name`: lowercase identifier `[a-z0-9][a-z0-9._-]*`, at most 32 characters.
- `version`: token with letters, digits, `.`, `_`, `+`, `-`, at most 32
  characters. Dotted numeric versions compare as numbers, so `1.10.0` is newer
  than `1.2.0`.
- `sha256`: exactly 64 lowercase hex digits of the whole archive.
- `size`: decimal size of the archive in bytes.

A bad line, a duplicate `name version` pair or a malformed field rejects the
whole index. The error names the line number and the field.

## Archive format

`<name>-<version>.tar` is a plain ustar archive. It contains regular files at
the archive root and optionally directory entries, which are skipped:

```text
manifest
hello
```

The manifest is required and uses `key=value` lines with `#` comments:

```text
# AngelOS package manifest
name=hello
version=1.0.0
depends=
files=hello
```

| Key | Required | Meaning |
| --- | --- | --- |
| `name` | yes | package name, must match the index row |
| `version` | yes | package version, must match the index row |
| `depends` | no | comma-separated package names that must already be installed |
| `files` | yes | comma-separated program files, relative paths, at least one |

File paths must stay inside the package: no absolute path, no `..`, no empty
component, no backslash. The manifest must not list itself. Unknown keys,
duplicate fields, links, devices and unknown tar entry types are refused.

The `.sha256` sidecar holds the archive digest as its first word, the same
shape `sha256sum` writes:

```text
c8591e5e6780c5e6fd46e71be9ed57da04c1eaae6d13dea90333e59cdbcbddda  hello-1.0.0.tar
```

Because the archive is stored in the VFS file table, the archive and every
installed file must fit **4096 bytes**. The VFS also has a fixed ceiling of 16
files and 64 directory nodes in this slice. The example package programs are
therefore tiny single-segment ELFs linked with `user/pkg.ld`, stripped of
section headers, so each archive is 3584 bytes.

## Commands

Only root may install and remove. A normal account gets:

```text
[pkg] error      permission denied: 'pkg install' requires root (try fly pkg install)
```

| Command | Effect |
| --- | --- |
| `pkg list` | installed packages: name and version for every installed version |
| `pkg available` | packages offered by `/system/packages/index`, with size and sha256 |
| `pkg install <name>` | install the newest index version of the package |
| `pkg install <name> <version>` | install one explicit index version |
| `pkg remove <name>` | remove every installed version of the package |
| `pkg info <name>` | index rows and installed versions, dependencies and files |

After `pkg install hello`:

```text
[pkg] install    hello 1.0.0 | files: hello | installed in /usr/pkgs/hello/1.0.0
[pkg] path       /usr/pkgs/hello/1.0.0 added to the program search path (run 'hello')
```

The next `hello` line at the shell prompt reads
`/usr/pkgs/hello/1.0.0/hello`, validates it with the same ELF loader as the
embedded images, and starts it in ring 3. No reboot is needed. If two installed
versions provide the same command, the newest version wins. Built-in shell
commands keep priority over package programs.

## Install rules

`pkg install` refuses before writing anything when:

- the caller is not root;
- `/system/packages/index` is missing or invalid;
- the package or requested version is not in the index;
- the `.sha256` sidecar is missing, invalid, or disagrees with the index;
- the archive size differs from the index `size`;
- the archive sha256 differs from the index `sha256`.

The last two messages say what the expected and actual values are. A mismatch
means the archive was changed or corrupted, and the install is refused.

After the archive passes the index check, the manifest and tar entries are
validated and direct `depends` entries are checked against installed packages.
The files are written to `/usr/pkgs/.staging-<name>-<version>/`, re-read from
the volume, and each file sha256 is compared with the digest of the unpacked
bytes. Only then is the staging directory renamed to
`/usr/pkgs/<name>/<version>/` and the metadata manifest written under
`/system/packages/<name>/<version>/manifest`.

If a write, verification or rename fails, the staging tree and every directory
created for that install are removed. A failed install leaves nothing
half-written and an already installed package untouched. The archive stays in
`/system/packages`, so it can be installed again later.

`pkg remove <name>` reads every installed manifest first. If another installed
package lists `<name>` in `depends`, removal is refused with the dependent
package name and version. Removal deletes the installed version directories
and their metadata directories; the archive in `/system/packages` is kept.

## Build example packages

```bash
bash scripts/build-packages.sh
# or
make packages
```

Output in `build/packages`:

| File | Purpose |
| --- | --- |
| `index` | index for the three example packages |
| `hello-1.0.0.tar`, `.sha256`, `hello/` | `hello` package: prints `Hello AngelOS! from Ring 3` |
| `id-1.0.0.tar`, `.sha256`, `id/` | `id` package: prints UID, GID and ring 3 |
| `broken-1.0.0.tar`, `.sha256`, `broken/` | deliberately corrupted archive with the good digest in the index |

`broken` changes one byte of its archive after the checksum is written. The
index and sidecar still carry the original digest, so `pkg install broken` must
be refused with a sha256 mismatch. `scripts/build.sh` runs the package build
after `scripts/build-user.sh`.

The build script uses `gcc`, `strip` and `objcopy --strip-section-headers` (with
a small Python fallback for the ELF section header table).

## Host tests

```bash
bash scripts/test-packages.sh
# or
make test-packages
```

The script builds `build/packages` and compiles `tests/packages.rs` with
`rustc --edition 2021 --test`. The tests use an in-memory fake volume for:

- index parsing: comments, blank lines, bad lines, duplicate entries;
- manifest parsing: required fields, dependencies, unsafe file paths;
- SHA-256 against standard vectors and a real ustar archive;
- tar parsing: good archive, bad checksum, path traversal, unsupported type,
  truncation;
- install into a fake volume, file contents and metadata;
- refusing a wrong sha256, a wrong sidecar, a size mismatch, a missing index
  entry and a missing index;
- atomic failure in the middle of unpacking, with no staging files left and an
  existing package untouched;
- remove with a dependent package refused, then remove after the dependent is
  gone;
- two installed versions: both listed, newest selected by the search path,
  both removed by `pkg remove`;
- the root check for install and remove;
- the program search path and `pkg info`;
- the full workflow over the real `build/packages` files when
  `ANGEL_PACKAGE_DIR` is set: install `hello`, find its ELF path and check
  the ELF magic, remove it, install `id`, and refuse `broken`.

## Not there yet

- **No network download.** Packages must already be on the volume in
  `/system/packages`. There is no fetch, mirror or HTTP client in `pkg`.
- **No signatures.** Integrity is a sha256 from the index, and the index is
  local and unauthenticated. There is no signing key, trust store or signature
  check yet.
- **No dependency solving.** Install checks only that direct `depends` names
  are installed. There are no version constraints, no automatic dependency
  install, no cycles check beyond the direct list, and no conflict resolution.
- **No crash-consistent package transaction.** A failed install in the running
  system is rolled back cleanly, but power loss between staging and commit is
  not journaled; a stale `.staging-*` directory may remain and is cleaned by the
  next install of that name and version.
- **Fixed VFS limits.** 16 files, 64 directory nodes and 4096 bytes per file
  are still the store limits. Only a small number of small packages fit on a
  volume in this slice. Larger programs need a larger file store or AngelFS.
- **No in-place upgrade.** An installed version must be removed before it can
  be installed again. `pkg remove <name>` removes all installed versions of
  that name.
- **No package scripts or services.** Packages carry program files and a
  manifest only. There is no pre-install/post-install hook, no daemon
  registration and no file ownership database beyond the manifest.
- **No boot integration for build output.** `scripts/make-image.sh` does not
  copy `build/packages` into `/system/packages` on a disk image. The package
  path is tested on the host fake volume and over the real build artifacts;
  a prepared AngelData volume is needed to exercise it in QEMU.
- **Regular files only.** Symlinks, devices, setuid bits and sub-package
  extraction rules are not supported.
