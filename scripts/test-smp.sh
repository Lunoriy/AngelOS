#!/usr/bin/env bash
# Headless SMP proof: QEMU -smp 4 (APs + ring-3 processes on every CPU,
# cpus command, clean ACPI shutdown) and QEMU -smp 1 (single-CPU fallback,
# clean reboot). Saves the cleaned serial logs and a screenshot.
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
# shellcheck source=scripts/emulator-env.sh
. "$ROOT/scripts/emulator-env.sh"
export ANGEL_QEMU OVMF_CODE OVMF_VARS
export SMP_OUT_DIR="${SMP_OUT_DIR:-$ROOT/docs/images}"

# The Python driver is kept inline so the proof is one repeatable command.
python3 - "$ROOT" <<'PY'
import os, re, shutil, socket, struct, subprocess, sys, threading, time, zlib

ROOT = sys.argv[1]
QEMU = os.environ["ANGEL_QEMU"]
OVMF_CODE = os.environ["OVMF_CODE"]
OVMF_VARS = os.environ["OVMF_VARS"]
OUT_DIR = os.environ["SMP_OUT_DIR"]
os.makedirs(OUT_DIR, exist_ok=True)
ANSI = re.compile(r"\x1b\[[0-9;?]*[ -/]*[@-~]")
PROMPT = r"root@angelos:(?:~|/root)# "

def check(condition, message):
    if not condition:
        raise AssertionError(message)
    print(f"[smp-proof] PASS  {message}")

class Vm:
    def __init__(self, cpus):
        self.cpus = cpus
        self.buf = bytearray()
        self.lock = threading.Lock()
        self.cursor = 0
        self.esp = f"{ROOT}/build/smp-esp-{cpus}"
        shutil.rmtree(self.esp, ignore_errors=True)
        shutil.copytree(f"{ROOT}/build/esp", self.esp)
        vars_path = f"{ROOT}/build/smp-vars-{cpus}.fd"
        shutil.copyfile(OVMF_VARS, vars_path)
        self.monitor_path = f"{ROOT}/build/smp-mon-{cpus}.sock"
        if os.path.exists(self.monitor_path):
            os.unlink(self.monitor_path)
        self.raw_path = f"{ROOT}/build/smp-{cpus}cpu-raw.log"
        self.raw = open(self.raw_path, "wb")
        cmd = [
            QEMU, "-machine", "q35", "-m", "512M", "-cpu", "max",
            "-smp", str(cpus), "-display", "none", "-vga", "std",
            "-netdev", "user,id=net0",
            "-device", "e1000,netdev=net0,mac=52:54:00:12:34:56",
            "-chardev", "stdio,id=con",
            "-device", "isa-serial,iobase=0x3f8,irq=4,chardev=con",
            "-no-reboot",
            "-drive", f"if=pflash,format=raw,readonly=on,file={OVMF_CODE}",
            "-drive", f"if=pflash,format=raw,file={vars_path}",
            "-drive", f"format=raw,file=fat:rw:{self.esp}",
            "-monitor", f"unix:{self.monitor_path},server=on,wait=off",
        ]
        self.proc = subprocess.Popen(
            cmd, stdin=subprocess.PIPE, stdout=subprocess.PIPE,
            stderr=subprocess.STDOUT, cwd=ROOT,
        )
        self.thread = threading.Thread(target=self._reader, daemon=True)
        self.thread.start()

    def _reader(self):
        fd = self.proc.stdout.fileno()
        while True:
            chunk = os.read(fd, 4096)
            if not chunk:
                break
            with self.lock:
                self.buf.extend(chunk)
            self.raw.write(chunk)
            self.raw.flush()

    def text(self):
        with self.lock:
            raw = bytes(self.buf)
        return ANSI.sub("", raw.decode("utf-8", "replace").replace("\r\n", "\n"))

    def wait(self, pattern, timeout=120):
        rx = re.compile(pattern)
        deadline = time.time() + timeout
        while time.time() < deadline:
            text = self.text()
            match = rx.search(text, self.cursor)
            if match:
                self.cursor = match.end()
                return match
            time.sleep(0.05)
        tail = self.text()[-1800:]
        raise RuntimeError(f"-smp {self.cpus}: timeout waiting for {pattern!r}\n--- tail ---\n{tail}")

    def send(self, line):
        self.proc.stdin.write((line + "\r").encode())
        self.proc.stdin.flush()

    def command(self, line, timeout=30):
        mark = self.cursor
        self.send(line)
        self.wait(PROMPT, timeout)
        return self.text()[mark:self.cursor]

    def monitor(self, command):
        for _ in range(60):
            try:
                sock = socket.socket(socket.AF_UNIX)
                sock.settimeout(2)
                sock.connect(self.monitor_path)
                try:
                    sock.recv(4096)
                except OSError:
                    pass
                sock.sendall(command.encode() + b"\n")
                time.sleep(0.3)
                try:
                    sock.recv(4096)
                except OSError:
                    pass
                sock.close()
                return
            except OSError:
                time.sleep(0.1)
        raise RuntimeError("QEMU monitor socket unavailable")

    def login(self):
        match = self.wait(r"New password: |angelos login: ", 180)
        if match.group(0).startswith("New"):
            self.send("angelos")
            self.wait(r"Retype new password: ", 60)
            self.send("angelos")
            self.wait(r"Password set for root\.", 120)
            self.wait(r"angelos login: ", 60)
        self.send("root")
        self.wait(r"Password: ", 60)
        self.send("angelos")
        self.wait(PROMPT, 120)

    def finish(self):
        try:
            if self.proc.poll() is None:
                self.proc.kill()
            self.proc.wait(timeout=5)
        except Exception:
            pass
        try:
            self.raw.close()
        except Exception:
            pass

    def save_log(self, path):
        clean = self.text()
        with open(path, "w", encoding="utf-8") as handle:
            handle.write(clean)
        return clean

