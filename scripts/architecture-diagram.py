#!/usr/bin/env python3
"""Draw the AngelOS wiring diagram.

Run it from the repository root:

    python3 scripts/architecture-diagram.py

It writes docs/images/architecture-wiring.svg. Add --print-table to print the
Markdown table used in the README, so the picture and the table cannot drift.

What the picture means
----------------------
A box is one module or file group. The path under the title is the file that
the box describes. The one-line text in the middle says what that file does.

An arrow is a call or a data path that exists in the code. The label on the
arrow says what travels over it. Arrows follow the direction of the call, not
the direction of the boot: for example `input` polls `xhci`, so the arrow runs
from `xhci` into `input` and carries key bytes.

Every box and every arrow is declared once, in NODES and EDGES below. The
layout, the labels and the README table are all built from those two lists.
"""

import html
import sys

W = 2700
MARGIN = 80
BAND_TOP = 140
BAND_PITCH = 250
BAND_HEIGHT = 156
BOX_H = 76
BOX_W = 300
COL_PITCH = 440

BG = "#0f1115"
BAND_BG = "#161a21"
BOX_BG = "#1d232c"
FG = "#e6e8ec"
MUTED = "#8b93a1"
FAINT = "#6f7886"
ACCENT = "#e0b13c"
EDGE = "#5d6675"

# id: (band, column, title, what the file does, path)
NODES = {
    "uefi": (0, 0, "UEFI firmware", "loads the app, keeps GOP and the map", "platform firmware"),
    "boot": (0, 1, "angel-boot", "opens KERNEL.ELF on the ESP", "boot/angel-boot/src/main.rs"),
    "bootinfo": (0, 2, "BootInfo v2", "versioned block both sides share", "libs/angel-bootinfo/src/lib.rs"),
    "main": (0, 3, "main", "adopts the block, runs the stages", "kernel/src/main.rs"),

    "acpi": (1, 0, "acpi", "RSDP, MADT, FADT, MCFG, HPET", "kernel/src/acpi.rs"),
    "apic": (1, 1, "apic", "LAPIC timer, IOAPIC, IPIs", "kernel/src/apic.rs"),
    "irq": (1, 2, "irq", "vector window 0x60-0xFE, routing", "kernel/src/irq.rs"),
    "interrupts": (1, 3, "interrupts", "own IDT, PIT and LAPIC tick", "kernel/src/interrupts.rs"),

    "pci": (2, 0, "pci", "ECAM walk, read-only table", "kernel/src/pci.rs"),
    "dma": (2, 1, "dma", "shared pages below 4 GiB", "kernel/src/dma.rs"),
    "ahci": (2, 2, "ahci", "SATA ports, PRDT commands", "kernel/src/ahci.rs"),
    "nvme": (2, 3, "nvme", "queues and doorbells", "kernel/src/nvme.rs"),
    "net": (2, 4, "net", "e1000, ARP, IPv4, ICMP, UDP", "kernel/src/net"),
    "xhci": (2, 5, "xhci", "one HID boot keyboard", "kernel/src/xhci.rs"),

    "block": (3, 0, "block", "one synchronous sector interface", "kernel/src/block.rs"),
    "gpt": (3, 1, "gpt", "header and entry CRCs", "kernel/src/gpt.rs"),
    "fs_mount": (3, 2, "fs_mount", "AngelFS on AngelData", "kernel/src/fs_mount.rs"),
    "store": (3, 3, "store", "records, superblock, accounts", "kernel/src/store.rs"),
    "log": (3, 4, "log", "boot ring and /var/log/boot.log", "kernel/src/log.rs"),

    "vfs": (4, 0, "vfs", "paths, rights, inodes", "kernel/src/vfs.rs"),
    "users": (4, 1, "users", "accounts and home dirs", "kernel/src/users.rs"),
    "process": (4, 2, "process", "process table, fds, mmap", "kernel/src/process.rs"),
    "sched": (4, 3, "sched", "kernel threads, per-CPU queues", "kernel/src/sched.rs"),

    "ush": (5, 0, "ush (ring 3)", "links runtime.c only", "user/ush.c"),
    "syscall": (5, 1, "syscall", "the only door into ring 0", "kernel/src/syscall.rs"),
    "user": (5, 2, "user", "spawn, address space, ELF load", "kernel/src/user.rs"),
    "elf": (5, 3, "elf", "ELF64 check and load, W^X", "kernel/src/elf.rs"),

    "input": (6, 0, "input", "serial first, then PS/2 and USB", "kernel/src/input.rs"),
    "keymap": (6, 1, "keymap", "make code to ASCII", "kernel/src/keymap.rs"),
    "shell": (6, 2, "shell", "command table", "kernel/src/shell.rs"),

    "gfx": (7, 2, "gfx", "compositor; compiled, not called from main yet", "kernel/src/gfx"),
}

