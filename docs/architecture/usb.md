# USB keyboard and mouse

The kernel gets key bytes from three places — the serial console, the 8042
keyboard controller and an xHCI controller with one USB HID boot keyboard — and
it gets pointer movement from the same xHCI controller with one USB HID boot
mouse. All key bytes end in `kernel/src/input.rs` and use the one ASCII table in
`kernel/src/keymap.rs`. Mouse reports end in the same file and move the cursor of
the compositor.

| File | Role |
| --- | --- |
| `kernel/src/xhci.rs` | xHCI controller, per-device rings, enumeration, one interrupt IN endpoint per HID device, the bulk-only transport of a stick |
| `kernel/src/xhci_core.rs` | ring pointers, bounded waits, HID boot-report decoders, pointer state |
| `kernel/src/usb_endpoints.rs` | per-device endpoint table: slot, kind, port, endpoint indices, attached flag |
| `kernel/src/usb_msc.rs` | bulk-only wire format and the SCSI commands a stick answers |
| `kernel/src/usb_block.rs` | block layer over a transport: INQUIRY, READ CAPACITY(10), whole-block reads |
| `kernel/src/usb_storage.rs` | the block sink for the stick: geometry, state, 512-byte sector reads |
| `kernel/src/usb_mount.rs` | read-only FAT32 mount of a stick at `/usb` |
| `kernel/src/keymap.rs` | set-1 make code to byte; shared with PS/2 |
| `kernel/src/input.rs` | console order, the PS/2 scancode path and the pointer pump |
| `kernel/src/gfx/platform.rs` | moves the cursor and presents only the damage of the move |

`tests/xhci_hid.rs` compiles `keymap.rs` and `xhci_core.rs` into a host binary,
and `tests/xhci_mouse.rs` compiles the same two files plus the compositor core:

    rustc --edition 2021 --test tests/xhci_hid.rs -o build/xhci_hid_test
    ./build/xhci_hid_test
    rustc --edition 2021 --test tests/xhci_mouse.rs -o build/xhci_mouse_test
    ./build/xhci_mouse_test

The same controller also takes mass-storage sticks on any root port, with the
bulk-only transport, the block layer and the read-only mount at `/usb`. That
path is described in [USB storage](usb-storage.md), including the per-device
endpoint table and the class change that arms the keyboard only after the scan.

## Controller states

`xhci::init` runs after the PCI and TSC steps, before the shell starts, and
prints one line per state it reaches:

1. `controller` — the first PCI function with class 0x0C, subclass 0x03,
   program interface 0x30, its BAR0, version, slot, port and interrupter counts
   and the scratchpad page count the controller asked for.
2. `reset` — `USBSTS.CNR` cleared after `USBCMD.HCRST`, and `USBSTS.HCH` reads 1
   again. A controller that never clears `CNR` stops here.
3. `memory` — command ring, event ring, event ring segment table, device context
   base address array and, when requested, the scratchpad array.
4. `running` — `USBCMD.RS` was set and `USBSTS.HCH` cleared within the deadline.
5. `port N` — a root port reported a device, and its reset produced
   `PORTSC.PRC` and `PORTSC.PED` with a speed. The configuration descriptor
   decides what the device is: a HID boot keyboard, a HID boot mouse, or a
   mass-storage interface with class 8, subclass 6, protocol 0x50.
6. `slot` — Enable Slot returned a slot and Address Device produced the address,
   on that device's own endpoint-0 ring.
7. `config` / `endpoint` — a HID boot interface was selected, set to boot
   protocol, and its interrupt IN endpoint was configured; a stick gets its
   bulk endpoints instead, and its `storage` line.
8. `keyboard` or `mouse` — the endpoint is armed on its first report buffer,
   after every root port was probed. A stick is never armed.

Every wait has a deadline in microseconds (`RESET_TIMEOUT_US` and friends in
`kernel/src/xhci.rs`). A timeout prints which register did not change, the value
that was expected and the bound that expired, then the boot continues with PS/2
and the console.