def ppm_to_png(ppm_path, png_path):
    data = open(ppm_path, "rb").read()
    if data[:2] != b"P6":
        raise RuntimeError("screendump is not a binary PPM")
    index = 2
    tokens = []
    while len(tokens) < 3:
        while index < len(data) and data[index:index + 1].isspace():
            index += 1
        if data[index:index + 1] == b"#":
            while index < len(data) and data[index:index + 1] != b"\n":
                index += 1
            continue
        start = index
        while index < len(data) and not data[index:index + 1].isspace():
            index += 1
        tokens.append(int(data[start:index]))
    if index < len(data) and data[index:index + 1].isspace():
        index += 1
    width, height, max_value = tokens
    if max_value != 255:
        raise RuntimeError(f"unsupported PPM max value {max_value}")
    pixels = data[index:index + width * height * 3]
    if len(pixels) != width * height * 3:
        raise RuntimeError("truncated PPM payload")
    raw = bytearray()
    stride = width * 3
    for y in range(height):
        raw.append(0)
        raw.extend(pixels[y * stride:(y + 1) * stride])

    def chunk(tag, payload):
        return (
            struct.pack(">I", len(payload)) + tag + payload
            + struct.pack(">I", zlib.crc32(tag + payload) & 0xFFFFFFFF)
        )

    png = (
        b"\x89PNG\r\n\x1a\n"
        + chunk(b"IHDR", struct.pack(">IIBBBBB", width, height, 8, 2, 0, 0, 0))
        + chunk(b"IDAT", zlib.compress(bytes(raw), 6))
        + chunk(b"IEND", b"")
    )
    with open(png_path, "wb") as handle:
        handle.write(png)
    return width, height, len(png)

def parse_cpus(segment, expected, require_runs=True):
    rows = re.findall(
        r"\[cpus\] cpu (\d+)\s+apic\s+(\d+)\s+\|\s+(boot|app)\s+\|\s+processes\s+(\d+)",
        segment,
    )
    parsed = [(int(cpu), int(apic), role, int(procs)) for cpu, apic, role, procs in rows]
    check(
        len(parsed) == expected,
        f"{expected} online CPUs listed by cpus",
    )
    for cpu, apic, role, procs in parsed:
        if require_runs:
            check(procs > 0, f"CPU {cpu} (APIC {apic}, {role}) ran {procs} process dispatches")
    return parsed

