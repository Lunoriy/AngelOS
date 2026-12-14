# Release signing keys

Release artifacts are signed with Ed25519 in the minisign format. This
directory holds the public half of the project key:

| File | Key ID | Created | Status |
| --- | --- | --- | --- |
| `angelos-release.pub` | `528903C2D3F6CC92` | 2026-12-14 | active |

The key was created with minisign 0.11. The private half is in the owner's key
store, outside this repository, and it has no passphrase. Access to that file is
therefore the only protection. Whoever holds it can produce releases that verify
against this public key. Keep it on the release machine and on offline media.

The private key must never be:

- committed to this repository, including in a branch or in the history,
- copied into a build artifact or a release directory,
- printed in a chat, an issue, a log or a shell transcript,
- stored in CI variables that are visible to pull requests.

`scripts/sign-release.sh` refuses to run when the key path resolves inside the
checkout.

## One project key, not a personal key

This is the AngelOS project release key, not a developer key and not a per-build
key. Everyone who verifies a release uses the public key in this directory.
Only the release machine holds the private half. Signing does not require an
account, a network connection or a CI service.

## Creating a key pair

The command below creates a key pair. It is also the procedure for a rotation:
retire the old public key first (see Rotation), because `minisign` refuses to
overwrite an existing public key file.

Run this on the machine that will sign releases.

```bash
cd /path/to/AngelOS
mkdir -p ~/.config/angelos
chmod 700 ~/.config/angelos
minisign -G -E \
    -p docs/keys/angelos-release.pub \
    -s ~/.config/angelos/angelos-release.key
chmod 600 ~/.config/angelos/angelos-release.key
```

`-E` creates an Ed25519 key. `minisign` asks for a passphrase. The active key
was created without one, which is not the default and not recommended; for a
new key, use a passphrase. `-W` writes an unencrypted private key without
asking; do not use it by accident.

Only the public file is committed:

```bash
git add docs/keys/angelos-release.pub
git commit -m "Add AngelOS release public key"
```

Keep a backup of `~/.config/angelos/angelos-release.key` on offline media, and
keep the passphrase somewhere else if the key has one. A lost private key
cannot be recovered; the only recovery is a new key and a rotation.

Record the key ID from the first line of the public file:

```bash
head -n 1 docs/keys/angelos-release.pub
```

It looks like `untrusted comment: minisign public key 528903C2D3F6CC92`. Add the
ID and the creation date to the table at the top when a key becomes active.

## Rotation

The active key `528903C2D3F6CC92` is the first project key. A rotation starts by
retiring it.

1. Stop signing with the old key.
2. Move the old public key to `docs/keys/retired/angelos-release-<YYYYMMDD>.pub`
   and keep it there, so old releases stay verifiable. Add a line to the table
   above that marks it as retired and gives the reason and the date.
3. Generate a new pair as described above, with the same public path
   `docs/keys/angelos-release.pub`. The path is free after step 2.
4. Commit both changes with the new public key, and record the new key ID and
   creation date.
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
