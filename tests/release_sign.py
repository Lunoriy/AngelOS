#!/usr/bin/env python3
"""Host tests for release artifact naming, checksum and signature checks.

Run through scripts/test-release-sign.sh. The test generates a throwaway
minisign key under build/ and signs fake artifact bytes, never the project key.
"""
from __future__ import annotations

import hashlib
import os
import re
import shutil
import subprocess
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
WORK = ROOT / "build" / "release-sign-test"


def run(command: list[str], env: dict[str, str] | None = None) -> subprocess.CompletedProcess[str]:
    merged = os.environ.copy()
    if env:
        merged.update(env)
    return subprocess.run(command, cwd=ROOT, env=merged, text=True, capture_output=True)


def version() -> str:
    for line in (ROOT / "kernel" / "Cargo.toml").read_text(encoding="utf-8").splitlines():
        if line.startswith("version"):
            parts = line.split('"')
            if len(parts) >= 2:
                return parts[1]
    raise SystemExit("kernel/Cargo.toml has no version")


def sha256(path: Path) -> str:
    digest = hashlib.sha256()
    with path.open("rb") as handle:
        for chunk in iter(lambda: handle.read(65536), b""):
            digest.update(chunk)
    return digest.hexdigest()


def copy_case(name: str) -> Path:
    target = WORK / name
    if target.exists():
        shutil.rmtree(target)
    shutil.copytree(WORK / "unsigned", target)
    return target


