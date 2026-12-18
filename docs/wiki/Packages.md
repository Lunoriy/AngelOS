# Packages

The package manager is in `main`. The core lives in `kernel/src/pkg.rs`, the network side in `pkg_net.rs`, the minisign verifier in `pkg_sig.rs` and the shell glue in `pkg_shell.rs`. The full description is in [Packages](../PACKAGES.md).

The format is plain: a directory with a manifest and program files, packed as a ustar tar, with a `.sha256` sidecar next to it. Packages install from the local VFS on `AngelData` or from one HTTP/HTTPS mirror.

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

## Commands

Only root may run `pkg update`, `pkg install` or `pkg remove`.

| Command | Effect |
| --- | --- |
| `pkg list` | List installed packages and versions |
| `pkg available` | List index rows with size and sha256 |
| `pkg update` | Fetch and verify the mirror index, then write `/system/packages/index` |
| `pkg install <name>` | Install the newest version from local storage, or from the mirror if a local file is missing |
| `pkg install <name> <version>` | Install one explicit version the same way |
| `pkg remove <name>` | Remove every installed version of the package |
| `pkg info <name>` | Show index rows, installed versions, dependencies and files |

After install, the package directory is added to the program search path. Typing the program name starts it in ring 3 through the same ELF loader as the embedded images. Built-in shell commands keep priority over package programs.

## Verification and trust

The index is verified with the minisign/Ed25519 release key `528903C2D3F6CC92` from `docs/keys/angelos-release.pub`. Downloads are checked for HTTP status, size, SHA-256 and, when present, a package `.minisig` signature. HTTPS uses the browser's TLS client with its compiled trust store and certificate checks. Every attempt has a 5000 ms timeout and is retried at most twice.

The VFS accepts 1024 nodes, 620 files and 256 KiB per file; package files and archives must fit those limits. Host tests are in `tests/packages.rs` and `tests/pkg_net.rs`; `scripts/build-packages.sh` builds the example packages and `scripts/test-packages.sh` runs the checks. The example archives are small single-segment ELFs linked with `user/pkg.ld`.
