# Packages

AngelOS can install, list and remove extra programs without rebuilding the
kernel. The package manager lives in `kernel/src/pkg.rs` and the shell glue in
`kernel/src/pkg_shell.rs`. The format is plain: a directory with a manifest
and the program files, packed as a ustar tar, with a `.sha256` file next to it.

Packages can come from the persistent VFS store on the `AngelData` partition or
from one HTTP/HTTPS mirror. The local path stays first: a machine with no
network still installs from files on disk. The mirror path adds a signed index,
size and sha256 checks, an optional package signature, streamed downloads in
bounded memory and a transfer line that shows whether the network works.

## Paths

| Path | Purpose |
| --- | --- |
| `/etc/pkg.conf` | one `mirror=...` line; absent means local-only |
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

The legacy unmounted store holds 16 files of 4096 bytes each. A mounted
AngelFS volume stores files up to its addressable size and free blocks. The
package installer streams archives to the VFS in chunks of at most
`pkg::STREAM_BUFFER_BYTES` (4096 bytes), hashes them incrementally, verifies
signatures by reading the stored archive in bounded chunks, and scans and
extracts tar entries through `read_at`/`write_at`. Memory use does not grow
with file size; the only package size limit is the AngelFS volume geometry and
free space. The example package programs are tiny single-segment ELFs linked
with `user/pkg.ld`, stripped of section headers, so each archive is 3584 bytes.

## WP-84 status

- **IMPLEMENTED:** AngelFS double-indirect file maps in format versions 2 and
  3, VFS removal of fixed node and content caps, incremental SHA-256,
  minisign verification from disk in 4096-byte chunks, streamed mirror
  downloads that write to the VFS with `write_at` and hash each chunk as it
  arrives, tar scanning and extraction through bounded file reads, and removal
  of partial archives on transport, size, hash or signature failure.
- **BUILT:** The kernel, loader and installer build with these changes.
- **TESTED IN QEMU:** Not yet tested in this work item.
- **PLANNED:** None for this work item.

## Commands

Only root may update, install and remove. A normal account gets:

```text
[pkg] error      permission denied: 'pkg install' requires root (try fly pkg install)
```

| Command | Effect |
| --- | --- |
| `pkg list` | installed packages: name and version for every installed version |
| `pkg available` | packages offered by `/system/packages/index`, with size and sha256 |
| `pkg update` | fetch and verify the mirror index, then write `/system/packages/index` |
| `pkg install <name>` | install the newest version from the local volume, or from the mirror when a local file is missing |
| `pkg install <name> <version>` | install one explicit version from the local volume, or from the mirror |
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

## Mirror configuration

`/etc/pkg.conf` holds one mirror line:

```text
mirror=http://10.0.2.2:8000/angelos
```

Blank lines and `#` comments are ignored, a trailing slash is removed, and a
bare URL is accepted. A second mirror line is an error. Only `http://` and
`https://` are accepted; IPv6 addresses, query strings and fragments are
refused. The file is read by `pkg update` and by `pkg install` when the local
volume cannot satisfy the request.

`pkg update` fetches `<mirror>/index` and `<mirror>/index.minisig`, checks the
signature, and writes the index to `/system/packages/index`. `pkg install`
first uses the local index, archive and `.sha256` sidecar exactly as before.
Only when one of those is missing does it fetch the mirror index, then
`<mirror>/<name>-<version>.tar` and, if present,
`<mirror>/<name>-<version>.tar.minisig`. A machine with no `/etc/pkg.conf`
keeps the local-only behaviour.

HTTPS uses the browser's TLS 1.3 client. That client trusts only leaf
certificates pinned in `kernel/src/browser/tls.rs`; in this build the pin list
contains `example.com` only. A mirror on any other HTTPS host is refused with
a clear TLS error. Use plain HTTP on a trusted LAN, or add a pin for the mirror
host before relying on HTTPS.

## What a download checks

The index is checked before it is written. The archive is streamed into
`/system/packages/<name>-<version>.tar` in chunks of at most
`pkg::STREAM_BUFFER_BYTES` (4096 bytes); no buffer holds the whole archive. The
checks are:

1. HTTP status. Only `200` is accepted; `404` is reported as not on the mirror.
2. Chunk and declared size. A transport chunk over the 4096-byte limit and a
   `Content-Length` over the index `size` are refused. The body must not exceed
   the index `size`.
3. Size. After the final chunk the downloaded byte count must equal the index
   `size`.
4. SHA-256. The incremental digest over the received chunks must equal the
   index `sha256`.
5. Signature. If `<archive>.minisig` exists on the mirror, it must verify with
   the release key. The verifier reads the stored archive from disk in
   4096-byte chunks and hashes those chunks; it never loads the archive into
   memory. If the signature is absent, the archive relies on the sha256 in the
   signed index.

For the index itself, the size must fit the volume, the text must parse, and
`index.minisig` must verify when present. An unsigned index is a warning, not a
success: the shell prints the key ID and the trust limit, then requires the
exact word `yes`. Anything else refuses and writes nothing. A present but
invalid signature is always refused; there is no override.

While an archive downloads, a partial file exists at its destination path. On
any transport failure, truncation, size mismatch, hash mismatch or invalid
signature, that partial archive is removed before the command returns; no
sidecar, index update or installed file is left from a failed download. Each
retry starts again at offset 0 of the archive.

