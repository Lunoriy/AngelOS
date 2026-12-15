# USB keyboard and mouse

The kernel gets key bytes from three places — the serial console, the 8042
keyboard controller and an xHCI controller with one USB HID boot keyboard — and
it gets pointer movement from the same xHCI controller with one USB HID boot
mouse. All key bytes end in `kernel/src/input.rs` and use the one ASCII table in
`kernel/src/keymap.rs`. Mouse reports end in the same file and move the cursor of
the compositor.

| File | Role |
| --- | --- |
| `kernel/src/xhci.rs` | xHCI controller, rings, enumeration, one interrupt IN endpoint per device |
| `kernel/src/xhci_core.rs` | ring pointers, bounded waits, HID boot-report decoders, pointer state |
| `kernel/src/keymap.rs` | set-1 make code to byte; shared with PS/2 |
| `kernel/src/input.rs` | console order, the PS/2 scancode path and the pointer pump |
| `kernel/src/gfx/platform.rs` | moves the cursor and presents only the damage of the move |

`tests/xhci_hid.rs` compiles `keymap.rs` and `xhci_core.rs` into a host binary,
and `tests/xhci_mouse.rs` compiles the same two files plus the compositor core:

    rustc --edition 2021 --test tests/xhci_hid.rs -o build/xhci_hid_test
    ./build/xhci_hid_test
    rustc --edition 2021 --test tests/xhci_mouse.rs -o build/xhci_mouse_test
    ./build/xhci_mouse_test

## Controller states

`xhci::init` runs after the PCI and TSC steps, before the shell starts, and
prints one line per state it reaches:

1. `controller` — the first PCI function with class 0x0C, subclass 0x03,
   program interface 0x30, its BAR0, version, slot, port and interrupter counts
   and the scratchpad page count the controller asked for.
2. `reset` — `USBSTS.CNR` cleared after `USBCMD.HCRST`, and `USBSTS.HCH` reads 1
   again. A controller that never clears `CNR` stops here.
3. `memory` — command ring, event ring, event ring segment table, device context
   base address array and, when requested, the scratchpad array. `DCBAAP`,
   `CRCR` (command ring pointer plus `RCS=1`) and the runtime interrupter 0
   registers are programmed here. Interrupter 0 starts at `RTSOFF + 0x20`, not
   at `RTSOFF`: `IMAN=0x20`, `ERSTSZ=0x28`, `ERSTBA=0x30`, `ERDP=0x38`. The
   controller ignores writes before the `+0x20` base, which would leave the
   event ring segment size at zero and drop every Command Completion Event.
   The event ring is polled with a bounded deadline; `IMAN` stays zero and
   `USBCMD.INTE` is clear, so no interrupt is trusted as the completion path.
4. `running` — `USBCMD.RS` was set and `USBSTS.HCH` cleared within the deadline.
5. `deferred` — the controller is running and the root-port scan waits for the
   first input poll after boot. Root-port enumeration is off the boot path: a
   controller that answers reset but stalls on a port can only delay that poll,
   not the login prompt, the shell or the scheduler.

Then, on the first input poll, the scan prints:

6. `port N` — a root port reported a device, and its reset produced
   `PORTSC.PRC` and `PORTSC.PED` with a speed.
7. `slot` — Enable Slot returned a slot and Address Device produced the address.
   A USB 2 device then gets Reset Device; the Reset Device command returns the
   slot to the Default state, so the driver issues Address Device again before
   Configure Endpoint. Configure Endpoint otherwise fails with a Context State
   Error.
8. `config` / `endpoint` — a HID boot interface was selected, set to boot
   protocol, and its interrupt IN endpoint was configured.
9. `keyboard` or `mouse` — the endpoint is armed on its first report buffer.