BANDS = [
    "Firmware and loader",
    "Interrupts and time",
    "Bus, devices and DMA",
    "Block, partitions, store",
    "VFS, accounts, threads",
    "Syscalls and ring 3",
    "Input and shell",
    "Compositor",
]

# (from, to, what travels). This is the only place an arrow is declared.
EDGES = [
    ("uefi", "boot", "loads the EFI app"),
    ("boot", "bootinfo", "fills the block"),
    ("bootinfo", "main", "adopt(handoff)"),

    ("acpi", "apic", "MADT, MCFG"),
    ("apic", "irq", "redirection entries"),
    ("irq", "interrupts", "installs the gates"),

    ("pci", "ahci", "BAR5"),
    ("pci", "nvme", "BAR0"),
    ("pci", "net", "e1000 BAR0"),
    ("pci", "xhci", "BAR0"),
    ("dma", "ahci", "command buffers"),
    ("dma", "nvme", "queue pages"),

    ("ahci", "block", "sectors"),
    ("nvme", "block", "sectors"),
    ("block", "gpt", "LBA reads"),
    ("gpt", "fs_mount", "AngelData extent"),
    ("gpt", "store", "AngelData extent"),
    ("block", "store", "record sectors"),
    ("log", "fs_mount", "/var/log/boot.log"),

    ("store", "vfs", "records"),
    ("vfs", "users", "home dirs"),
    ("shell", "vfs", "paths, files"),
    ("shell", "sched", "worker threads"),

    ("ush", "syscall", "SYSCALL instruction"),
    ("syscall", "user", "spawn"),
    ("user", "elf", "load"),
    ("syscall", "process", "pid, fds"),

    ("input", "keymap", "make code"),
    ("input", "shell", "key bytes"),
    ("xhci", "input", "HID key bytes"),
    ("shell", "user", "run, spawn"),
    ("shell", "interrupts", "reboot, halt"),
]


def esc(text):
    return html.escape(text, quote=True)


def col_x(col):
    return MARGIN + col * COL_PITCH


def col_center(col):
    return col_x(col) + BOX_W / 2


def band_top(band):
    return BAND_TOP + band * BAND_PITCH


def box_y(band):
    return band_top(band) + 46


def box_top(node):
    band, _col, *_ = NODES[node]
    return box_y(band)


def box_bottom(node):
    return box_top(node) + BOX_H


def box_left(node):
    band, col, *_ = NODES[node]
    return col_x(col)


def box_right(node):
    return box_left(node) + BOX_W


def label(o, x, y, text, anchor="middle"):
    width = len(text) * 5.9 + 10
    if anchor == "middle":
        rx = x - width / 2
    elif anchor == "start":
        rx = x - 4
    else:
        rx = x - width + 4
    o.append(
        '<rect class="c" x="%.1f" y="%.1f" width="%.1f" height="14" rx="3"/>'
        % (rx, y - 11, width)
    )
    o.append(
        '<text class="l" x="%.1f" y="%.1f" text-anchor="%s">%s</text>'
        % (x, y, anchor, esc(text))
    )


def vlabel(o, x, y, text):
    """Label running along a vertical segment, read bottom to top."""
    width = len(text) * 5.9 + 10
    o.append(
        '<rect class="c" x="%.1f" y="%.1f" width="15" height="%.1f" rx="3"/>'
        % (x - 12, y - width / 2, width)
    )
    o.append(
        '<text class="l" x="%.1f" y="%.1f" text-anchor="middle" '
        'transform="rotate(-90 %.1f %.1f)">%s</text>'
        % (x, y, x, y, esc(text))
    )


def path(o, points, marker=True):
    d = "M " + " L ".join("%.1f %.1f" % point for point in points)
    o.append(
        '<path class="e" d="%s"%s/>'
        % (d, ' marker-end="url(#a)"' if marker else "")
    )


def gap_above(band):
    return band_top(band) - 34


def gap_below(band):
    return band_top(band) + BAND_HEIGHT + 30


