# Packages

The package manager is not in `main`. It lives on the unmerged branch `origin/feat/pkg-net` in `kernel/src/pkg.rs`, `pkg_net.rs`, `pkg_sig.rs` and `pkg_shell.rs`, with the full description in that branch's `docs/PACKAGES.md`, host tests in `tests/packages.rs` and `tests/pkg_net.rs`, and `scripts/build-packages.sh` / `scripts/test-packages.sh`. This page describes what that branch does. Do not expect `pkg` at a prompt built from `main`.

The format is deliberately plain. A package is a directory with a manifest and program files, packed as a ustar tar, with a `.sha256` sidecar next to it. Packages can be installed from the local store on `AngelData` or from one HTTP/HTTPS mirror. Local stays first: a machine with no network still installs from files on disk.

## Paths

| Path | Purpose |
| --- | --- |
| `/etc/pkg.conf` | One `mirror=...` line; if absent, local only |
| `/system/packages/index` | Index rows: name, version, sha256, size |
| `/system/packages/<name>-<version>.tar` | Package archive |
| `/system/packages/<name>-<version>.tar.sha256` | Checksum next to the archive |
| `/system/packages/<name>/<version>/manifest` | Installed metadata |
| `/usr/pkgs/<name>/<version>/` | Installed program files and manifest |
| `/usr/pkgs` | Program search path root |

`/system/packages`, `/usr` and `/usr/pkgs` are created at boot as VFS directories on the `AngelData` store. Packages use the VFS file table, so `ls`, `cat` and the VFS limits apply to them too.

## Index format

`/system/packages/index` is text. Blank lines and lines starting with `#` are skipped. Every other line has exactly four fields separated by spaces or tabs:

```text
# name version sha256 size
hello 1.0.0 c8591e5e6780c5e6fd46e71be9ed57da04c1eaae6d13dea90333e59cdbcbddda 3584
```

- `name`: lowercase `[a-z0-9][a-z0-9._-]*`, at most 32 characters.
- `version`: letters, digits, `.`, `_`, `+`, `-`, at most 32 characters. Dotted numeric parts compare as numbers, so `1.10.0` is newer than `1.2.0`.
- `sha256`: exactly 64 lowercase hex digits of the archive.
- `size`: decimal archive size in bytes.

One bad line, a duplicate name and version pair, or a malformed field rejects the whole index. The error names the line number and the field.

## Archive format

`<name>-<version>.tar` is a plain ustar archive with regular files at the root and optional directory entries, which are skipped. A manifest is required:

```text
# AngelOS package manifest
name=hello
version=1.0.0
depends=
files=hello
```

The manifest uses `key=value` lines with `#` comments. `name` and `version` must match the index row. `files` is a comma-separated list of relative program file paths, at least one; the manifest must not list itself. `depends` is an optional comma-separated list of package names that must already be installed. Unknown keys, duplicate fields, links, devices, unknown tar entry types, absolute paths, `..`, empty components and backslashes are refused. The `.sha256` sidecar holds the archive digest as its first word, in the usual `sha256sum` shape.

Because the archive and every installed file go into the VFS table, each file must fit 4096 bytes. The VFS ceiling in this slice is 16 files and 64 directory nodes. The example packages are therefore tiny single-segment ELFs linked with `user/pkg.ld` and stripped of section headers; each archive is 3584 bytes. The VFS mount also mirrors only 4096 bytes per file and 16 files in total, as described in [Files](Files.md).

## Commands

Only root may run `pkg update`, `pkg install` or `pkg remove`. A normal account gets a permission-denied message that suggests `fly pkg ...`.

| Command | Effect |
| --- | --- |
| `pkg list` | List installed packages, name and version for every installed version |
| `pkg available` | List index rows with size and sha256 |
| `pkg update` | Fetch and verify the mirror index, then write `/system/packages/index` |
| `pkg install <name>` | Install the newest version from local storage, or from the mirror if a local file is missing |
| `pkg install <name> <version>` | Install one explicit version the same way |
| `pkg remove <name>` | Remove every installed version of the package |
| `pkg info <name>` | Show index rows, installed versions, dependencies and files |

