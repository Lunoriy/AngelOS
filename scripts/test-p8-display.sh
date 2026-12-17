#!/usr/bin/env bash
# P8 QEMU proof: native bochs-display outputs, PCIe hotplug, HID report tablet
# and framebuffer screenshots at 1280x800.
#
#   bash scripts/test-p8-display.sh
#
# Boots OVMF -> AngelOS with a native 1280x800 bochs-display primary, a
# usb-tablet behind qemu-xhci and two PCIe root ports for hotplug. It switches
# modes, hotplugs a secondary bochs-display on rp1, clicks it through the HID
# report tablet (making it the active output), unplugs it, and replugs on rp2.
# QEMU 7.2 cannot finalize a bochs-display at the same BDF after device_del, so
# the replug uses the second root port; the platform still restores offline
# output id 1 and its stored mode. The 12 screenshots go to
# docs/media/screens/p8-*.png. Multi-touch gesture behaviour is covered by
# tests/multitouch.rs because QEMU 7.2 has no multi-touch USB device.
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
mkdir -p "$ROOT/build"
export PATH="$HOME/.cargo/bin:$PATH"

if [ "${ANGEL_P8_SKIP_BUILD:-0}" != "1" ]; then
    bash "$ROOT/scripts/build.sh" >"$ROOT/build/p8-build.log" 2>&1 || {
        echo "[p8] build failed, see build/p8-build.log" >&2
        exit 1
    }
fi
[ -f "$ROOT/build/esp/EFI/BOOT/KERNEL.ELF" ] || {
    echo "[p8] missing build/esp/EFI/BOOT/KERNEL.ELF; run scripts/build.sh first" >&2
    exit 1
}
# shellcheck source=scripts/emulator-env.sh
. "$ROOT/scripts/emulator-env.sh"
exec timeout -k 5 180 python3 "$ROOT/scripts/test-p8-display.py"