def build():
    drawn = set()
    positions = {}
    for node, (band, col, *_rest) in NODES.items():
        positions[node] = (col_x(col), box_y(band))

    o = []
    o.append(
        '<svg xmlns="http://www.w3.org/2000/svg" width="%d" height="%d" '
        'viewBox="0 0 %d %d" font-family="DejaVu Sans, Helvetica, Arial, sans-serif">'
        % (W, BAND_TOP + len(BANDS) * BAND_PITCH + 70, W, BAND_TOP + len(BANDS) * BAND_PITCH + 70)
    )
    o.append('<rect width="100%" height="100%" fill="' + BG + '"/>')
    o.append(
        '<defs><marker id="a" viewBox="0 0 10 10" refX="9" refY="5" markerWidth="6.5" '
        'markerHeight="6.5" orient="auto-start-reverse">'
        '<path d="M 0 0 L 10 5 L 0 10 z" fill="%s"/></marker></defs>' % EDGE
    )
    o.append(
        '<style>'
        '.b{fill:#1d232c;stroke:%s;stroke-opacity:.5}'
        '.r{fill:%s;stroke:#242a33}'
        '.e{fill:none;stroke:%s;stroke-width:1.3}'
        '.c{fill:%s}'
        '.t{fill:%s;font-size:16px;font-weight:600}'
        '.s{fill:%s;font-size:10.5px}'
        '.f{fill:%s;font-size:10px}'
        '.l{fill:%s;font-size:10.5px}'
        '.k{fill:%s;font-size:11px;letter-spacing:1.6px}'
        '</style>' % (ACCENT, BAND_BG, EDGE, BG, FG, MUTED, FAINT, MUTED, MUTED)
    )
    o.append(
        '<text x="%d" y="54" fill="%s" font-size="27" font-weight="600">'
        'AngelOS: how the components connect</text>' % (MARGIN, FG)
    )
    o.append(
        '<text x="%d" y="80" fill="%s" font-size="14">'
        'One box per module or file group, one arrow per call or data path. The label says what travels.</text>'
        % (MARGIN, MUTED)
    )

    for band, title in enumerate(BANDS):
        top = band_top(band)
        o.append(
            '<rect class="r" x="%d" y="%d" width="%d" height="%d" rx="12"/>'
            % (MARGIN - 12, top, W - (MARGIN - 12) * 2, BAND_HEIGHT)
        )
        o.append(
            '<text class="k" x="%d" y="%d">%s</text>'
            % (MARGIN - 2, top + 22, esc(title.upper()))
        )

    # Same-band neighbours: a straight line between the two boxes.
    for a, b, text in EDGES:
        aband, acol, *_ = NODES[a]
        bband, bcol, *_ = NODES[b]
        if aband != bband or abs(acol - bcol) != 1:
            continue
        left, right = (a, b) if acol < bcol else (b, a)
        y = box_top(a) + BOX_H / 2
        x1 = box_right(left) + 3
        x2 = box_left(right) - 7
        path(o, [(x1, y), (x2, y)])
        label(o, (x1 + x2) / 2, y - 8, text)
        drawn.add((a, b))

    # One column between two boxes in the same band: a vertical arrow, with
    # the label beside it.
    for a, b, text in EDGES:
        aband, acol, *_ = NODES[a]
        bband, bcol, *_ = NODES[b]
        if aband == bband or acol != bcol or abs(aband - bband) != 1:
            continue
        sx = col_center(acol) + 12
        if bband > aband:
            path(o, [(sx, box_bottom(a)), (sx, box_top(b))])
        else:
            path(o, [(sx, box_top(a)), (sx, box_bottom(b))])
        vlabel(o, sx + 16, (box_top(a) + box_bottom(b)) / 2, text)
        drawn.add((a, b))

    # pci fans out to four devices. Four channels above the bus band keep the
    # long horizontals out of the boxes.
    fan = [edge for edge in EDGES if edge[0] == "pci"]
    for index, (a, b, text) in enumerate(fan):
        cy = gap_above(NODES[a][0]) - 50 + index * 15
        sx = col_center(NODES[a][1])
        tx = col_center(NODES[b][1])
        path(o, [(sx, box_top(a)), (sx, cy), (tx, cy), (tx, box_top(b))])
        label(o, (sx + tx) / 2, cy - 5, text)
        drawn.add((a, b))

    # Everything that needs a channel under its band.
    routed = [
        ("dma", "nvme", "queue pages", 0),
        ("ahci", "block", "sectors", 1),
        ("nvme", "block", "sectors", 2),
        ("block", "store", "record sectors", 0),
        ("gpt", "store", "AngelData extent", 1),
        ("log", "fs_mount", "/var/log/boot.log", 2),
        ("store", "vfs", "records", 3),
        ("syscall", "process", "pid, fds", 0),
        ("input", "shell", "key bytes", 0),
    ]
    for a, b, text, slot in routed:
        aband, acol, *_ = NODES[a]
        bband, bcol, *_ = NODES[b]
        sx = col_center(acol)
        tx = col_center(bcol)
        if aband == bband:
            cy = gap_below(aband) + slot * 15
            path(o, [(sx, box_bottom(a)), (sx, cy), (tx, cy), (tx, box_bottom(b))])
        elif bband > aband:
            cy = gap_below(aband) + slot * 15
            path(o, [(sx, box_bottom(a)), (sx, cy), (tx, cy), (tx, box_top(b))])
        else:
            cy = gap_below(bband) + slot * 15
            path(o, [(sx, box_top(a)), (sx, cy), (tx, cy), (tx, box_bottom(b))])
        label(o, (sx + tx) / 2, cy - 5, text)
        drawn.add((a, b))

    # More than one band apart: a lane in a free column gap carries the run.
    lanes = [
        ("xhci", "input", "HID key bytes", col_x(5) + BOX_W + 40, 0),
        ("shell", "interrupts", "reboot, halt", col_x(3) - 30, 0),
        ("shell", "sched", "worker threads", col_x(3) - 54, 15),
        ("shell", "vfs", "paths, files", col_x(1) + BOX_W + 34, 15),
    ]
    for a, b, text, lx, offset in lanes:
        aband, acol, *_ = NODES[a]
        bband, bcol, *_ = NODES[b]
        sx = col_center(acol)
        tx = col_center(bcol)
        if bband > aband:
            sy = gap_below(aband) + 18
            cy = gap_below(bband - 1) + 46 - offset
            path(o, [(sx, box_bottom(a)), (sx, sy), (lx, sy), (lx, cy),
                     (tx, cy), (tx, box_top(b))])
        else:
            sy = gap_above(aband) - 18 - offset
            cy = gap_below(bband) + 22 + offset
            path(o, [(sx, box_top(a)), (sx, sy), (lx, sy), (lx, cy),
                     (tx, cy), (tx, box_bottom(b))])
        vlabel(o, lx, (sy + cy) / 2, text)
        drawn.add((a, b))

    for node, (band, col, title, what, file) in NODES.items():
        x, y = positions[node]
        o.append(
            '<rect class="b" x="%.1f" y="%.1f" width="%d" height="%d" rx="8"/>'
            % (x, y, BOX_W, BOX_H)
        )
        o.append(
            '<text class="t" x="%.1f" y="%.1f">%s</text>'
            % (x + 13, y + 26, esc(title))
        )
        o.append(
            '<text class="s" x="%.1f" y="%.1f">%s</text>'
            % (x + 13, y + 43, esc(what))
        )
        o.append(
            '<text class="f" x="%.1f" y="%.1f">%s</text>'
            % (x + 13, y + 58, esc(file))
        )

    o.append(
        '<text x="%d" y="%d" fill="%s" font-size="11">'
        'Solid arrows are calls or data paths that exist in the code. gfx is compiled but nothing calls it yet.</text>'
        % (MARGIN, BAND_TOP + len(BANDS) * BAND_PITCH + 38, FAINT)
    )
    missing = [(a, b) for a, b, _text in EDGES if (a, b) not in drawn]
    assert not missing, "arrows without a route: %s" % missing
    o.append("</svg>")
    return "\n".join(o)


def print_table():
    print("| From | To | What travels |")
    print("| --- | --- | --- |")
    for a, b, text in EDGES:
        print("| %s | %s | %s |" % (NODES[a][2], NODES[b][2], text))


def check():
    assert len(set(NODES)) == len(NODES)
    for a, b, _text in EDGES:
        assert a in NODES, a
        assert b in NODES, b
        assert a != b
    seen = set()
    for a, b, _text in EDGES:
        key = (a, b)
        assert key not in seen, "duplicate arrow %s -> %s" % key
        seen.add(key)
    for node, (band, col, *_rest) in NODES.items():
        assert 0 <= band < len(BANDS), node
        assert 0 <= col < 6, node
        for other, (oband, ocol, *_o) in NODES.items():
            if node < other:
                assert (band, col) != (oband, ocol), "%s and %s share a cell" % (node, other)
    print("%d boxes, %d arrows" % (len(NODES), len(EDGES)))


if __name__ == "__main__":
    check()
    if "--print-table" in sys.argv:
        print_table()
    else:
        svg = build()
        with open("docs/images/architecture-wiring.svg", "w", encoding="utf-8") as handle:
            handle.write(svg)
        print("wrote docs/images/architecture-wiring.svg (%d bytes)" % len(svg))