The port scan does not stop at the first device. It walks every root port and
keeps each device that fits the table: a keyboard, a mouse and up to two sticks
(`MAX_DEVICES` = 4). A further device on a root port is logged and ignored.
When no mouse is found the boot log has one line for it —

    [ xhci ] hid         no HID boot mouse found; the keyboard keeps working

— and nothing else changes: the keyboard, PS/2 and the serial console work as
before.

## Device and endpoint ownership

Every device owns its pages by device index: a device context page, an
endpoint-0 ring, an interrupt IN ring and a report page for a HID device, and
two bulk rings, a CBW/CSW page and a data page for a stick. `usb_endpoints::Table`
holds the slot id, the kind, the port, the device context indices and whether
the device is still attached; `tests/usb_storage.rs` pins those rules on a host.

A Transfer Event names its slot id in bits 31:24 of the control dword and its
endpoint id in bits 20:16. Both have to match a device before a report or a
block is read, because a keyboard, a mouse and a stick normally use the same
endpoint number (0x81, Device Context Index 3) in different slots. A control
transfer on a stick uses the stick's endpoint-0 ring and slot, so it cannot move
the keyboard's producer state.

The class change: the keyboard and the mouse are armed only after the port scan
finished. An armed interrupt IN transfer stays pending, and its event arriving
during a storage wait would be taken by the wrong caller. A storage device is
never armed; its bulk rings are only used while one command is in flight.

## The boot mouse report

The mouse is put into boot protocol with `SET_PROTOCOL (0x0B)` and an indefinite
idle period with `SET_IDLE (0x0A)`, so it sends a report only when something
changed. A boot mouse report is three bytes:

| Byte | Bits | Meaning |
| --- | --- | --- |
| 0 | 0 | left button |
| 0 | 1 | right button |
| 0 | 2 | middle button |
| 0 | 3..7 | padding, ignored |
| 1 | 7..0 | `dx`, two's complement, positive is right |
| 2 | 7..0 | `dy`, two's complement, positive is down |

The two deltas are read through `i8`, so a one-pixel move left arrives as `0xFF`
and becomes -1. Read as plain unsigned bytes it would be 255 and the pointer
would jump to the right: `decode_mouse_report` in `xhci_core.rs` is the one place
that sign handling happens, and `tests/xhci_mouse.rs` pins both directions.

The interrupt transfer asks for eight bytes, the size of a boot keyboard report,
so a three-byte mouse report completes as a short packet. The completion code
`CC_SHORT_PACKET` is accepted and the residual count of the event gives the real
length. A report shorter than three bytes is counted in `INFO.mouse_bad` and
dropped: the button byte and the deltas cannot be trusted apart. `dy` is not
flipped on the way to the compositor, because the screen counts down as positive
too.

## The pointer path

1. `drain` in `xhci.rs` decodes each interrupt report and pushes a
   `MouseEvent` into a small ring (`MouseQueue`, eight reports, newest dropped
   when it is full).
2. `xhci::try_mouse()` hands one event out at a time.
3. `input::pump_pointer()` runs in the loop that waits for a key byte. It takes
   every event, adds the deltas in `Pointer` (saturating, so a lying device
   cannot wrap the sum around) and turns button changes into one press and one
   release edge.
4. `gfx::platform::move_cursor(dx, dy)` moves the cursor surface. The compositor
   clamps the new position to the screen, damages the rectangle the cursor left
   and the one it covers now, composes those rectangles and presents them.
5. A press edge prints one line with the button mask and the cursor position in
   screen pixels:

       [mouse] click      buttons 0x01 at 640,400 | 12 report(s)

Movement and clicks both go through `input.rs`, the queue that also carries key
bytes to the shell. A click is therefore seen by the reader that owns keyboard
input — the shell prompt — and not by a second, private path. There is no window
focus yet: the click is reported at the cursor position and goes no further.

