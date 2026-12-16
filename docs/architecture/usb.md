# USB keyboard and mouse

The kernel gets key bytes from three places — the serial console, the 8042
keyboard controller and an xHCI controller with up to two USB HID boot
keyboards — and it gets pointer movement from the same xHCI controller with
one USB HID boot mouse. All key bytes end in `kernel/src/input.rs` and use the
one ASCII table in `kernel/src/keymap.rs`. Mouse reports end in the same file
and move the cursor of the compositor.

## WP-83 status

* IMPLEMENTED: each USB keyboard has its own report decoder and held modifier
  byte. Shift, Ctrl, Alt and Super are tracked per device, and new key presses
  use the combined modifier state of PS/2 and all attached USB keyboards.
  Alt+Tab, Shift+Alt+Tab, Alt+F4 and the Alt+1..3 proof hooks reach the same
  window calls as PS/2. Shift and Ctrl reach the shared key translation. A
  rollover report leaves the last valid state and held keys intact. Repeated
  identical reports do not repeat keys. Disconnect clears only the removed
  keyboard's held state.
* BUILT: the kernel and UEFI images compile with this path.
* TESTED IN QEMU: `scripts/windows-proof.sh` enumerates two USB keyboards on
  separate root ports, checks the active title bar in framebuffer pixels after
  USB Alt+Tab, removes one keyboard and switches again with the second one.
* PLANNED: configurable keyboard layouts and Ctrl+Alt+L layout switching. The
  current keymap has one ASCII layout.

| File | Role |
| --- | --- |
| `kernel/src/xhci.rs` | xHCI controller, per-device rings, enumeration, one interrupt IN endpoint per HID device, the bulk-only transport of a stick |
| `kernel/src/xhci_core.rs` | ring pointers, bounded waits, HID boot-report decoders, pointer state |
| `kernel/src/usb_endpoints.rs` | per-device endpoint table: slot, kind, port, endpoint indices, attached flag |
| `kernel/src/usb_class.rs` | configuration descriptor walk and the class decision per device |
| `kernel/src/usb_hotplug.rs` | port event parser, busy port refusal, slot and entry reuse rules |
| `kernel/src/usb_msc.rs` | bulk-only wire format and the SCSI commands a stick answers |
| `kernel/src/usb_block.rs` | block layer over a transport: INQUIRY, READ CAPACITY(10), whole-block reads |
| `kernel/src/usb_storage.rs` | the block sink for the stick: geometry, state, 512-byte sector reads |
| `kernel/src/usb_mount.rs` | read-only FAT32 mount of a stick at `/usb` |
| `kernel/src/keymap.rs` | set-1 make code to byte; shared with PS/2 |
| `kernel/src/input.rs` | console order, the PS/2 scancode path and the pointer pump |
| `kernel/src/gfx/platform.rs` | moves the cursor and presents only the damage of the move |

`tests/xhci_hid.rs` compiles `keymap.rs` and `xhci_core.rs` into a host binary,
`tests/xhci_mouse.rs` compiles the same two files plus the compositor core, and
`tests/usb_hotplug.rs` compiles the endpoint table, the class decision and the
hot-plug rules:

    rustc --edition 2021 --test tests/xhci_hid.rs -o build/xhci_hid_test
    ./build/xhci_hid_test
    rustc --edition 2021 --test tests/xhci_mouse.rs -o build/xhci_mouse_test
    ./build/xhci_mouse_test
    rustc --edition 2021 --test tests/usb_hotplug.rs -o build/usb_hotplug_test
    ./build/usb_hotplug_test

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
keeps each device that fits the table: up to four devices, for example two
keyboards, a mouse and one storage stick (`MAX_DEVICES` = 4). A further device
on a root port is logged and ignored. When no mouse is found the boot log has
one line for it —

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

The class change: the keyboards and the mouse are armed only after the port scan
finished. An armed interrupt IN transfer stays pending, and its event arriving
during a storage wait would be taken by the wrong caller. A storage device is
never armed; its bulk rings are only used while one command is in flight. The
same rule holds during hot plug: a HID device connected after the scan is armed
for that device only, and a storage device gets its bulk rings and no interrupt
endpoint.

