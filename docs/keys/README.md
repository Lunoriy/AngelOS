# Release signing keys

Release artifacts are signed with Ed25519 in the minisign format. This
directory holds the public half of the project key:

| File | Key ID | Created | Status |
| --- | --- | --- | --- |
| `angelos-release.pub` | `528903C2D3F6CC92` | 2026-12-14 | active |

The key was created with minisign 0.11. The private half stays outside version
control. On the release machine it may sit at `keys/angelos/angelos-release.key`
(ignored by git) or anywhere else selected with `ANGELOS_SIGN_KEY`. Access to
that file is the only protection. Keep it on the release machine and on offline
media.

The private key must never be:

- committed to this repository, including in a branch or in the history,
- copied into a build artifact or a release directory,
- printed in a chat, an issue, a log or a shell transcript,
- stored in CI variables that are visible to pull requests.

`keys/` and `.tools/` are in `.gitignore`. `scripts/sign-release.sh` refuses a
key inside the checkout unless git confirms the path is ignored, and refuses a
key tracked by git.

## One project key, not a personal key

This is the AngelOS project release key, not a developer key and not a per-build
key. Everyone who verifies a release uses the public key in this directory.
Only the release machine holds the private half. Signing does not require an
account, a network connection or a CI service.

## Creating a key pair

The command below creates a key pair. It is also the procedure for a rotation:
retire the old public key first (see Rotation), because `minisign` refuses to
overwrite an existing public key file. Run it on the machine that will sign
releases.

```bash
cd /path/to/AngelOS
mkdir -p keys/angelos
chmod 700 keys/angelos
minisign -G -E \
    -p docs/keys/angelos-release.pub \
    -s keys/angelos/angelos-release.key
chmod 600 keys/angelos/angelos-release.key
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

Keep a backup of the private key on offline media, and keep the passphrase
somewhere else if the key has one. A lost private key cannot be recovered; the
only recovery is a new key and a rotation.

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
