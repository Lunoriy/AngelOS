#!/usr/bin/env python3
"""P8 proof: native bochs-display outputs, hotplug, HID report tablet and screenshots.

Run through scripts/test-p8-display.sh so QEMU, OVMF and the ESP are ready.
The 12 PNG frames are written to docs/media/screens/p8-*.png.
"""
import atexit, json, os, shutil, socket, struct, subprocess, sys, threading, time
from pathlib import Path

ROOT = str(Path(__file__).resolve().parents[1])
SHOTS = ROOT + "/docs/media/screens"
os.makedirs(SHOTS, exist_ok=True)
sock = ROOT + "/build/p8-proof-qmp.sock"
if os.path.exists(sock): os.unlink(sock)
vars_path = ROOT + "/build/OVMF_VARS_p8.fd"
shutil.copyfile(os.environ["OVMF_VARS"], vars_path)
log_path = ROOT + "/build/p8-proof.log"
open(log_path, "wb").close()
qemu = os.environ["ANGEL_QEMU"]
args = [qemu, "-machine", "q35", "-m", "512M", "-cpu", "max", "-smp", "1",
        "-display", "none", "-vga", "none",
        "-monitor", "none", "-serial", "none", "-parallel", "none",
        "-global", "ICH9-LPC.acpi-pci-hotplug-with-bridge-support=off",
        "-device", "bochs-display,id=disp0,xres=1280,yres=800,edid=on",
        "-device", "pcie-root-port,id=rp1,chassis=1,slot=1",
        "-device", "pcie-root-port,id=rp2,chassis=2,slot=2",
        "-device", "qemu-xhci,id=xhci0",
        "-device", "usb-tablet,id=tablet,bus=xhci0.0",
        "-chardev", "stdio,id=con", "-device", "isa-serial,iobase=0x3f8,irq=4,chardev=con",
        "-no-reboot",
        "-drive", "if=pflash,format=raw,readonly=on,file=" + os.environ["OVMF_CODE"],
        "-drive", "if=pflash,format=raw,file=" + vars_path,
        "-drive", "format=raw,file=fat:rw:" + ROOT + "/build/esp",
        "-qmp", "unix:" + sock + ",server=on,wait=off"]
p = subprocess.Popen(args, stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.STDOUT)
atexit.register(lambda: p.poll() is None and p.kill())
serial_buffer = bytearray()
serial_lock = threading.Lock()

def serial_reader():
    while True:
        try:
            chunk = os.read(p.stdout.fileno(), 4096)
        except OSError:
            break
        if not chunk:
            break
        with serial_lock:
            serial_buffer.extend(chunk)
        with open(log_path, "ab") as sink:
            sink.write(chunk)

threading.Thread(target=serial_reader, daemon=True).start()

def serial(text):
    p.stdin.write(text.encode()); p.stdin.flush()

def wait_log(marker, timeout=60, after=0):
    end = time.time() + timeout
    needle = marker.encode()
    while time.time() < end:
        with serial_lock:
            chunk = bytes(serial_buffer[after:])
        if needle in chunk:
            return True
        time.sleep(0.2)
    return False

def log_pos():
    with serial_lock:
        return len(serial_buffer)

def wait_prompt(timeout=70):
    end = time.time() + timeout
    while time.time() < end:
        with serial_lock:
            data = bytes(serial_buffer).replace(b"\x00", b"")
        if b"root@angelos:/root#" in data:
            return True
        time.sleep(0.2)
    return False

if not wait_log("New password:", 45) and not wait_log("angelos login:", 1):
    print("NO LOGIN PROMPT", file=sys.stderr)
    p.kill(); sys.exit(1)
time.sleep(0.5)
serial("angelos\r"); time.sleep(2)
serial("angelos\r"); time.sleep(2)
serial("root\r"); time.sleep(1)
serial("angelos\r")
if not wait_prompt(20):
    print("NO SHELL PROMPT", file=sys.stderr)
    p.kill(); sys.exit(1)
time.sleep(1)

