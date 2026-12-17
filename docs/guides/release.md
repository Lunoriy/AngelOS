# Release

Read from commit `e091c09`. Line numbers refer to that tree.

## Version

One number, one place:

| Where | What |
| --- | --- |
| `kernel/Cargo.toml:3` | `version = "0.1.0"` |
| `Makefile` | `VERSION` read from `kernel/Cargo.toml` by `sed` |
| `scripts/release.sh:20` | the same `sed`, used when `VERSION` is not in the environment |
| `kernel/src/main.rs:81` | `pub const VERSION: &str = "0.1.0"`, printed in the banner |

The workspace has four members (`Cargo.toml:3`): `kernel`, `boot/angel-boot`,
`boot/angel-installer`, `libs/angel-bootinfo`. They version independently, but a
release moves all four and `kernel/src/main.rs:81` together. `CHANGELOG.md` needs
a `## [<version>]` section: `scripts/check-docs.py` fails without it.

`make print-version` prints the value the build will use.

## make release

`make release` runs `VERSION="$(VERSION)" bash scripts/release.sh`. Steps:

| Step | Line | Result |
| --- | --- | --- |
| 1. read the version | `scripts/release.sh:20` | stops if `kernel/Cargo.toml` has none |
| 2. build the raw image | `scripts/release.sh:26` | runs `scripts/make-image.sh` |
| 3. copy it | `scripts/release.sh:33` | `dist/AngelOS-<version>-x86_64.img` |
| 4. hash it | `scripts/release.sh:34` | `dist/AngelOS-<version>-x86_64.img.sha256` |
| 5. print | `scripts/release.sh:36`-`39` | version, path, bytes, sha256 |

The image comes from `scripts/make-image.sh`, which needs `parted`,
`mkfs.fat` (dosfstools) and `mmd`/`mcopy`/`mdir` (mtools)
(`scripts/make-image.sh:25`). It is 96 MiB unless `ANGEL_IMAGE_MB` says
otherwise (`scripts/make-image.sh:33`) and refuses anything under 69 MiB, which
is the smallest size that leaves room for both partitions
(`scripts/make-image.sh:46`).

Layout: GPT, a FAT32 EFI System Partition labelled `ANGELOS`
(`scripts/make-image.sh:78`) holding `EFI/BOOT/BOOTX64.EFI` and
`EFI/BOOT/KERNEL.ELF` (`scripts/make-image.sh:82`-`83`), then an `AngelData`
partition (`scripts/make-image.sh:74`) for the persistent store.

## ISO release

`bash scripts/release-iso.sh` (or `make release-iso`) builds the hybrid UEFI ISO
from `main`, adds `README.md` and `LICENSE` when present, writes the SHA-256
checksum, signs the ISO with the project Ed25519 minisign key and verifies the
result. The private key is read from `keys/angelos/angelos-release.key` (ignored
by git) or from `ANGELOS_SIGN_KEY`. Output in `dist/`:

```
AngelOS-<version>-x86_64.iso
AngelOS-<version>-x86_64.iso.minisig
AngelOS-<version>-x86_64.iso.sha256
SHA256SUMS
angelos-release.pub
iso-layout.txt
```

Verify a downloaded or built ISO with:

```
bash scripts/verify-release.sh dist/AngelOS-<version>-x86_64.iso
```

It checks the checksum and the signature against `docs/keys/angelos-release.pub`
(key ID `528903C2D3F6CC92`). The signing workflow, key policy and limits are in
[`../SIGNING.md`](../SIGNING.md) and [`../ISO.md`](../ISO.md).

## The checksum file

Two files, two names, two formats. This matters when you verify a build.

| Producer | File | Content |
| --- | --- | --- |
| `scripts/release.sh:34` | `dist/AngelOS-0.1.0-x86_64.img.sha256` | the 64 hex characters only |
| `.github/workflows/release.yml` | `dist/SHA256SUMS` | `<hash>  <filename>`, made by `sha256sum` |

`sha256sum -c` needs the second form. It cannot read the local `.sha256` file.
For a local build, compare the values instead:

```
sha256sum dist/AngelOS-0.1.0-x86_64.img
cat dist/AngelOS-0.1.0-x86_64.img.sha256
```

