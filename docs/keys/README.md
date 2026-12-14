# Release signing keys

Release artifacts are signed with Ed25519 in the minisign format. This
directory holds the public half of the project key:

| File | Purpose |
| --- | --- |
| `angelos-release.pub` | Public key used by `scripts/verify-release.sh`. |

The current file is a placeholder. It contains no key, and the verification
scripts refuse it on purpose. The project key does not exist yet: it has to be
created once on the release machine, as described below. Until then no release
can be verified.

## One project key, not a personal key

This is the AngelOS project release key, not a developer key and not a per-build
key. Everyone who verifies a release uses the public key in this directory.
Only the release machine holds the private half. Signing does not require an
account, a network connection or a CI service.

The private key is a secret. It must never be:

- committed to this repository, including in a branch or in the history,
- copied into a build artifact or a release directory,
- printed in a chat, an issue, a log or a shell transcript,
- stored in CI variables that are visible to pull requests.

`scripts/sign-release.sh` refuses to run when the key path resolves inside the
checkout.

## Creating the project key (once)

Run this on the machine that will sign releases. It needs `minisign` 2.x.

The file in this repository is a placeholder, and `minisign` refuses to
overwrite an existing public key unless it is forced. Use `-f` for this
one-time replacement. If `docs/keys/angelos-release.pub` already holds a real
key, do not generate over it: follow the rotation procedure instead.

```bash
cd /path/to/AngelOS
mkdir -p ~/.config/angelos
chmod 700 ~/.config/angelos
minisign -G -E -f \
    -p docs/keys/angelos-release.pub \
    -s ~/.config/angelos/angelos-release.key
chmod 600 ~/.config/angelos/angelos-release.key
```

`-E` creates an Ed25519 key. `minisign` asks for a passphrase; use one and do
not add `-W`. `-W` writes an unencrypted private key, which is not acceptable
for a release key.

Only the public file is committed:

```bash
git add docs/keys/angelos-release.pub
git commit -m "Add AngelOS release public key"
```

Keep a backup of `~/.config/angelos/angelos-release.key` on offline media, and
keep the passphrase somewhere else. A lost private key cannot be recovered; the
only recovery is a new key and a rotation.

Record the key ID from the first line of the public file:

```bash
head -n 1 docs/keys/angelos-release.pub
```

It looks like `untrusted comment: minisign public key 0123456789ABCDEF`. Add the
ID and the creation date to the table when the key is created:

| Key | ID | Created | Status |
| --- | --- | --- | --- |
| `angelos-release.pub` | placeholder | - | placeholder, not usable |

## Rotation

Rotate the key when the private half may have leaked, when the passphrase is
lost, or on a regular schedule. A rotation is a new key pair, never a reused
one.

1. Stop signing with the old key.
2. Move the old public key to `docs/keys/retired/angelos-release-<YYYYMMDD>.pub`
   and keep it there, so old releases stay verifiable. Add a line to the table
   above that marks it as retired and gives the reason.
3. Generate a new pair as described above, with the same public path
   `docs/keys/angelos-release.pub`.
4. Commit both changes with the new public key, and record the new key ID.
5. Re-sign the latest release with the new key. Old signatures stay valid for
   the old bytes, but artifacts signed with a leaked key are not trustworthy
   after the leak date, even if the signature still verifies.
6. Announce the new key ID and the date. Verifiers should compare the ID with
   the public file they have.

There is no online revocation service. Removing a key from this directory does
not invalidate copies that were distributed earlier; the announcement and the
dated notes in this file are the record.

## Verifying

The procedure, the exact commands and the limits of a valid signature are in
[`../SIGNING.md`](../SIGNING.md).