Nothing is presented before the compositor has put a frame on the screen. Until
then the boot console owns the display, and a mouse move must not paint the
desktop over the log; the cursor still moves in the back buffer, so the first
frame after `gfx demo` shows it in the right place.

## What is proven, what is not

Proven on a host (`tests/xhci_hid.rs`): the keyboard report decoder for letters,
shift, caps lock, control, enter, backspace, tab, space, an unknown usage code, a
rollover report, a held key and arrow keys; the enqueue and dequeue pointer wrap
including the Link TRB cycle; and that both wait helpers stop at their bound.

Proven on a host (`tests/xhci_mouse.rs`): the three-byte report for a positive
move, a negative move and the extreme steps `0x7F` and `0x80`; the three button
bits and the padding mask; a malformed report of zero, one or two bytes; that a
longer buffer decodes its first three bytes; the report ring order and its
drop-on-full rule; delta accumulation, its saturation and its reset; one press
and one release edge for a held button; and, on the real compositor core, that
the cursor stops at the right and bottom edge and at the top-left corner, that a
step at the edge changes nothing, that a small negative step moves back, and that
the damage of an edge move stays inside the framebuffer.

Proven on a host for the storage side (`tests/usb_storage.rs`, 42 tests): the
per-device endpoint table, including that slot and endpoint must both match and
that only HID devices are armed and only after the scan, the bulk-only wire
format, and the block layer over a fake transport. What is still unproven for a
stick, and what is proven there, is in [USB storage](usb-storage.md).

Not proven: anything that needs the controller. No xHCI hardware was available,
so the register sequence, the port reset, enumeration, the interrupt IN transfer,
the three-byte short packet and the click line are unverified. The same holds for
the bulk endpoints and the bulk-only transport of a stick. Expect the first real
boot to need fixes in the TRB flags, the port power sequence and the report
length of the mouse.

## Limits

* Root ports only: no hub support, so a keyboard, mouse or stick behind a hub is
  not found.
* No hot-plug insertion: a device must be attached before boot; a new device
  needs a reboot. A disconnect after boot disarms that HID device and marks a
  stick gone, so its reads fail and `usb` shows it.
* Four tracked devices (`MAX_DEVICES`): one keyboard, one mouse and up to two
  sticks. A further device on a root port is logged and ignored.
* Boot protocol only: an interface with protocol 0 (report protocol) is skipped.
* Three buttons and movement. The wheel, extra buttons, double-click timing and
  pointer acceleration are not implemented.
* No window focus or hit testing: a click is reported at the cursor position and
  reaches the shell reader, which prints the line above.

## When the keyboard or the mouse does not work

If `[ xhci ]` never appears, the kernel did not reach the USB step. If it says
`no xHCI function`, the machine has no xHCI controller (some boards expose
EHCI/OHCI only) and PS/2 or serial is all there is. If it stops at `reset`, the
controller is present but did not answer `HCRST`; the log names the register and
the timeout. If it reaches `running` but no `port` line follows, no device is
attached to a root port the driver can see. If a port is found but the log ends
in `[ xhci ] error`, the message names the failing step, and typing falls back
to PS/2, which is unchanged. In every one of these cases the boot finishes and
the shell still reads the serial console.

A keyboard that works while the mouse does not is the useful split: the
`[ xhci ] mouse` line names the slot, the address, the vendor and product id and
the endpoint. No such line with a connected mouse means the interface was not a
boot mouse (protocol 2) or the port was not scanned; a line but no cursor means
the reports or the compositor are at fault, and `INFO.mouse_bad` tells the two
apart.

Only after the USB keyboard has delivered its first key byte does it outrank
PS/2; before that, PS/2 is asked first. `input.rs` decides that with
`xhci::keyboard_live()`.

A stick that is not readable is a separate question, answered in
[USB storage](usb-storage.md): `usb` and `block info` say whether a stick was
found, whether it is ready and whether it was removed.
