# Signing releases

AngelOS release files are signed with Ed25519 in the minisign format. The public
key is in the repository at [`keys/angelos-release.pub`](keys/angelos-release.pub)
(key ID `528903C2D3F6CC92`). Verification needs no network access.

## What is signed

| Artifact | Produced by |
| --- | --- |
| `dist/AngelOS-<version>-x86_64.iso` | `bash scripts/release-iso.sh` (wraps `scripts/make-iso.sh`) |
| `dist/AngelOS-<version>-x86_64.iso.minisig` | `scripts/sign-release.sh` |
| `dist/AngelOS-<version>-x86_64.iso.sha256` | `scripts/sign-release.sh` |
| `dist/AngelOS-<version>-x86_64.img` | `make release` / `scripts/release.sh` |

The signature is detached and covers the whole file. The ISO contains the GPT,
the 16 MiB FAT16 EFI boot image, the loader, the kernel, the AngelData volume,
`README.TXT`, `README.md` and `LICENSE`; the signature covers all of those
bytes. The `.sha256` file holds one standard `<hash>  <filename>` line, so
`sha256sum -c` and `scripts/verify-release.sh` both accept it.

The private half is kept outside version control. On the release machine it can
live at `keys/angelos/angelos-release.key` (the directory is ignored by git) or
anywhere else selected with `ANGELOS_SIGN_KEY`. The repository and CI hold
neither half unless a release secret is configured. Whoever holds the private
file can produce files that verify against the project public key.

The private key must never be committed, copied into an artifact, printed in a
log or chat, or stored in a CI variable visible to pull requests. The scripts
refuse a key inside the checkout unless git confirms that the path is ignored.

## Build, sign and verify the ISO

The one command for a signed release ISO is:

```bash
bash scripts/release-iso.sh
```

It reads the version from `kernel/Cargo.toml`, builds the loader, kernel and
hybrid ISO, writes the checksum, signs the ISO with
`scripts/sign-release.sh`, copies the public key next to the artifact and runs
`scripts/verify-release.sh`. The output is in `dist/`:

```text
dist/AngelOS-0.1.0-x86_64.iso
dist/AngelOS-0.1.0-x86_64.iso.minisig
dist/AngelOS-0.1.0-x86_64.iso.sha256
dist/SHA256SUMS
dist/angelos-release.pub
dist/iso-layout.txt
```

If the key is not at `keys/angelos/angelos-release.key`, pass its path:

```bash
ANGELOS_SIGN_KEY=~/.config/angelos/angelos-release.key bash scripts/release-iso.sh
```

The signing machine needs `minisign` (0.11 or 2.x) and the ISO build tools from
[`ISO.md`](ISO.md). The script uses `ANGELOS_SIGN_PUB` for a different public
key, which is useful only for testing with a throwaway key.

To sign an existing artifact without rebuilding:

```bash
ANGELOS_SIGN_KEY=keys/angelos/angelos-release.key \
    bash scripts/sign-release.sh dist/AngelOS-0.1.0-x86_64.iso
```

To verify an artifact, its signature and its checksum:

```bash
bash scripts/verify-release.sh dist/AngelOS-0.1.0-x86_64.iso
```

The script checks the SHA-256 first and then runs `minisign -V` with
`docs/keys/angelos-release.pub`. A different signature path or public key can
be given as the second and third arguments. It exits non-zero if a file is
missing, the checksum is malformed or wrong, or the signature does not match.

A different signature or public key can be given as the second and third
arguments:

```bash
bash scripts/verify-release.sh dist/AngelOS-0.1.0-x86_64.iso \
    dist/AngelOS-0.1.0-x86_64.iso.minisig dist/angelos-release.pub
```

The same checks by hand:

```bash
(cd dist && sha256sum -c AngelOS-0.1.0-x86_64.iso.sha256)
minisign -V -p docs/keys/angelos-release.pub \
    -x dist/AngelOS-0.1.0-x86_64.iso.minisig \
    -m dist/AngelOS-0.1.0-x86_64.iso
```

`minisign` prints `Signature and comment signature verified` and the trusted
comment. `sha256sum -c` prints `OK`.

## What a valid signature proves

A valid signature proves that the exact bytes of the artifact were signed by the
holder of the private key, and that the bytes did not change afterwards. A
change to the artifact, the signature or the checksum makes the check fail.

It does not prove that:

- the binary was built from the public source on a clean machine;
- the artifact is free of bugs or malware;
- the signer is a particular person beyond control of the private key;
- the artifact is fresh; the minisign trusted-comment timestamp is set by the
  signing machine;
- the key is still valid; there is no online revocation;
- the repository is authentic; compare the key ID out of band if that matters;
- the image boots under Secure Boot. The loader and kernel are not signed for
  UEFI Secure Boot, and the release signature is not checked by firmware. See
  [`UEFI_BOOT.md`](UEFI_BOOT.md).

The checksum file is a second independent comparison, but both files come from
the same release. The signature is what makes the checksum meaningful.

## Commit signing

Commits and tags are not signed yet. Git commit signing uses GPG or SSH, not the
minisign key in `docs/keys/`. The release signature covers release bytes; it
does not record who wrote the source commits.

## Rotation

Rotation replaces the key pair; it never reuses the old private key. The key
table and full procedure are in [`keys/README.md`](keys/README.md). In short:

1. Stop signing with the old key.
2. Move the old public key to `docs/keys/retired/` with a date in the name and
   mark it retired with the reason.
3. Generate a new Ed25519 pair and replace `docs/keys/angelos-release.pub`.
4. Commit the new public key, record the new key ID and date, and re-sign the
   latest release.
5. Announce the new key ID and the date.

The active key `528903C2D3F6CC92` is the first project key. Old signatures stay
valid for the old bytes. After a leak, treat everything signed with the old key
after the leak date as untrusted, even if `minisign` still accepts it.

## Tools

The project key was created with minisign 0.11. The scripts accept minisign 0.11
and 2.x, which use the same Ed25519 minisign format. `sha256sum` comes from
coreutils; the scripts also fall back to `shasum -a 256` and
`openssl dgst -sha256`. No network access is needed for signing or verification.
