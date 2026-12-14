# Security architecture

The runtime security boundary is described in
[`SECURITY.md`](../../SECURITY.md): ring separation, private address spaces,
W^X, SMEP/SMAP and the syscall checks. This page covers the other side, the path
from source to a published image.

## Artifact trust

The build pipeline is not part of the kernel's trusted computing base at
runtime. It is part of the supply chain, and it is handled outside the kernel:

1. `scripts/build.sh` builds the kernel, the loader and the installer from the
   pinned toolchain.
2. `make release` calls `scripts/release.sh`, which assembles the raw image and
   writes `dist/AngelOS-<version>-x86_64.img` with its SHA-256.
3. `scripts/sign-release.sh` hashes and signs the finished image with the
   project Ed25519 key. It writes `<image>.minisig` and `<image>.sha256`.
4. A user runs `scripts/verify-release.sh` before writing an image to a medium.
   It checks the SHA-256 and the signature against
   `docs/keys/angelos-release.pub`.

Signing happens after packaging, so the signature covers the exact bytes on the
medium, including the partition table and the embedded loader and kernel. It
does not authenticate the running kernel to the firmware: AngelOS does not use
Secure Boot (see [`UEFI_BOOT.md`](../UEFI_BOOT.md)), and the signature is
checked by the user, not by the firmware.

A valid signature is evidence about an artifact, not about a booted system. It
does not prove that the image was built from this source tree, and it does not
replace a reproducible-build check. The procedure, the threat limits and the
key rotation are in [`SIGNING.md`](../SIGNING.md).