After install, the package's directory is added to the program search path. Typing the program name at the shell prompt finds `/usr/pkgs/<name>/<version>/<program>`, validates it with the same ELF loader as the embedded images, and starts it in ring 3. No reboot is needed. If two installed versions provide the same command, the newest wins; built-in shell commands keep priority over package programs.

Install writes into a staging directory first and renames it into place. A failure in the running system cleans the staging directory and leaves the old package untouched. Power loss between staging and commit is not journaled; a stale `.staging-*` directory can remain and is cleaned by the next install of that name and version. There is no in-place upgrade: remove the installed version before installing it again. Removing a package that another installed package depends on is refused. Only direct `depends` names are checked; there is no version constraint resolution, no automatic dependency install and no conflict resolution. There are no install scripts, hooks or services.

## Mirror configuration and `pkg update`

`/etc/pkg.conf` holds one line:

```text
mirror=http://10.0.2.2:8000/angelos
```

Blank lines and `#` comments are ignored, a trailing slash is removed, and a bare URL is accepted. A second mirror line is an error. Only `http://` and `https://` are accepted. IPv6 addresses, query strings and fragments are refused. The file is read by `pkg update` and by `pkg install` when the local volume cannot satisfy the request.

`pkg update` fetches `<mirror>/index` and `<mirror>/index.minisig`, verifies the signature, and writes the index to `/system/packages/index`. `pkg install` first tries the local index, archive and `.sha256` sidecar. Only if one of those is missing does it fetch the mirror index, then `<mirror>/<name>-<version>.tar` and, if present, `<mirror>/<name>-<version>.tar.minisig`. A machine with no `/etc/pkg.conf` keeps local-only behaviour.

For the index itself, the size must fit the volume, the text must parse, and `index.minisig` must verify when present. An unsigned index is a warning, not a success: the shell prints the key ID and the trust limit, then requires the exact word `yes`. Anything else refuses and writes nothing. A present but invalid signature is always refused, with no override. A failed index leaves the previous index untouched.

## Verification and download limits

The index and archive are checked in this order, before anything is written to the package area:

1. HTTP status. Only `200` is accepted; `404` is reported as not on the mirror.
2. Size. The archive length must equal the index `size`.
3. SHA-256. The archive digest must equal the index `sha256`.
4. Signature. If `<archive>.minisig` exists on the mirror, it must verify with the release key. If it is absent, the archive relies on the sha256 in the signed index.

A failed check discards the bytes in memory. No archive, sidecar or index is written, so a failed install leaves the previous files untouched.

Every attempt has a 5000 ms deadline on `net::now_ms()` from the TSC, not the CMOS clock. A stall, timeout or truncated body is retried at most twice, so one download makes at most three attempts. DNS gets 2000 ms and ARP 1500 ms per lookup. There are no redirects, proxies, resume/Range requests or IPv6. HTTPS uses the browser's TLS 1.3 client, which trusts only leaf certificates pinned in `kernel/src/browser/tls.rs`; this build pins `example.com` only. A mirror on any other HTTPS host is refused with a TLS error. Use plain HTTP on a trusted LAN or add a pin for the mirror host before relying on HTTPS.

## Signing and trust

The index signature is minisign/Ed25519. The public key is `docs/keys/angelos-release.pub`, key ID `528903C2D3F6CC92`, compiled into the kernel with `include_str!`. The private key is not in the repository. That key file exists only on the package branch, not on `main`. The signature covers the index, not the kernel image. There is no signed boot chain, so the compiled-in public key cannot be proven authentic from inside the running image, and Secure Boot stays off.

## Tests and what is missing

The branch has host tests in `tests/packages.rs` and `tests/pkg_net.rs`: archive parsing, index parsing, install/remove/rollback through a fake volume, dependency refusal, multiple versions, the root check, program lookup, mirror configuration, a recorded index response, signed and unsigned index handling, truncated and stalled transfers, wrong size and wrong hash, bad signatures and local installs that never touch the mirror. `scripts/build-packages.sh` builds the example packages and `scripts/test-packages.sh` runs the host checks.

What is not there: a prepared `AngelData` volume with `build/packages` copied in, so the package workflow has not been exercised in QEMU with a real disk image. `scripts/make-image.sh` has no boot integration for `build/packages`. There is no CA system for HTTPS, no redirect/proxy here, no automatic dependency solving, no crash-consistent package transaction and no larger VFS store. The branch is not merged into `main`.
