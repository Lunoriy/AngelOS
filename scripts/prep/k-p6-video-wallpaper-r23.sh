#!/usr/bin/env bash
# Merge p6-video-wallpaper onto main: apply both branch commits, resolve the
# conflicts by content, and drop this helper before the prep commit.
set -euo pipefail
BASE="$(git rev-parse HEAD)"
git checkout -q HEAD -- build/gates.txt
git fetch -q origin p6-video-wallpaper
git cherry-pick -n b3c9b8d155669b46c9a3eb2a5c9179b5bc9dbbfe || true
unmerged="$(git diff --name-only --diff-filter=U | sort | tr '\n' ' ')"
if [ "$unmerged" != "CHANGELOG.md build/gates.txt kernel/src/wallpaper/boot.rs " ]; then
  echo "unexpected conflicts after b3c9b8d: $unmerged" >&2
  exit 1
fi
python3 - <<'PY'
import pathlib, re
pat = re.compile(r'^<<<<<<< [^\n]*\n(.*?)^=======\n(.*?)^>>>>>>> [^\n]*\n', re.S | re.M)
def resolve(path, fn, expect=1):
    p = pathlib.Path(path)
    s = p.read_text()
    s2, n = pat.subn(lambda m: fn(m.group(1), m.group(2)), s)
    if n != expect or '<<<<<<<' in s2 or '>>>>>>>' in s2:
        raise SystemExit(f'bad conflict state in {path}, blocks={n}')
    p.write_text(s2)
resolve('CHANGELOG.md', lambda o, t: o + t)
resolve('build/gates.txt', lambda o, t: o)
def boot(o, t):
    if 'invalidate_all' not in o or 'DESKTOP_SURFACE' not in t:
        raise SystemExit('unexpected wallpaper boot conflict sides')
    return '    compositor.invalidate_all();\n    unsafe { *core::ptr::addr_of_mut!(DESKTOP_SURFACE) = Some(id); }\n    // Keep the native boot owner visible until the login handoff.\n'
resolve('kernel/src/wallpaper/boot.rs', boot)
p = pathlib.Path('kernel/src/wallpaper/boot.rs')
s = p.read_text()
needle = 'use super::{decode_bmp, fit_to_screen, WALLPAPER_FILE};\n'
if needle not in s:
    raise SystemExit('expected boot wallpaper import line')
if 'use super::static_pixel;' not in s:
    s = s.replace(needle, needle + 'use super::static_pixel;\n', 1)
old = '''fn set_desktop(id: u32) {
    // SAFETY: single writer, the shell thread that owns the compositor.
    unsafe {
        *core::ptr::addr_of_mut!(DESKTOP) = Some(id);
    }
}
'''
if old not in s:
    raise SystemExit('expected set_desktop body')
new = '''fn set_desktop(id: u32) {
    // SAFETY: single writer, the shell thread that owns the compositor.
    unsafe {
        *core::ptr::addr_of_mut!(DESKTOP) = Some(id);
        *core::ptr::addr_of_mut!(DESKTOP_SURFACE) = Some(id);
    }
}
'''
s = s.replace(old, new, 1)
p.write_text(s)
PY
git add -A
git commit -q -m 'temp p6 first commit'
git cherry-pick -n edcbaa96d8ec264f760cb783cce55da8ce19d672 || true
unmerged="$(git diff --name-only --diff-filter=U | sort | tr '\n' ' ')"
if [ "$unmerged" != "CHANGELOG.md build/gates.txt kernel/src/elf.rs kernel/src/syscall.rs kernel/src/user.rs scripts/build-user.sh user/runtime.h " ]; then
  echo "unexpected conflicts after edcbaa96: $unmerged" >&2
  exit 1
fi
python3 - <<'PY'
import pathlib, re
pat = re.compile(r'^<<<<<<< [^\n]*\n(.*?)^=======\n(.*?)^>>>>>>> [^\n]*\n', re.S | re.M)
def resolve(path, fn, expect=1):
    p = pathlib.Path(path)
    s = p.read_text()
    s2, n = pat.subn(lambda m: fn(m.group(1), m.group(2)), s)
    if n != expect or '<<<<<<<' in s2 or '>>>>>>>' in s2:
        raise SystemExit(f'bad conflict state in {path}, blocks={n}')
    p.write_text(s2)
resolve('build/gates.txt', lambda o, t: o)
def changelog(o, t):
    lines = [ln for ln in o.splitlines(keepends=True) if not ln.startswith('- Desktop graphics:')]
    return ''.join(lines) + t
resolve('CHANGELOG.md', changelog)
resolve('kernel/src/elf.rs', lambda o, t: o + t)
p = pathlib.Path('kernel/src/syscall.rs')
s = p.read_text()
blocks = list(pat.finditer(s))
if len(blocks) != 2:
    raise SystemExit(f'expected 2 syscall blocks, got {len(blocks)}')
out = []
last = 0
for idx, m in enumerate(blocks):
    out.append(s[last:m.start()])
    o, t = m.group(1), m.group(2)
    if idx == 0:
        if 'SYS_PIPE' not in o:
            raise SystemExit('unexpected syscall constants conflict')
        out.append(o + 'pub const SYS_VIDEO_FRAME: u64 = 29;\npub const SYS_VIDEO_FAIL: u64 = 30;\n')
    else:
        start = t.index('        SYS_VIDEO_FRAME => {')
        end = t.index('        SYS_KILL => {')
        out.append(t[start:end])
    last = m.end()
out.append(s[last:])
p.write_text(''.join(out))
resolve('kernel/src/user.rs', lambda o, t: o + t)
combined = 'for app in hello info id memtest syscall_test spawn_test multi ush ps fault stackoverflow isolation_child isolation sysbench ring kernelaccess codewrite sleepyield exitcode exitstatus args argspawn python permtest ipc_test ipc_probe ipc_crash ipc_peer ipc_exchange ipc_net_probe video_attacker; do\n'
resolve('scripts/build-user.sh', lambda o, t: combined)
def runtime_h(o, t):
    if 'SYS_IPC 28' not in o:
        raise SystemExit('expected SYS_IPC 28 in runtime conflict')
    return '#define SYS_IPC 28\n#define SYS_VIDEO_FRAME 29\n#define SYS_VIDEO_FAIL 30\n'
resolve('user/runtime.h', runtime_h)
PY
git add -A
git reset --soft "$BASE"
rm -f scripts/prep/k-p6-video-wallpaper-r23.sh