## Plug and pull at run time

After the boot scan finished, a Root Hub Port Status Change Event is handled
from the event ring. The parser in `usb_hotplug.rs` reads the port number from
bits 31:24 of the event parameter and looks at the change bits of `PORTSC`:

* `CSC` set and `CCS` set is a connect: reset the port, Enable Slot, Address
  Device, read the device and configuration descriptors, classify the device and
  configure the one interface it declares. The configuration runs for this one
  port only; the entries, slots, rings and reports of the other devices are not
  touched.
* `CSC` set and `CCS` clear is a disconnect: mark only the device on that port
  gone, issue Disable Slot for its slot, clear its endpoint state and leave the
  other entries alone.
* Any other change bit without `CSC` is acknowledged in `PORTSC` and starts no
  device action.

A connect on a port that already has an attached device is refused before any
reset or command runs. The log says `connect refused | port already busy` and
the working device keeps its slot and endpoints. A connect with no free table
entry is refused with `more USB devices than this driver tracks`.

A connect that succeeds prints one short line, and so does a disconnect:

    [ xhci ] hotplug   port 2 connected | slot 3 | storage
    [ xhci ] hotplug   port 2 disconnected | slot 3 | storage gone

After a HID connect, its interrupt IN endpoint is armed on its own report page
(`arm_after_connect` is true only after the boot scan and only for a HID kind).
A storage connect configures the bulk IN and bulk OUT rings and runs the
bulk-only probe; it is never armed as HID.

While one port is being configured, another port event is left unacknowledged in
its `PORTSC` change bit. `poll_port_changes` walks the root ports after the
handler finishes and handles the remaining change bits one by one.

### Slot rules and device safety

* One device per root port. An attached entry makes `port_busy` true and a second
  connect on that port is refused.
* An entry holds port, kind, slot, endpoint indices and the attached flag. A
  disconnect clears the slot and all endpoint fields, so `find`, `find_slot` and
  `port_busy` no longer match it.
* A detached entry is free for the next connect: the device index is reused and
  the controller assigns a slot id again with Enable Slot after the old slot was
  released with Disable Slot.
* A transfer event matches only when both slot id and endpoint id belong to an
  attached entry (`transfer_target` in `usb_hotplug.rs`). An event for a removed
  slot has no target and is dropped before any page or ring is touched.
* A wait on a slot that was removed ends with `the device was removed` as soon as
  the port event is processed; it does not run into the deadline.
* A stick read after the disconnect returns `the stick was removed`. A key or
  mouse report for the removed slot is dropped, and the keyboard and mouse
  queues are cleared when their device leaves.

`usbdev` lists the table with port, slot, class and state. The list changes after
a plug or a pull without a reboot:

    angel> usbdev
    [usb] dev 0        port 1 | slot 2 | class keyboard | state ready
    [usb] dev 1        port 2 | slot 3 | class storage | state ready
    [usb] dev 2        port 4 | slot 0 | class mouse | state gone

`usb info` prints the same device list before the stick details.

## Boot keyboard modifiers and shortcuts

A boot keyboard report is eight bytes: one modifier byte followed by six key
usage IDs. The modifier byte uses the HID boot layout: bit 0 left Ctrl, bit 1
left Shift, bit 2 left Alt, bit 3 left Super, bit 4 right Ctrl, bit 5 right
Shift, bit 6 right Alt and bit 7 right Super. `kernel/src/input.rs` stores the
PS/2 modifier state in the same bit positions, and the xHCI drain passes the OR
of the PS/2 state and the other attached keyboards into each keyboard's decoder
(`feed_with_modifiers` in `kernel/src/xhci_core.rs`). Only the report owner's
decoder updates its own byte.

Each device slot has its own `Decoder` in the controller. A rollover report
(ErrorRollOver, key bytes `0x01`) increments the rollover counter and returns
without changing the decoder's modifier byte, held keys or `previous` buffer,
so a release after a rollover still arrives. A report whose keys are already
held is filtered by `previous` and produces no new key byte or shortcut.