def qmp_connect():
    for _ in range(100):
        try:
            s = socket.socket(socket.AF_UNIX); s.settimeout(5); s.connect(sock)
            f = s.makefile("rwb")
            f.readline()
            f.write(json.dumps({"execute": "qmp_capabilities", "id": 1}).encode() + b"\n"); f.flush()
            while True:
                msg = json.loads(f.readline())
                if msg.get("id") == 1 or "error" in msg:
                    return s, f
        except OSError:
            time.sleep(0.1)
    raise SystemExit("no qmp")

def qmp_cmd(f, seq, name, args=None):
    req = {"execute": name, "id": seq}
    if args is not None: req["arguments"] = args
    f.write(json.dumps(req).encode() + b"\n"); f.flush()
    while True:
        try:
            line = f.readline()
        except OSError as e:
            tail = ""
            try:
                with open(log_path, "rb") as lh:
                    tail = lh.read()[-1200:].decode("utf-8", "replace")
            except OSError:
                pass
            raise SystemExit(f"qmp {name} connection error: {e} (qemu rc={p.poll()})\n--- serial tail ---\n{tail}")
        if not line: raise SystemExit("qmp closed")
        msg = json.loads(line)
        if "event" in msg:
            print("EVENT", msg["event"], msg.get("data"), file=sys.stderr, flush=True)
            continue
        return msg

def shot(f, seq, path, device=None):
    args = {"filename": path, "format": "png"}
    if device:
        args["device"] = device
    r = qmp_cmd(f, seq, "screendump", args)
    if "error" in r:
        raise SystemExit("screendump failed: " + str(r))
    with open(path, "rb") as fh:
        head = fh.read(24)
    if head[:8] != b"\x89PNG\r\n\x1a\n":
        raise SystemExit("not a PNG: " + path)
    width, height = struct.unpack(">II", head[16:24])
    print(f"SHOT {os.path.basename(path)} {width}x{height}", flush=True)
    return width, height

def shell(cmd, wait=2.0, marker=None, timeout=12):
    before = log_pos()
    serial(cmd + "\r")
    if marker is not None:
        if not wait_log(marker, timeout, after=before):
            raise SystemExit("missing log marker: " + marker)
    time.sleep(wait)

seq = 10
s, f = qmp_connect()

# 1. Primary native bochs output, 1280x800.
shell("gfx output", marker="[ gfx ] output", timeout=8)
time.sleep(1)
shot(f, seq, SHOTS + "/p8-01-primary-native-1280x800.png"); seq += 1

# 2. Native mode switch on the primary: 1280x800 -> 1024x768 -> 1280x800.
shell("gfx mode 0 1024 768", marker="1024x768", timeout=15)
time.sleep(1)
if shot(f, seq, SHOTS + "/p8-02-primary-mode-1024x768.png")[0] != 1024:
    raise SystemExit("primary mode switch not visible")
seq += 1
shell("gfx mode 0 1280 800", marker="1280x800", timeout=15)
time.sleep(1)
shot(f, seq, SHOTS + "/p8-03-primary-back-1280x800.png"); seq += 1

# 3. Hotplug the secondary output on rp1 at 1024x768.
print("ADD", qmp_cmd(f, seq, "device_add", {"driver": "bochs-display", "id": "sec", "bus": "rp1", "xres": 1024, "yres": 768, "edid": "on"}), file=sys.stderr); seq += 1
before = log_pos()
if not wait_log("connected id 1", 18, after=before):
    raise SystemExit("hotplug add not seen")
shell("gfx output", marker="canvas 2304x800", timeout=10)
time.sleep(1)
shot(f, seq, SHOTS + "/p8-04-dual-primary-1280x800.png"); seq += 1
w, h = shot(f, seq, SHOTS + "/p8-05-secondary-1024x768.png", "sec"); seq += 1
if (w, h) != (1024, 768):
    raise SystemExit(f"secondary initial mode unexpected: {w}x{h}")

