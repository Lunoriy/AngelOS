# Signing releases

AngelOS release images are signed with Ed25519 in the minisign format. The
public key is in the repository, and verification needs no network access.

## What is signed

`make release` builds the distributable image:

| Artifact | Produced by |
| --- | --- |
| `dist/AngelOS-<version>-x86_64.img` | `make release` / `scripts/release.sh` |
| `dist/AngelOS-<version>-x86_64.img.sha256` | `scripts/release.sh` |

The image contains the GPT, the FAT32 ESP, the UEFI loader, the kernel ELF and
the AngelData partition. The signature covers the whole file, so those inner
files are covered too. The installer image (`build/AngelOS-installer.img`, made
by `scripts/make-installer.sh`) can be signed with the same commands if it is
published.

The signature covers bytes, not a version string. A rebuilt image has a
different SHA-256 and a different signature.

## Which key

`docs/keys/angelos-release.pub` holds the public half of the project key. It is
an Ed25519 key in minisign format, key ID `528903C2D3F6CC92`, created on
2026-12-14 with minisign 0.11. See [`keys/README.md`](keys/README.md) for the
key policy and the rotation procedure.

The private half is in the owner's key store, outside this repository, and it
has no passphrase. The repository and CI hold neither half. Whoever holds the
private file can sign releases that verify against this public key, so access
to that file is the only protection.

## Signing

The signing machine needs `minisign` (0.11 or 2.x). The private key stays on
that machine.

```bash
make release
ANGELOS_SIGN_KEY=~/.config/angelos/angelos-release.key \
    bash scripts/sign-release.sh dist/AngelOS-0.1.0-x86_64.img
```

Use the version that `make release` reports. The script refuses to run when
`ANGELOS_SIGN_KEY` is unset, unreadable, or inside the checkout. It writes two
files next to the artifact and prints the SHA-256:

```text
dist/AngelOS-0.1.0-x86_64.img
dist/AngelOS-0.1.0-x86_64.img.minisig
dist/AngelOS-0.1.0-x86_64.img.sha256
```

`scripts/release.sh` already writes a `.sha256` file that holds only the hash.
The signing step replaces it with the standard `<hash>  <name>` line, so
`sha256sum -c` works in `dist/`. Publish the image, the `.minisig` file and the
`.sha256` file. The signature is the actual security check.

The release workflow builds the image and `SHA256SUMS` for a draft release. It
does not sign: the private key is not in CI, so signing is a separate step on
the release machine before the draft is published.

## Verifying

A verifier needs the repository, the artifact, its `.minisig`, its `.sha256`
and `minisign`. No network access is needed.

From the repository root, with the artifact in place:

```bash
bash scripts/verify-release.sh dist/AngelOS-0.1.0-x86_64.img
```

The script checks both files and exits non-zero if either check fails:

1. `<artifact>.sha256` must contain a 64-hex-digit SHA-256, and the computed
   hash of the artifact must equal it.
2. `minisign -V` must accept `<artifact>.minisig` for the artifact under
   `docs/keys/angelos-release.pub`.

A different signature path or public key can be given as the second and third
arguments.

### By hand

The same checks without the script:

```bash
(cd dist && sha256sum -c AngelOS-0.1.0-x86_64.img.sha256)
minisign -V -p docs/keys/angelos-release.pub \
    -x dist/AngelOS-0.1.0-x86_64.img.minisig \
    -m dist/AngelOS-0.1.0-x86_64.img
```

Both commands must succeed. `minisign` prints `Signature and comment signature
verified` and a trusted comment. `sha256sum -c` prints `OK`.

If the public key file was replaced by a rotation after the artifact was
published, use the retired copy that was current at release time, or compare
the key ID in the signature with the key ID recorded in `docs/keys/README.md`.

## What a valid signature proves

A valid signature proves that the exact bytes of the artifact were signed by
the holder of the private key, and that the bytes were not changed afterwards.
A change to the artifact, the signature or the checksum makes the check fail.

It does not prove that:

- the binary was built from the public source, or from a clean machine. Build
  reproducibility and build-log review are separate controls;
- the artifact is free of bugs or malware, or that the source code is correct;
- the signer is a particular person, beyond control of the private key;
- the artifact is fresh. The timestamp in the minisign trusted comment is set
  by the signing machine and can be wrong or backdated;
- the key is still valid. There is no online revocation. A leaked key can sign
  anything until the rotation is announced and verifiers update their copy;
- the repository itself is authentic. An attacker who can replace both the
  public key and the artifact can produce a consistent pair. Compare the key ID
  out of band if that matters;
- the image will boot under Secure Boot. AngelOS does not use Secure Boot, and
  the firmware does not check this signature. See
  [`UEFI_BOOT.md`](UEFI_BOOT.md).

The checksum file adds a second, independent comparison, but both files come
from the same release. The signature is what makes the checksum meaningful.

## Commit signing

Commits and tags are not signed yet. `main` carries unsigned commits, so the
repository does not record who wrote a change, and a tag points at a commit
that any account with write access could have made. The release signature is the
only check that exists today.

This stays open until the owner has a personal signing key. Git commit signing
uses GPG or SSH, not the minisign key in `docs/keys/`, and that key belongs to
the owner and stays on the owner's machine. A verified release therefore says
that the image bytes are the bytes the project signed; it does not say who
committed the source behind them.

## Rotation

Rotation replaces the key pair; it never reuses the old private key. The full
procedure and the key table are in [`keys/README.md`](keys/README.md). In short:

1. Stop signing with the old key.
2. Move the old public key to `docs/keys/retired/` with a date in the name, and
   mark it retired with the reason.
3. Generate a new Ed25519 pair and replace `docs/keys/angelos-release.pub`.
4. Commit the new public key, record the new key ID and date, and re-sign the
   latest release.
5. Announce the new key ID and the date.

The active key `528903C2D3F6CC92` is the first project key; a rotation starts by
retiring it. Old signatures stay valid for the old bytes. After a leak, treat
everything signed with the old key after the leak date as untrusted, even if
`minisign` still accepts it.

## Tools

The project key was created with minisign 0.11. The scripts were tested with
minisign 2.0.1; both write and accept the same Ed25519 minisign format.
`sha256sum` comes from coreutils; the scripts also fall back to
`shasum -a 256` and `openssl dgst -sha256`. Any of these tools is enough. No
network access is needed for signing or verification.