Shortcut edges are produced only for a new key press while Alt (either side)
is held: Tab is `AltTab(shift)`, F4 is `AltF4`, and 1, 2, 3 open the proof
windows. The controller drains those actions into `gfx::platform` in order.
On a disconnect or a new attach, only that device's decoder is reset and its
index is cleared, so a key held on the removed keyboard cannot stay stuck in
the combined modifier state.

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

Movement and clicks both go through `input.rs`. A click is passed to the window
layer for focus and close-box hit testing before the shell resumes reading.

Nothing is presented before the compositor has put a frame on the screen. Until
then the boot console owns the display, and a mouse move must not paint the
desktop over the log; the cursor still moves in the back buffer, so the first
frame after `gfx demo` shows it in the right place.

## What is proven, what is not

Proven on a host (`tests/xhci_hid.rs`, 19 cases): the keyboard report decoder
for letters, shift, caps lock, control, enter, backspace, tab, space, an unknown
usage code, rollover state, repeated reports, two independent keyboards,
modifier release on disconnect, PS/2 Alt with a USB Tab press and arrow keys;
the enqueue and dequeue pointer wrap including the Link TRB cycle; and that
both wait helpers stop at their bound.

Proven on a host (`tests/windows.rs`, 18 cases): focus order, close box hit
testing, title bar colours, and a USB boot report that switches focus from
Window 3 to Window 1 and shows the new active title bar in framebuffer pixels.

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

Proven on a host (`tests/usb_hotplug.rs`, 12 tests): the port event parser for
connect, disconnect and other change bits; a connect on a busy port is refused
and the working device keeps its state; a full table refuses a new device; a
disconnect releases only that device's slot and endpoints while the other keeps
its slot and endpoints; a transfer for a removed slot is dropped; the freed
device index and slot id are reused without aliasing the other device; the class
decision for keyboard, mouse, storage, hub, report-protocol HID and a composite
device; and that HID arming happens only after the scan while storage is never
armed as HID. The removed-stick read error is proven in `tests/usb_storage.rs`
(`reading_stops_when_the_stick_leaves_its_port` and
`a_removed_stick_refuses_the_next_command_without_waiting`).

Tested in QEMU (`scripts/windows-proof.sh`): two USB keyboards enumerate on
ports 5 and 6 of the QEMU xHCI controller, and USB Alt+Tab changes the active
title bar pixels. The proof removes the first keyboard with `device_del` and
sends Alt+Tab on the second one; the serial log shows the hotplug disconnect
line and a new USB Alt+Tab marker after it. Removing a keyboard while a key is
held is covered by the host decoder test
(`two_keyboards_share_modifiers_and_disconnect_clears_only_one`); the QEMU
monitor cannot direct `sendkey` to a chosen USB root port.

Physical xHCI hardware and a connect event after boot remain untested. The
three-byte USB mouse report and the bulk-only stick path still have host
coverage only; the QEMU proof uses the PS/2 mouse for the close-box click.

## Limits

* Root ports only: no hub support, so a keyboard, mouse or stick behind a hub is
  not found.
* No USB 3 SuperSpeed streams. A SuperSpeed device is enumerated at its port
  speed with the normal endpoint contexts; stream IDs and secondary rings are not
  used.
* No suspend or resume. A port is reset on connect and a device is addressed
  again on reconnect; link power management and selective suspend are not
  implemented.
* Four tracked devices (`MAX_DEVICES`): any mix that fits, for example two
  keyboards, one mouse and one stick. A further device on a root port is logged
  and ignored.
* Boot protocol only: an interface with protocol 0 (report protocol) is skipped.
* Three buttons and movement. The wheel, extra buttons, double-click timing and
  pointer acceleration are not implemented.
* Pointer use is limited to cursor movement, window focus and close-box clicks;
  drag, resize and wheel are not implemented.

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

`input.rs` drains USB reports before PS/2 scancodes, so a USB modifier report
is visible when the next PS/2 key is translated. Serial input is read first,
then unread and pending bytes.

A stick that is not readable is a separate question, answered in
[USB storage](usb-storage.md): `usb` and `block info` say whether a stick was
found, whether it is ready and whether it was removed.
