#!/usr/bin/env python3
"""Boot real QEMU/OVMF and verify the native right-side mark until login."""
from __future__ import annotations

import os
from pathlib import Path
import shutil
import socket
import subprocess
import sys
import time

ROOT = Path(__file__).resolve().parents[1]
OUT = ROOT / 'build' / 'orbital-boot-test'
OUT.mkdir(parents=True, exist_ok=True)
MON = OUT / 'monitor.sock'
FRAME = OUT / 'frame.ppm'
SERIAL = OUT / 'serial.log'
VARS = OUT / 'OVMF_VARS.fd'


def ppm_pixels(path: Path) -> tuple[int, int, bytes]:
    data = path.read_bytes()
    if not data.startswith(b'P6\n'):
        raise ValueError('QEMU did not write a P6 framebuffer')
    fields = []
    pos = 3
    while len(fields) < 3:
        end = data.index(b'\n', pos)
        line = data[pos:end]
        pos = end + 1
        if line.startswith(b'#'):
            continue
        fields.extend(line.split())
    width, height, depth = map(int, fields)
    if depth != 255 or len(data) - pos != width * height * 3:
        raise ValueError('invalid QEMU framebuffer dimensions')
    return width, height, data[pos:]


def right_side_is_live(width: int, height: int, rgb: bytes) -> bool:
    if (width, height) != (1280, 800):
        raise ValueError(f'unexpected GOP mode {width}x{height}')
    bright = 0
    for y in range(280, 520, 3):
        for x in range(426, width, 3):
            index = (y * width + x) * 3
            r, g, b = rgb[index:index + 3]
            if r != g or g != b:
                raise ValueError(f'non-neutral native pixel at {x},{y}: {r},{g},{b}')
            bright += r >= 24
    return bright >= 100


def main() -> int:
    qemu = os.environ.get('ANGEL_QEMU')
    code = os.environ.get('OVMF_CODE')
    vars_source = os.environ.get('OVMF_VARS')
    if not qemu or not code or not vars_source:
        print('Set ANGEL_QEMU, OVMF_CODE and OVMF_VARS (source scripts/emulator-env.sh).', file=sys.stderr)
        return 2
    for path in (MON, FRAME, SERIAL):
        path.unlink(missing_ok=True)
    shutil.copyfile(vars_source, VARS)
    command = [
        qemu, '-machine', 'q35', '-m', '512M', '-cpu', 'max', '-smp', '1',
        '-vga', 'std', '-display', 'none', '-no-reboot',
        '-serial', f'file:{SERIAL}',
        '-drive', f'if=pflash,format=raw,readonly=on,file={code}',
        '-drive', f'if=pflash,format=raw,file={VARS}',
        '-drive', f'format=raw,file=fat:rw:{ROOT / "build/esp"}',
        '-monitor', f'unix:{MON},server=on,wait=off',
    ]
    vm = subprocess.Popen(command, stdout=subprocess.DEVNULL, stderr=subprocess.PIPE)
    checked = 0
    clock_checked = 0
    try:
        deadline = time.monotonic() + 45
        while not MON.exists() and time.monotonic() < deadline:
            time.sleep(0.05)
        if not MON.exists():
            raise RuntimeError('QEMU monitor did not start')
        with socket.socket(socket.AF_UNIX) as monitor:
            monitor.settimeout(2)
            monitor.connect(str(MON))
            monitor.recv(4096)
            while time.monotonic() < deadline and vm.poll() is None:
                log = SERIAL.read_bytes() if SERIAL.exists() else b''
                if b'angelos login:' in log or b'AngelOS! first boot.' in log:
                    break
                if b'[ gop  ] runtime' not in log:
                    time.sleep(0.03)
                    continue
                FRAME.unlink(missing_ok=True)
                monitor.sendall(f'screendump {FRAME}\n'.encode())
                frame_deadline = time.monotonic() + 2
                width = height = None
                rgb = b''
                while time.monotonic() < frame_deadline:
                    if FRAME.exists():
                        try:
                            width, height, rgb = ppm_pixels(FRAME)
                            break
                        except (OSError, ValueError):
                            pass
                    time.sleep(0.01)
                if width is None or height is None:
                    raise RuntimeError('QEMU screendump did not finish')
                # The login handoff intentionally clears the artwork. Do not
                # count a screenshot whose capture crossed that handoff.
                after = SERIAL.read_bytes()
                if b'angelos login:' in after or b'AngelOS! first boot.' in after:
                    break
                if not right_side_is_live(width, height, rgb):
                    raise AssertionError(f'right side went black before login (frame {checked + 1})')
                checked += 1
                clock_checked += b'[ bench] tsc' in after
                time.sleep(0.02)
        if checked == 0:
            raise AssertionError('no kernel boot frame was captured before login')
        print(f'ORBITAL boot screen PASS: {checked} pre-login QEMU frames, '
              f'{clock_checked} after clock calibration; right side stayed visible and grayscale')
        return 0
    except (OSError, ValueError, RuntimeError, AssertionError) as error:
        print(f'ORBITAL boot screen FAIL: {error}', file=sys.stderr)
        return 1
    finally:
        vm.terminate()
        try:
            vm.wait(timeout=3)
        except subprocess.TimeoutExpired:
            vm.kill()
            vm.wait()
        FRAME.unlink(missing_ok=True)
        MON.unlink(missing_ok=True)


if __name__ == '__main__':
    raise SystemExit(main())
