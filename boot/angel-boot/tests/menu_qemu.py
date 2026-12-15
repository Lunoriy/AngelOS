#!/usr/bin/env python3
"""QEMU/OVMF proof for the AngelOS boot menu (WP-81).

Runs four cases against a fresh FAT32 ESP disk image built from build/esp and
writes a serial log plus framebuffer screendumps:

  1. no key: countdown expires, normal start reaches the shell prompt
  2. key 3 during countdown: serial console mode starts
  3. pick "no splash", then reboot without a key: the choice is remembered
  4. config file cannot be written (read-only ESP): the boot still starts

Requirements: QEMU + OVMF (scripts/fetch-emulator.py) and dosfstools/mtools
(mkfs.fat, mmd, mcopy, mtype). Source scripts/emulator-env.sh first.

Usage:
  . scripts/emulator-env.sh
  python3 boot/angel-boot/tests/menu_qemu.py [--out DIR] [--only 1,2,3,4]
"""
from __future__ import annotations

import argparse
import json
import os
import re
import select
import shutil
import socket
import subprocess
import sys
import time
from pathlib import Path

ROOT = Path(__file__).resolve().parents[3]
ANSI = re.compile(r"\x1b\[[0-9;?=]*[A-Za-z]|\x1b[()][A-Za-z0-9]")
IMAGE_BYTES = 64 * 1024 * 1024


def tool(name: str) -> str:
    found = shutil.which(name)
    if found:
        return found
    for base in (Path.home() / ".angel-tools/root/sbin",
                 Path.home() / ".angel-tools/root/usr/bin"):
        candidate = base / name
        if candidate.is_file():
            return str(candidate)
    raise SystemExit(f"[menu-proof] missing tool: {name} (dosfstools/mtools)")


def make_esp_image(image: Path, source: Path) -> None:
    image.unlink(missing_ok=True)
    with open(image, "wb") as handle:
        handle.truncate(IMAGE_BYTES)
    mkfs = tool("mkfs.fat")
    mmd = tool("mmd")
    mcopy = tool("mcopy")
    subprocess.run([mkfs, "-F", "32", "-n", "ANGELESP", str(image)],
                   check=True, stdout=subprocess.DEVNULL)
    subprocess.run([mmd, "-i", str(image), "::/EFI"], check=True)
    subprocess.run([mmd, "-i", str(image), "::/EFI/BOOT"], check=True)
    for rel, target in (
        ("EFI/BOOT/BOOTX64.EFI", "::/EFI/BOOT/BOOTX64.EFI"),
        ("EFI/BOOT/KERNEL.ELF", "::/EFI/BOOT/KERNEL.ELF"),
        ("WALL.BMP", "::/WALL.BMP"),
    ):
        src = source / rel
        if src.is_file():
            subprocess.run([mcopy, "-i", str(image), str(src), target], check=True)


def read_image_file(image: Path, mpath: str) -> bytes | None:
    result = subprocess.run([tool("mtype"), "-i", str(image), mpath],
                            capture_output=True)
    if result.returncode != 0:
        return None
    return result.stdout