vm4 = Vm(4)
vm1 = Vm(1)
try:
    # ---- -smp 4 ----
    vm4.login()
    log4 = vm4.text()
    check("4 discovered | BSP apic 0 | APs online 3/3" in log4, "boot discovered 4 CPUs and brought 3 APs online")
    check(re.search(r"\[ smp \] online\s+4 CPUs online \| boot CPU apic 0 \| 3 AP\(s\) scheduling", log4) is not None,
          "boot printed '4 CPUs online'")

    segment = vm4.command("cpus", 10)
    parse_cpus(segment, 4, require_runs=False)

    segment = vm4.command("smp test", 30)
    check("PASS" in segment and segment.count("PASS") >= 3, "smp test: parallel, alloc and IPI all PASS")
    check("resched 3/3, wake 3/3, tlb 3/3 ack" in segment, "IPI delivery on all 3 APs")

    segment = vm4.command("user parallel", 30)
    check(re.search(r"\[user\] parallel\s+4 CPUs, 4/4 exited, peak 4 users, \d+ ms: PASS", segment) is not None,
          "ring-3 user parallel ran on all 4 CPUs")

    segment = vm4.command("cpus", 10)
    rows = parse_cpus(segment, 4)
    check(sorted(row[0] for row in rows) == [0, 1, 2, 3], "cpus lists CPU 0, 1, 2, 3")
    check(sorted(row[1] for row in rows) == [0, 1, 2, 3], "cpus lists APIC IDs 0, 1, 2, 3")
    check(all(role == "app" for cpu, _, role, _ in rows if cpu != 0), "AP rows are marked app, BSP is boot")

    segment = vm4.command("sched test", 30)
    check(re.search(r"\[sched\] threads\s+4 CPUs, 4/4 exited.*: PASS", segment) is not None,
          "scheduler ran test threads on 4 CPUs")
    segment = vm4.command("sched steal", 30)
    check(re.search(r"\[sched\] steal\s+4 CPUs, 8/8 done, [1-9]\d* stolen.*: PASS", segment) is not None,
          "work stealing moved threads on 4 CPUs")

    segment = vm4.command("cpus", 10)
    parse_cpus(segment, 4)
    ppm = f"{ROOT}/build/smp-4cpu-screen.ppm"
    if os.path.exists(ppm):
        os.unlink(ppm)
    vm4.monitor(f"screendump {ppm}")
    deadline = time.time() + 10
    while time.time() < deadline and (not os.path.exists(ppm) or os.path.getsize(ppm) < 100):
        time.sleep(0.1)
    check(os.path.exists(ppm) and os.path.getsize(ppm) >= 100, "QEMU screendump captured the -smp 4 desktop/shell")
    width, height, png_bytes = ppm_to_png(ppm, f"{OUT_DIR}/smp-4cpu.png")
    check(width >= 640 and height >= 400 and png_bytes > 1000,
          f"screenshot saved to docs/images/smp-4cpu.png ({width}x{height}, {png_bytes} bytes)")

    mark = vm4.cursor
    vm4.send("poweroff -y")
    vm4.wait(r"\[ pm\s+\] power\s+S5 ->", 30)
    deadline = time.time() + 30
    while time.time() < deadline and vm4.proc.poll() is None:
        time.sleep(0.1)
    check(vm4.proc.poll() is not None, "ACPI S5 poweroff made QEMU exit")
    time.sleep(0.5)
    log4 = vm4.save_log(f"{OUT_DIR}/smp-4cpu-serial.log")
    check("4 CPUs online" in log4 and "[cpus] cpu 3" in log4 and "S5 ->" in log4,
          "saved docs/images/smp-4cpu-serial.log")
    print("[smp-proof] -smp 4 summary: " + " | ".join(
        f"CPU {cpu} APIC {apic} {role} processes={procs}"
        for cpu, apic, role, procs in rows
    ))

    # ---- -smp 1 ----
    vm1.login()
    log1 = vm1.text()
    check("1 discovered | BSP apic 0 | APs online 0/0" in log1, "boot with one CPU reports 0 APs online")
    check(re.search(r"\[ smp \] online\s+1 CPU online \| single-CPU fallback \| boot CPU apic 0", log1) is not None,
          "boot printed single-CPU fallback")

    segment = vm1.command("cpus", 10)
    rows1 = parse_cpus(segment, 1)
    check(rows1[0][0] == 0 and rows1[0][1] == 0 and rows1[0][2] == "boot",
          "cpus lists only boot CPU 0 with APIC 0")

    segment = vm1.command("sched test", 30)
    check(re.search(r"\[sched\] threads\s+1 CPUs, 1/1 exited.*: PASS", segment) is not None,
          "single-CPU scheduler test passed on the BSP")

    vm1.send("reboot -y")
    vm1.wait(r"\[ pm\s+\] power\s+reboot requested", 20)
    deadline = time.time() + 20
    while time.time() < deadline and vm1.proc.poll() is None:
        time.sleep(0.1)
    check(vm1.proc.poll() is not None, "reboot made QEMU exit with -no-reboot")
    time.sleep(0.3)
    log1 = vm1.save_log(f"{OUT_DIR}/smp-1cpu-serial.log")
    check("1 CPU online" in log1 and "[cpus] cpu 0" in log1 and "reboot requested" in log1,
          "saved docs/images/smp-1cpu-serial.log")
    print("[smp-proof] -smp 1 summary: " + " | ".join(
        f"CPU {cpu} APIC {apic} {role} processes={procs}"
        for cpu, apic, role, procs in rows1
    ))
    print("[smp-proof] ALL CHECKS PASSED")
finally:
    vm4.finish()
    vm1.finish()
PY