# 4. Mode switch the secondary to 1280x800 (native bochs driver readback).
shell("gfx mode 1 1280 800", marker="readback ok", timeout=15)
time.sleep(1)
w, h = shot(f, seq, SHOTS + "/p8-06-secondary-1280x800.png", "sec"); seq += 1
if (w, h) != (1280, 800):
    raise SystemExit(f"secondary 1280x800 mode not visible: {w}x{h}")
shot(f, seq, SHOTS + "/p8-07-dual-primary-1280x800.png"); seq += 1

# 5. Real report-protocol HID tablet: move over the secondary output and click.
# Canvas is 2560x800; the tablet range is 0..32767 in both axes.
tx = int(0.75 * 32767)
ty = int(0.5 * 32767)
before = log_pos()
print("TABLET", qmp_cmd(f, seq, "input-send-event", {"events": [
    {"type": "abs", "data": {"axis": "x", "value": tx}},
    {"type": "abs", "data": {"axis": "y", "value": ty}},
]}), file=sys.stderr); seq += 1
time.sleep(0.4)
qmp_cmd(f, seq, "input-send-event", {"events": [
    {"type": "btn", "data": {"down": True, "button": "left"}},
]}); seq += 1
time.sleep(0.2)
qmp_cmd(f, seq, "input-send-event", {"events": [
    {"type": "btn", "data": {"down": False, "button": "left"}},
]}); seq += 1
if not wait_log("absolute pointer", 6, after=before):
    raise SystemExit("tablet click not seen")
time.sleep(1)
before = log_pos()
shell("gfx output", marker="active id 1", timeout=10)
time.sleep(1)
shot(f, seq, SHOTS + "/p8-08-secondary-active-1280x800.png", "sec"); seq += 1
shot(f, seq, SHOTS + "/p8-09-primary-while-secondary-active-1280x800.png"); seq += 1

# 6. Unplug the secondary: output disappears, workspaces migrate, primary stays.
print("DEL", qmp_cmd(f, seq, "device_del", {"id": "sec"}), file=sys.stderr); seq += 1
before = log_pos()
if not wait_log("disconnected id 1", 18, after=before):
    raise SystemExit("hotplug unplug not seen")
before = log_pos()
shell("gfx output", marker="canvas 1280x800", timeout=10)
if not wait_log("active id 0", 8, after=before):
    raise SystemExit("active output did not return to primary")
time.sleep(1)
shot(f, seq, SHOTS + "/p8-10-after-unplug-1280x800.png"); seq += 1

# 7. Replug on rp2: output id1 and its 1280x800 mode come back, focus stays 0.
print("READD", qmp_cmd(f, seq, "device_add", {"driver": "bochs-display", "id": "sec2", "bus": "rp2", "xres": 1024, "yres": 768, "edid": "on"}), file=sys.stderr); seq += 1
before = log_pos()
if not wait_log("connected id 1", 18, after=before):
    raise SystemExit("hotplug replug not seen")
before = log_pos()
shell("gfx output", marker="canvas 2560x800", timeout=10)
if not wait_log("active id 0", 8, after=before):
    raise SystemExit("replug stole the active output")
time.sleep(1)
w, h = shot(f, seq, SHOTS + "/p8-11-secondary-restored-1280x800.png", "sec2"); seq += 1
if (w, h) != (1280, 800):
    raise SystemExit(f"restored secondary mode not visible: {w}x{h}")
shot(f, seq, SHOTS + "/p8-12-dual-restored-1280x800.png"); seq += 1

shell("gfx output", marker="active id 0", timeout=10)
try:
    p.stdin.close()
except Exception:
    pass
s.close()
try:
    p.wait(timeout=5)
except Exception:
    p.kill()
with serial_lock:
    data = bytes(serial_buffer).replace(b"\x00", b"").decode("utf-8", "replace")
for line in data.replace("\r", "\n").splitlines():
    if any(k in line for k in ("[ xhci ] report", "xhci ] hid", "mouse]", "gfx ] output", "gfx ] hotplug", "gfx ] mode")):
        print(line)
print("P8 PROOF OK")