Every wait has a deadline in microseconds (`RESET_TIMEOUT_US` and friends in
`kernel/src/xhci.rs`). A wait timeout prints which register did not change, the
value that was expected and the bound that expired. A command timeout prints
the command name and type, the command ring base and TRB address, the doorbell
0 write (`doorbell0 0x0`) and register address, the `CRCR` readback, and the
last consumed event TRB (index, parameter, status, control, type, completion
code) or `none consumed since reset`. The driver then clears `USBCMD.RS` with a
bounded wait for `USBSTS.HCH` and prints `disabled`: USB is off and the boot
continues with PS/2 and the console. The BAR0 register window is computed from
the offsets in the capability block and capped at 1 MiB; a bad offset block can
never make the page-table walker map a huge range.

The port scan does not stop at the first HID device. It walks every root port,
because the keyboard and the mouse are two devices on two ports. Both are kept;
a third device is reported as ignored, because this driver serves exactly one
keyboard and one mouse (`MAX_DEVICES`). When no mouse is found the boot log has
one line for it —

    [ xhci ] hid         no HID boot mouse found; the keyboard keeps working

— and nothing else changes: the keyboard, PS/2 and the serial console work as
before.

## Device and endpoint ownership

Each of the two devices owns a device context page, an interrupt IN ring and a
report page. A Transfer Event names its slot id in bits 31:24 of the control
dword and its endpoint id in bits 20:16. Both have to match a device before a
report is read, because a keyboard and a mouse normally use the same endpoint
number (0x81, Device Context Index 3) in different slots.

The endpoint 0 control ring page is reused by each enumeration, so the driver
zeroes it before writing the new Link TRB and resets the producer index to slot
0 with cycle 1. Without that clear the controller continues from the new
device's control TRBs into the old device's stale TRBs, which overwrite the
shared descriptor buffer. Descriptor bytes are copied from the DMA page with
volatile loads, for the same reason: the device writes that buffer asynchronously.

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
including the Link TRB cycle; that both wait helpers stop at their bound; that a
timed-out bounded wait disables the controller; that the BAR0 register window is
relative to the BAR and rejects oversized capability offsets; and the command
ring/event ring path: `CRCR` pointer plus `RCS`, command TRB type/slot/cycle
layout, producer wrap with the Link TRB, event consumer cycle matching across a
wrap, and Command Completion Event decoding of completion code and slot id.

Proven on a host (`tests/xhci_mouse.rs`): the three-byte report for a positive
move, a negative move and the extreme steps `0x7F` and `0x80`; the three button
bits and the padding mask; a malformed report of zero, one or two bytes; that a
longer buffer decodes its first three bytes; the report ring order and its
drop-on-full rule; delta accumulation, its saturation and its reset; one press
and one release edge for a held button; and, on the real compositor core, that
the cursor stops at the right and bottom edge and at the top-left corner, that a
step at the edge changes nothing, that a small negative step moves back, and that
the damage of an edge move stays inside the framebuffer.

Proven under QEMU + OVMF without a disk:

* `-device qemu-xhci -device usb-kbd` — the keyboard is addressed, its device
  and configuration descriptors are read, boot protocol is set, the interrupt
  IN endpoint is configured and armed, a key press is logged by the USB HID
  path, and the shell prompt accepts a command typed through the USB keyboard.
* `-device qemu-xhci -device usb-mouse` — the mouse is addressed, its
  descriptors are read, boot protocol is set, a monitor-driven move and click
  arrive as a three-byte report and print `[mouse] click`, and the shell prompt
  is reached.
* `-device qemu-xhci` with no device — the controller runs, reports no device on
  any root port, and the shell prompt is still reached.
* `-device qemu-xhci -device usb-kbd -device usb-mouse` — both devices are
  enumerated on separate slots, the keyboard types a shell command and the
  mouse report and click arrive.

Still not proven: real xHCI silicon, firmware handoff quirks, SuperSpeed ports,
USB 3 hubs, port power timing, physical HID devices and interrupt delivery. The
QEMU proof uses polling with interrupts masked; a real controller's interrupt
route and hardware timing still need a test on real hardware.

## Limits

* Root ports only: no hub support, so a keyboard or mouse behind a hub is not
  found.
* No hot-plug: a device must be attached before boot. A disconnect after boot
  only disarms that one endpoint; a new device needs a reboot.
* One keyboard and one mouse. A third device on a root port is logged and
  ignored.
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