`sha256sum -c SHA256SUMS` works on the workflow's file.

## Tagging

`.github/workflows/release.yml` runs on a tag that matches `v*`. It:

1. checks out the tag and adds the two Rust targets;
2. installs `python3-pil`, `gcc`, `g++`, `parted`, `dosfstools`, `mtools`;
3. runs `scripts/build.sh` and `scripts/make-image.sh`;
4. copies the image to `dist/AngelOS-<version>-x86_64.img` and writes
   `dist/SHA256SUMS`;
5. runs `sha256sum -c SHA256SUMS`;
6. creates a **draft** release with the image and `SHA256SUMS` attached, and the
   notes taken from the `## [<version>]` section of `CHANGELOG.md`

The workflow never publishes. It creates a draft, or uploads and clobbers the
assets of an existing release for that tag. A human publishes it.

The tag name only has to match `v*`. Nothing checks that the tag text equals the
version in `kernel/Cargo.toml`, so `v0.1.0` and `0.1.0` can drift apart without
an error.

## Nightly

`.github/workflows/nightly.yml` runs at 03:17 UTC and on demand. It runs, in
this order and without stopping at the first failure: `scripts/build.sh`,
`cargo check --workspace`, `scripts/smoke.sh`, `scripts/test.sh`,
`test-persistence.sh`, `test-recovery.sh`, `test-installer.sh`. Each log goes to
`build/nightly-<step>.log` and the exit codes go into the job summary. The whole
job has a 90-minute cap.

## Before you tag

| Check | Command | Covered by |
| --- | --- | --- |
| formatting | `make fmt-check` | nothing automatic |
| lints | `make clippy` | nothing automatic |
| workspace check | `make check` | `verify.yml`, `nightly.yml` |
| build | `make build` | `verify.yml`, `nightly.yml` |
| boot | `make smoke` | `verify.yml`, `nightly.yml` |
| full suite | `make test` | `nightly.yml` |
| installer | `make test-installer` | `nightly.yml` |
| persistence | `make test-persistence` | `nightly.yml` |
| recovery | `make test-recovery` | `nightly.yml` |
| docs links and changelog | `python3 scripts/check-docs.py` | `docs.yml` |

`verify.yml` is the gate for a pull request and it runs only build, check and
smoke. The rest is nightly, or your own run. The release workflow runs none of
them before it drafts a release.

## Verify an image

```
sha256sum -c SHA256SUMS                       # workflow build
sha256sum dist/AngelOS-0.1.0-x86_64.img       # local build, compare by eye
```

Then boot it. The image is a complete GPT disk:

```
lsblk
sudo umount /dev/sdX* 2>/dev/null
sudo dd if=dist/AngelOS-0.1.0-x86_64.img of=/dev/sdX bs=4M status=progress oflag=sync
sync
```

Write the device, not a partition. The image is 96 MiB, so most of a large stick
stays unused. Secure Boot must be off: the loader is not signed. There is no
NVRAM boot entry, so the firmware must use the removable-media fallback path
`\EFI\BOOT\BOOTX64.EFI`.

## Limits

- The ISO has a detached minisign release signature, but there is no Secure
  Boot support; the loader is not signed and the only supported state is Secure
  Boot disabled.
- x86-64 only. The loader, the installer and the kernel are all
  `x86_64-unknown-uefi` / `x86_64-unknown-none` artifacts.
- The disk image is not claimed to be reproducible. Only the loader claims a
  bit-identical rebuild, because `/Brepro` removes the PE timestamp
  (`.cargo/config.toml`).
- `scripts/release.sh` does not run a test, does not touch `CHANGELOG.md` and
  does not create a tag. It builds and hashes.
- The local `.sha256` file holds only the digest, so `sha256sum -c` cannot read
  it.
- No version is embedded in the FAT volume label or the file names inside the
  image; the version is in the file name, the kernel banner and the checksum
  file only.
- No soak test. Every recorded run lasted about 25 to 30 seconds.

## See also

- [Build](build.md)
- [Test](test.md)
- [Debug](debug.md)
- [Contribute](contribute.md)
- [Boot](../architecture/boot.md)
- [Support matrix](../hardware/support-matrix.md)
- [Baseline](../performance/baseline.md)
- [ADR index](../adr/README.md)