## Failure messages

| Situation | Message |
| --- | --- |
| network stack down | `no network: the network stack is not up; nothing was downloaded` |
| package missing | `package 'hello' 1.0.0 is not on the mirror: ... answered HTTP 404; nothing was installed` |
| stall or timeout | `download stalled at ... (3 attempts, 5000 ms each); no partial file was kept` |
| short body | `download from ... was truncated: the response promised ... bytes, ... arrived (3 attempts); no partial file was kept` |
| wrong size | `size mismatch for 'hello' 1.0.0: the index says ... bytes, the mirror sent ... bytes; the partial download was removed and nothing was installed` |
| wrong sha256 | `sha256 mismatch for 'hello' 1.0.0: the index says ..., the download has ...; the partial download was removed and nothing was installed` |
| bad index signature | `the index signature from ... is not valid: ...; the index was refused and nothing was written` |
| unsigned index declined | `the index is not signed and was not confirmed with 'yes'; nothing was written` |

Every attempt has a 5000 ms deadline. A stall, timeout or truncated body is
retried at most twice, so one download makes at most three attempts. The
deadline uses `net::now_ms()` from the TSC, not the CMOS clock: a machine whose
RTC is years off still times out normally. DNS gets 2000 ms and ARP 1500 ms per
lookup.

## Signing and trust

The index signature is minisign/Ed25519. The public key is
`docs/keys/angelos-release.pub`, key ID `528903C2D3F6CC92`, compiled into the
kernel with `include_str!`. The private key is not in this repository.

What this proves: the index bytes match the release key in this image. What it
does not prove: the image itself is authentic. The loader does not verify a
signature over the kernel, and there is no Secure Boot chain here. If an
attacker can replace the kernel image, they can replace the compiled-in key
too. The shell says this before an unsigned index is accepted.

## Run a mirror with a static file server

A mirror is a directory served by any static HTTP server. It needs no API:

```text
/srv/angelos-mirror/
  index
  index.minisig
  hello-1.0.0.tar
  hello-1.0.0.tar.sha256   (optional on the mirror; the client writes its own)
  hello-1.0.0.tar.minisig  (optional)
```

Build the index and archives with `bash scripts/build-packages.sh`, copy them to
the directory, sign `index` with the release key, and serve it:

```bash
cd /srv/angelos-mirror
minisign -Sm index -s /secure/angelos-release.key
python3 -m http.server 8000 --bind 0.0.0.0
```

Then on AngelOS:

```text
/etc/pkg.conf: mirror=http://10.0.2.2:8000/
pkg update
pkg install hello
```

The server must answer `GET` with a normal `200` and a `Content-Length` or a
chunked body. Redirects are not followed. Range requests and resume are not
used. A directory listing is not needed; the client asks for exact file names.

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
  the ELF magic, remove it, install `id`, and refuse `broken`;
- mirror configuration with a trailing slash, a comment, a bare URL and a
  duplicate mirror line;
- a recorded index response, a signed index, an unsigned index accepted with
  `yes`, an unsigned index refused without it, and a bad index signature;
- a truncated body, a stall retried twice and then succeeding, a stall that
  gives up after three attempts, and a 404 for a package;
- a wrong size, a wrong sha256, a bad package signature, a successful mirror
  install, and a local install that never touches the mirror;
- a signed 68,608-byte package (a 65,553-byte program, larger than
  `STREAM_BUFFER_BYTES`) streamed to disk in 4096-byte chunks, verified from
  disk and installed, with every write, read and download chunk checked for
  the limit;
- a direct minisign check over a 65,553-byte file that reads it in 4096-byte
  chunks, for both prehashed and legacy signatures, and refuses a changed
  file;
- a download interrupted halfway through each of three attempts, which writes
  partial chunks, removes the partial archive every time and leaves no
  archive, sidecar, index or staging entry behind;
- the streaming HTTP decoder with chunked transfer encoding split at byte
  boundaries, and rejection of a truncated chunked body.

## Not there yet

- **HTTPS is pinned, not a CA system.** The TLS client accepts only leaf
  certificates pinned in `kernel/src/browser/tls.rs`; this build pins
  `example.com` only. There is no certificate chain, host name check beyond the
  pin, validity date or revocation check.
- **No redirects, proxies, resume or IPv6.** A mirror must answer the exact URL
  with `200`. Range requests are not used, and the network stack is IPv4 only.
- **The signature covers the index, not the kernel image.** There is no signed
  boot chain, so the compiled-in public key cannot be proven authentic from
  inside the running image.
- **No dependency solving.** Install checks only that direct `depends` names
  are installed. There are no version constraints, no automatic dependency
  install, no cycles check beyond the direct list, and no conflict resolution.
- **No crash-consistent package transaction.** A failed install in the running
  system is rolled back cleanly, but power loss between staging and commit is
  not journaled; a stale `.staging-*` directory may remain and is cleaned by the
  next install of that name and version.
- **Legacy store limits.** 16 files and 4096 bytes per file remain the
  unmounted store limits. On a mounted AngelFS volume, package and file size
  are limited by the AngelFS geometry and free blocks, not by a RAM buffer.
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
