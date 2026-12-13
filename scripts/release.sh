#!/usr/bin/env bash
# Build the distributable artifact for a release.
#
#   make release
#   VERSION=0.1.0 bash scripts/release.sh
#
# Output:
#   dist/AngelOS-<version>-x86_64.img          bootable GPT disk image
#   dist/AngelOS-<version>-x86_64.img.sha256   its checksum
#
# The image carries an EFI System Partition (loader + kernel) and an AngelData
# partition for AngelFS. Write it to a USB stick with dd; Secure Boot must be
# off. Requirements: parted, dosfstools and mtools, because the image itself is
# built by scripts/make-image.sh.
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT"

VERSION="${VERSION:-$(sed -n 's/^version = "\(.*\)"/\1/p' kernel/Cargo.toml | head -1)}"
if [ -z "$VERSION" ]; then
    echo "[release] cannot read the version from kernel/Cargo.toml" >&2
    exit 1
fi

bash "$ROOT/scripts/make-image.sh"

SOURCE="$ROOT/build/AngelOS-baremetal.img"
NAME="AngelOS-${VERSION}-x86_64.img"
DIST="$ROOT/dist"
mkdir -p "$DIST"

cp -f "$SOURCE" "$DIST/$NAME"
sha256sum "$DIST/$NAME" | awk '{print $1}' >"$DIST/$NAME.sha256"

echo "[release] version $VERSION"
echo "[release] artifact $DIST/$NAME"
echo "[release] bytes    $(stat -c%s "$DIST/$NAME")"
echo "[release] sha256   $(cat "$DIST/$NAME.sha256")"