def main() -> int:
    minisign = os.environ.get("ANGELOS_MINISIGN", "minisign")
    if shutil.which(minisign) is None and not Path(minisign).is_file():
        print(f"FAIL  minisign not found: {minisign}")
        return 1

    if WORK.exists():
        shutil.rmtree(WORK)
    WORK.mkdir(parents=True)

    name = run(["bash", "scripts/release-iso.sh", "--name-only"])
    if name.returncode != 0:
        print(f"FAIL  release-iso.sh --name-only: {name.stderr.strip()}")
        return 1
    artifact_name = name.stdout.strip()
    expected_name = f"AngelOS-{version()}-x86_64.iso"
    if artifact_name != expected_name or re.fullmatch(r"AngelOS-[0-9A-Za-z._+-]+-x86_64\.iso", artifact_name) is None:
        print(f"FAIL  artifact naming: got {artifact_name!r}, expected {expected_name!r}")
        return 1
    print(f"  ok    artifact name {artifact_name}")

    ignored = run(["git", "check-ignore", "-q", "keys/angelos/angelos-release.key"])
    tracked = run(["git", "ls-files", "keys"])
    if ignored.returncode != 0 or tracked.stdout.strip():
        print("FAIL  keys/ is not ignored by git")
        return 1
    print("  ok    keys/ is ignored, no key material tracked")

    test_key = WORK / "throwaway.key"
    test_pub = WORK / "throwaway.pub"
    generated = run(
        [minisign, "-G", "-W", "-p", str(test_pub), "-s", str(test_key), "-c", "AngelOS test throwaway key"]
    )
    if generated.returncode != 0:
        print(f"FAIL  minisign key generation: {generated.stderr.strip()}")
        return 1

    unsigned = WORK / "unsigned"
    unsigned.mkdir()
    artifact = unsigned / artifact_name
    artifact.write_bytes(b"AngelOS test release image\n" + bytes(range(256)) * 4)

    signed = run(
        ["bash", "scripts/sign-release.sh", str(artifact)],
        env={"ANGELOS_SIGN_KEY": str(test_key)},
    )
    if signed.returncode != 0:
        print(f"FAIL  sign-release.sh: {signed.stderr.strip()}")
        return 1
    sig = Path(str(artifact) + ".minisig")
    sumfile = Path(str(artifact) + ".sha256")
    if not sig.is_file() or not sumfile.is_file():
        print("FAIL  sign-release.sh did not write .minisig and .sha256")
        return 1
    expected_sum = f"{sha256(artifact)}  {artifact_name}\n"
    if sumfile.read_text(encoding="utf-8") != expected_sum:
        print(f"FAIL  checksum file content: {sumfile.read_text(encoding='utf-8')!r}")
        return 1
    print("  ok    sign-release.sh writes .minisig and sha256sum-format .sha256")

    ok = run(["bash", "scripts/verify-release.sh", str(artifact), str(sig), str(test_pub)])
    if ok.returncode != 0 or "signature ok" not in ok.stdout:
        print(f"FAIL  valid artifact rejected: {ok.stdout}\n{ok.stderr}")
        return 1
    print("  ok    valid checksum and signature accepted")

    wrong_key = run(
        ["bash", "scripts/verify-release.sh", str(artifact), str(sig), str(ROOT / "docs/keys/angelos-release.pub")]
    )
    if wrong_key.returncode == 0:
        print("FAIL  signature accepted under the wrong public key")
        return 1
    print("  ok    signature from a different key refused")

    tampered = copy_case("tampered-image")
    tampered_iso = tampered / artifact_name
    with tampered_iso.open("ab") as handle:
        handle.write(b"tampered")
    bad_image = run(
        ["bash", "scripts/verify-release.sh", str(tampered_iso), str(tampered_iso) + ".minisig", str(test_pub)]
    )
    if bad_image.returncode == 0 or "SHA-256 mismatch" not in bad_image.stderr:
        print(f"FAIL  tampered image accepted or wrong error: {bad_image.stdout}\n{bad_image.stderr}")
        return 1
    print("  ok    tampered image fails the checksum check")

    resigned = copy_case("tampered-image-new-checksum")
    resigned_iso = resigned / artifact_name
    with resigned_iso.open("ab") as handle:
        handle.write(b"tampered")
    Path(str(resigned_iso) + ".sha256").write_text(f"{sha256(resigned_iso)}  {artifact_name}\n", encoding="utf-8")
    bad_sig = run(
        ["bash", "scripts/verify-release.sh", str(resigned_iso), str(resigned_iso) + ".minisig", str(test_pub)]
    )
    if bad_sig.returncode == 0 or "signature check failed" not in bad_sig.stderr:
        print(f"FAIL  tampered image with fresh checksum accepted: {bad_sig.stdout}\n{bad_sig.stderr}")
        return 1
    print("  ok    tampered image with a fresh checksum fails the signature check")

    bad_sigfile = copy_case("tampered-signature")
    sig_path = Path(str(bad_sigfile / artifact_name) + ".minisig")
    lines = sig_path.read_text(encoding="utf-8").splitlines()
    body = list(lines[1])
    body[10] = "A" if body[10] != "A" else "B"
    lines[1] = "".join(body)
    sig_path.write_text("\n".join(lines) + "\n", encoding="utf-8")
    bad_sig_result = run(
        [
            "bash",
            "scripts/verify-release.sh",
            str(bad_sigfile / artifact_name),
            str(sig_path),
            str(test_pub),
        ]
    )
    if bad_sig_result.returncode == 0:
        print("FAIL  tampered signature accepted")
        return 1
    print("  ok    tampered signature refused")

    malformed = copy_case("malformed-checksum")
    malformed_iso = malformed / artifact_name
    Path(str(malformed_iso) + ".sha256").write_text("not-a-digest\n", encoding="utf-8")
    malformed_result = run(
        ["bash", "scripts/verify-release.sh", str(malformed_iso), str(malformed_iso) + ".minisig", str(test_pub)]
    )
    if malformed_result.returncode == 0 or "malformed SHA-256" not in malformed_result.stderr:
        print(f"FAIL  malformed checksum accepted: {malformed_result.stdout}\n{malformed_result.stderr}")
        return 1
    print("  ok    malformed checksum refused")

    missing = copy_case("missing-signature")
    (missing / (artifact_name + ".minisig")).unlink()
    missing_result = run(["bash", "scripts/verify-release.sh", str(missing / artifact_name), "", str(test_pub)])
    if missing_result.returncode == 0:
        print("FAIL  artifact without signature accepted")
        return 1
    print("  ok    missing signature refused")

    print("[release-sign-test] PASS")
    return 0


if __name__ == "__main__":
    sys.exit(main())