class Run:
    def __init__(self, name: str, esp_image: Path, out_dir: Path, vars_src: Path,
                 qemu: str, ovmf_code: Path, read_only: bool,
                 keys: list[tuple[float, str]], screenshots: dict[str, str],
                 max_seconds: float = 50.0, drive_login: bool = True,
                 stop_after_jump: bool = False):
        self.name = name
        self.esp_image = esp_image
        self.out_dir = out_dir
        self.vars_src = vars_src
        self.qemu = qemu
        self.ovmf_code = ovmf_code
        self.read_only = read_only
        self.keys = keys  # (seconds after menu shown, qemu key name)
        self.screenshots = screenshots  # marker name -> png name
        self.max_seconds = max_seconds
        self.drive_login = drive_login
        self.stop_after_jump = stop_after_jump
        self.raw = bytearray()
        self.events: list[tuple[float, str]] = []
        self.measurements: dict[str, object] = {}
        self.menu_shown_at: float | None = None
        self.sent_prompts: dict[str, int] = {}
        self.proc: subprocess.Popen[bytes] | None = None
        self.monitor_sock: socket.socket | None = None
        self.monitor_path = out_dir / f"{name}-monitor.sock"
        self.vars_copy = out_dir / f"{name}-OVMF_VARS.fd"
        self.log_path = out_dir / f"{name}.log"
        self.t0 = 0.0

    def connect_monitor(self) -> None:
        if self.monitor_sock is not None:
            return
        if not self.monitor_path.exists():
            return
        try:
            sock = socket.socket(socket.AF_UNIX)
            sock.settimeout(1.0)
            sock.connect(str(self.monitor_path))
            try:
                sock.recv(4096)
            except OSError:
                pass
            self.monitor_sock = sock
        except OSError:
            self.monitor_sock = None

    def monitor(self, command: str) -> None:
        for _ in range(50):
            self.connect_monitor()
            if self.monitor_sock is not None:
                try:
                    self.monitor_sock.sendall(command.encode() + b"\n")
                    time.sleep(0.12)
                    return
                except OSError:
                    self.monitor_sock = None
            time.sleep(0.05)

    def send_stdin(self, text: str) -> None:
        if self.proc is None or self.proc.stdin is None:
            return
        try:
            self.proc.stdin.write(text.encode())
            self.proc.stdin.flush()
        except (BrokenPipeError, OSError):
            pass

    def screendump(self, png_name: str) -> None:
        ppm = self.out_dir / (Path(png_name).stem + ".ppm")
        self.monitor(f"screendump {ppm}")
        deadline = time.monotonic() + 3.0
        while time.monotonic() < deadline:
            if ppm.exists() and ppm.stat().st_size > 0:
                break
            time.sleep(0.05)
        if not ppm.exists():
            self.events.append((time.monotonic() - self.t0, f"ERROR screendump missing {ppm}"))
            return
        png = self.out_dir / png_name
        try:
            from PIL import Image  # type: ignore
            Image.open(ppm).save(png)
            ppm.unlink()
        except Exception as error:
            self.events.append((time.monotonic() - self.t0, f"WARN ppm->png failed: {error}"))

    def start(self) -> None:
        self.vars_copy.unlink(missing_ok=True)
        shutil.copyfile(self.vars_src, self.vars_copy)
        self.monitor_path.unlink(missing_ok=True)
        if self.read_only:
            # A writable IDE device cannot sit on a read-only node in QEMU;
            # virtio-blk accepts readonly=on and OVMF exposes its FAT volume.
            drive_args = [
                "-drive", f"if=none,id=esp,format=raw,file={self.esp_image},readonly=on",
                "-device", "virtio-blk-pci,drive=esp",
            ]
        else:
            drive_args = ["-drive", f"format=raw,file={self.esp_image}"]
        command = [
            self.qemu,
            "-machine", "q35",
            "-m", "512M",
            "-cpu", "max",
            "-smp", "1",
            "-vga", "std",
            "-display", "none",
            "-chardev", "stdio,id=con",
            "-device", "isa-serial,iobase=0x3f8,irq=4,chardev=con",
            "-no-reboot",
            "-drive", f"if=pflash,format=raw,readonly=on,file={self.ovmf_code}",
            "-drive", f"if=pflash,format=raw,file={self.vars_copy}",
            *drive_args,
            "-monitor", f"unix:{self.monitor_path},server=on,wait=off",
        ]
        self.t0 = time.monotonic()
        self.proc = subprocess.Popen(
            command,
            stdin=subprocess.PIPE,
            stdout=subprocess.PIPE,
            stderr=subprocess.STDOUT,
            bufsize=0,
        )
        assert self.proc.stdout is not None
        os.set_blocking(self.proc.stdout.fileno(), False)

    def text(self) -> str:
        return ANSI.sub("", self.raw.decode("utf-8", "replace")).replace("\r", "")

    def run_until_done(self) -> str:
        done_at: float | None = None
        shot_taken: set[str] = set()
        sent_markers: set[str] = set()
        key_index = 0
        version_sent = False
        files_ui_closed = False
        shell_seen_at: float | None = None
        max_deadline = time.monotonic() + self.max_seconds
        markers = (
            "[loader] bootmenu   shown",
            "[loader] boot mode",
            "[loader] bootmenu   preset",
            "[loader] bootmenu   choice",
            "[loader] bootmenu   saved",
            "[loader] bootmenu   save failed",
            "[loader] jump",
            "AngelOS! first boot",
            "Password set for",
            "angelos login: ",
            "Welcome, root.",
            "Kernel initialization successful.",
        )
        while time.monotonic() < max_deadline:
            now = time.monotonic()
            elapsed = now - self.t0
            try:
                chunk = os.read(self.proc.stdout.fileno(), 65536)  # type: ignore[union-attr]
            except (BlockingIOError, OSError):
                chunk = b""
            if chunk:
                self.raw.extend(chunk)
                text = self.text()
                for marker in markers:
                    if marker in text and marker not in sent_markers:
                        sent_markers.add(marker)
                        self.events.append((elapsed, marker))
                        if marker == "Kernel initialization successful.":
                            pass
                if self.menu_shown_at is None and "[loader] bootmenu   shown" in text:
                    self.menu_shown_at = elapsed
                    self.measurements["menu_shown_from_power_on_s"] = round(elapsed, 3)
                if "[loader] jump" in text and "jump_from_power_on_s" not in self.measurements:
                    self.measurements["jump_from_power_on_s"] = round(elapsed, 3)
                    if self.menu_shown_at is not None:
                        self.measurements["jump_after_menu_s"] = round(
                            elapsed - self.menu_shown_at, 3)
                    if self.stop_after_jump:
                        done_at = now + 0.15
                if self.drive_login:
                    if (not files_ui_closed
                            and "Kernel initialization successful." in text
                            and "validated | framebuffer yes" in text):
                        files_ui_closed = True
                        self.send_stdin("\x1b")
                        self.events.append((elapsed, "close Files window with ESC"))
                    for prompt, reply in (
                        ("New password: ", "angelos\r"),
                        ("Retype new password: ", "angelos\r"),
                        ("angelos login: ", "root\r"),
                        ("Password: ", "angelos\r"),
                    ):
                        count = text.count(prompt)
                        sent = self.sent_prompts.get(prompt, 0)
                        if count > sent:
                            self.sent_prompts[prompt] = count
                            self.send_stdin(reply)
                            self.events.append((elapsed, "reply " + reply.strip()))
                    if "Welcome, root." in text and shell_seen_at is None:
                        shell_seen_at = now
                    if shell_seen_at is not None and not version_sent and now - shell_seen_at > 0.4:
                        if "root@angelos:" in text and "#" in text.split("root@angelos:")[-1][:20]:
                            version_sent = True
                            self.send_stdin("version\r")
                            self.events.append((elapsed, "shell prompt input version"))
                            done_at = now + 1.0
            # time-based actions must run even when serial is quiet
            if self.menu_shown_at is not None:
                rel = elapsed - self.menu_shown_at
                if "menu" in self.screenshots and "menu" not in shot_taken and rel >= 0.35:
                    shot_taken.add("menu")
                    self.screendump(self.screenshots["menu"])
                    self.events.append((rel, "screendump menu"))
                while key_index < len(self.keys) and rel >= self.keys[key_index][0]:
                    _, key = self.keys[key_index]
                    self.monitor(f"sendkey {key}")
                    self.events.append((rel, f"sendkey {key}"))
                    key_index += 1
                if "shell" in self.screenshots and "shell" not in shot_taken and version_sent:
                    shot_taken.add("shell")
                    self.screendump(self.screenshots["shell"])
                    self.events.append((rel, "screendump shell"))
            if done_at is not None and now >= done_at:
                break
            try:
                select.select([self.proc.stdout], [], [], 0.02)
            except (ValueError, OSError):
                time.sleep(0.02)
        self.measurements["run_seconds"] = round(time.monotonic() - self.t0, 3)
        return self.text()

    def stop(self) -> None:
        if self.proc is not None:
            try:
                self.monitor("quit")
            except Exception:
                pass
            try:
                self.proc.wait(timeout=3)
            except subprocess.TimeoutExpired:
                self.proc.kill()
                try:
                    self.proc.wait(timeout=2)
                except subprocess.TimeoutExpired:
                    pass
            self.proc = None
        if self.monitor_sock is not None:
            try:
                self.monitor_sock.close()
            except OSError:
                pass
            self.monitor_sock = None
        self.vars_copy.unlink(missing_ok=True)
        self.monitor_path.unlink(missing_ok=True)

    def write_log(self, text: str) -> None:
        header = [
            f"# {self.name} serial log (ANSI control sequences removed)",
            f"# measurements: {json.dumps(self.measurements, sort_keys=True)}",
            f"# events: {json.dumps([(round(t, 3), e) for t, e in self.events])}",
            "",
        ]
        self.log_path.write_text("\n".join(header) + text, encoding="utf-8")


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--out", default=str(ROOT / "docs/media/boot-menu"))
    parser.add_argument("--only", default="1,2,3,4")
    parser.add_argument("--work", default=None)
    args = parser.parse_args()

    qemu = os.environ.get("ANGEL_QEMU", "")
    ovmf_code = os.environ.get("OVMF_CODE", "")
    ovmf_vars = os.environ.get("OVMF_VARS", "")
    if not (qemu and ovmf_code and ovmf_vars):
        print("[menu-proof] source scripts/emulator-env.sh first", file=sys.stderr)
        return 2
    source_esp = ROOT / "build/esp"
    if not (source_esp / "EFI/BOOT/BOOTX64.EFI").is_file():
        print("[menu-proof] build/esp missing; run scripts/build.sh", file=sys.stderr)
        return 2
    out_dir = Path(args.out)
    out_dir.mkdir(parents=True, exist_ok=True)
    work = Path(args.work) if args.work else Path("/tmp/angel-menu-proof")
    work.mkdir(parents=True, exist_ok=True)
    only = {part.strip() for part in args.only.split(",")}
    results: dict[str, object] = {}

    def run_case(case: str, name: str, image: Path, read_only: bool,
                 keys: list[tuple[float, str]], screenshots: dict[str, str],
                 drive_login: bool = True, stop_after_jump: bool = False) -> str:
        run = Run(name, image, out_dir, Path(ovmf_vars), qemu, Path(ovmf_code),
                  read_only, keys, screenshots, drive_login=drive_login,
                  stop_after_jump=stop_after_jump)
        run.start()
        try:
            text = run.run_until_done()
        finally:
            run.stop()
        run.write_log(text)
        results[case] = {
            "log": str(run.log_path.relative_to(ROOT)) if run.log_path.is_relative_to(ROOT) else str(run.log_path),
            "measurements": run.measurements,
            "events": [(round(t, 3), e) for t, e in run.events],
        }
        print(f"[menu-proof] {name}: {json.dumps(run.measurements, sort_keys=True)}")
        return text

    if "1" in only:
        image = work / "run1.img"
        make_esp_image(image, source_esp)
        text = run_case("1", "run1", image, False, [],
                        {"menu": "run1-menu.png", "shell": "run1-shell.png"})
        results["1"]["checks"] = {
            "normal_choice": "choice  normal" in text and "countdown expired" in text,
            "kernel_reached": "Kernel initialization successful." in text,
            "shell_prompt": "root@angelos:" in text,
        }
        results["1"]["config_created"] = read_image_file(
            image, "::/EFI/BOOT/ANGELBOOT.CFG") is not None

    if "2" in only:
        image = work / "run2.img"
        make_esp_image(image, source_esp)
        text = run_case("2", "run2", image, False, [(0.6, "3")],
                        {"menu": "run2-menu.png"})
        results["2"]["checks"] = {
            "serial_mode": "boot mode  serial-console" in text,
            "framebuffer_unused": "framebuffer unused for serial console mode" in text,
            "kernel_no_framebuffer": "framebuffer none" in text,
            "kernel_reached": "Kernel initialization successful." in text,
        }
        cfg = read_image_file(image, "::/EFI/BOOT/ANGELBOOT.CFG")
        results["2"]["config"] = cfg.decode("utf-8", "replace") if cfg is not None else None

    if "3" in only:
        image = work / "run3.img"
        make_esp_image(image, source_esp)
        # Exercise arrow keys and Enter: Down selects "AngelOS, no splash".
        text1 = run_case("3a", "run3a", image, False, [(0.6, "down"), (0.9, "ret")],
                         {"menu": "run3a-menu-nosplash.png"},
                         drive_login=False, stop_after_jump=True)
        cfg = read_image_file(image, "::/EFI/BOOT/ANGELBOOT.CFG")
        results["3a"]["checks"] = {
            "selected_no_splash": "choice  no-splash" in text1,
            "saved": "saved   no-splash to ANGELBOOT.CFG" in text1,
        }
        results["3a"]["config"] = cfg.decode("utf-8", "replace") if cfg is not None else None
        time.sleep(0.5)
        text2 = run_case("3b", "run3b", image, False, [],
                         {"menu": "run3b-remembered-menu.png"})
        results["3b"]["checks"] = {
            "preset_remembered": "preset  no-splash (remembered in ANGELBOOT.CFG)" in text2,
            "remembered_choice": "choice  no-splash" in text2 and "remembered preset" in text2,
            "no_key_needed": "countdown expired" not in text2,
            "kernel_reached": "Kernel initialization successful." in text2,
            "shell_prompt": "root@angelos:" in text2,
        }

    if "4" in only:
        image = work / "run4.img"
        make_esp_image(image, source_esp)
        before = image.read_bytes()
        text = run_case("4", "run4", image, True, [(0.6, "2")],
                        {"menu": "run4-menu.png"})
        results["4"]["checks"] = {
            "save_failed": "save failed" in text,
            "chosen_entry_started": "choice  no-splash" in text,
            "kernel_reached": "Kernel initialization successful." in text,
            "shell_prompt": "root@angelos:" in text,
            "config_not_written": read_image_file(image, "::/EFI/BOOT/ANGELBOOT.CFG") is None,
            "image_unchanged": image.read_bytes() == before,
        }

    summary_path = out_dir / "proof-summary.json"
    summary_path.write_text(json.dumps(results, indent=2, sort_keys=True) + "\n",
                            encoding="utf-8")
    print(json.dumps(results, indent=2, sort_keys=True))
    print(f"[menu-proof] summary: {summary_path}")
    failed = 0
    for case, data in sorted(results.items()):
        for check, ok in sorted(data.get("checks", {}).items()):
            if not ok:
                print(f"[menu-proof] FAIL {case}.{check}", file=sys.stderr)
                failed += 1
    if failed:
        return 1
    print("[menu-proof] PASS - all four cases match the boot menu rules")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
