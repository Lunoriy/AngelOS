# Input: keyboard and mouse

Status: PS/2 keyboard and PS/2 mouse are implemented, built and tested in QEMU.
USB HID is **planned**; see "Where USB stops" for the exact boundary.

## One event type

Every device turns its bytes into one of four events (`libs/angel-input`):

```rust
pub struct Key    { pub scancode: u16, pub pressed: bool, pub character: Option<u8> }
pub struct Mouse  { pub dx: i16, pub dy: i16, pub buttons: u8, pub wheel: i8 }
pub struct Button { pub button: u8, pub pressed: bool }

pub enum Event { Key(Key), Mouse(Mouse), Button(Button) }
```

* `Key.scancode` is a scancode-set-1 make code. Keys behind the `0xE0` prefix
  carry `0xE000` in the high half, so `0xE048` is "arrow up".
* `Key.character` exists only on press of a key that produces a byte on a US
  layout. Modifiers, arrows and function keys have `None`; a consumer that needs
  them reads `scancode` or calls `escape_sequence`.
* `Mouse.dx` and `Mouse.dy` are screen pixels, already orientation-corrected:
  `dx` grows right, `dy` grows down. PS/2 reports positive Y upwards, so the
  decoder negates it once, in one place.
* `Mouse.buttons` is the absolute button mask after the report
  (`BUTTON_LEFT`, `BUTTON_RIGHT`, `BUTTON_MIDDLE`). A button change additionally
  produces one `Button` event per changed button, so a click handler does not
  have to diff reports.
* `Mouse.wheel` counts detents, positive away from the user. It is 0 for a
  three-byte mouse.

The shell and the compositor never see a device register, an IRQ vector or a
port number.

## The queue

`EventQueue<N>` is a fixed ring of `N = 64` slots, 8 bytes each, so about 512
bytes of `.bss` plus four counters. One producer (the PS/2 interrupt handler),
one consumer (the shell thread or the compositor).

* Push never allocates and never blocks a thread. The producer claim is one
  atomic swap; a second producer that finds the flag set refuses and counts a
  drop instead of corrupting a slot.
* When the queue is full the **oldest** event is discarded and the drop is
  counted (`dropped`). Newest input survives; the loss is visible in `input`
  statistics instead of being silent.
* 64 events is roughly a second of fast typing. A larger depth only hides a
  consumer that is not draining.

The kernel additionally keeps the last 8 events in a separate history ring so a
diagnostic command can print recent input without consuming the queue.

## The PS/2 path

One controller, two devices, one data port.

| Part | Detail |
| --- | --- |
| Ports | status 0x64, data 0x60 |
| Keyboard | IRQ1, scancode set 1 (controller translation bit 6 plus an explicit `0xF0 0x01`), break codes with bit 7 |
| Mouse | IRQ12, auxiliary port via `0xA8`, command byte `0x20`/`0x60` with bits 0/1 and 5, `0xF6` defaults, IntelliMouse sample-rate handshake, `0xE8` enable data reporting |
| Shared port | both handlers call `input::drain_controller`, which reads status and data and dispatches on status bit 5 |
| Routing | IRQ1 and IRQ12 are ISA lines and stay on the legacy 8259: the IDT gates sit at vector 0x21 (keyboard) and 0x2C (mouse), `interrupts::unmask_ps2_irqs` opens IRQ1, the IRQ2 cascade and IRQ12, and each handler drains its bytes before it sends the PIC end-of-interrupt |
| Why the PIC | the IOAPIC device window starts at 0x60 and the diagnostics assume it is empty at boot. Taking two vectors for a keyboard would renumber every PCI route and break `irq alloc` and `irq test`. The PIT fallback already delivers through the same PIC path |
| Limit | the end-of-interrupt goes to the PIC only, as the PIT fallback does. A board that requires a LAPIC EOI for ExtINT delivery needs that write added in the two handlers |

The controller is only touched with bounded waits (100 000 iterations, then
give up). A machine without an 8042, or with a device that does not answer, gets
a log line and a polled fallback, never a hang.

Caps lock, shift, control and alt are tracked in the decoder. Caps lock toggles
on press only, affects letters only, and shift inverts it. Control maps letters
to 0x01..0x1A and `[ \ ] ^ _ @` to their control codes, which is what the shell
line editor already expected.

## The cursor

The mouse path keeps a cursor position in screen pixels, clamped to the GOP
framebuffer geometry (`splash::info()`). `input::cursor()` returns position and
button mask. The compositor draws a cursor from that; the old test hook only
moved a counter.

## The polling contract

Three ways in, in this order, so a serial console keeps working next to a real
keyboard:

1. `input::read_byte()` — blocking; returns one terminal byte, for a line
   editor. Serial bytes win, then key characters, then escape sequences for
   navigation keys. `hlt` idles between polls.
2. `input::try_read()` — the same, non-blocking.
3. `input::next_event()` — one raw event, for the compositor. This is the only
   consumer that should see mouse and button events; `read_byte` skips them.

Only one consumer at a time may call these. The queue is single-consumer.

## Memory cost

| Item | Bytes |
| --- | --- |
| Event queue (64 events) | 512 |
| History ring (8 events) | 64 |
| Decoders and counters | < 64 |
| xHCI rings (command, event, ERST, DCBAA) | ~10 KiB, only when a controller exists |

## Where USB stops

`kernel/src/input/usb.rs` finds the xHCI function through PCI, maps its register
file, resets the controller, programs CONFIG, the device context base address
array, the command ring and the event ring, starts the controller and proves the
command path with a No-Op command whose completion event must arrive. It then
reads the root-hub port registers and reports what is connected.

It stops **before** slot allocation. The next slice has to add, in this order:

1. `Enable Slot` and `Address Device` with an input context for the default
   control endpoint,
2. a control transfer for the device and configuration descriptors,
3. an interface with class 3 (HID), subclass 1, protocol 1 (keyboard) or 2
   (mouse), then `SET_PROTOCOL` boot on interface 0,
4. the interrupt-IN endpoint, one transfer ring per endpoint, and a normal TRB
   chain with 8-byte boot reports,
5. a translator from the boot report to `Key`/`Mouse` events pushed into the
   same queue. The report byte layout is fixed: byte 0 modifiers, byte 1
   reserved, bytes 2..7 keycodes; the mouse report is buttons, dx, dy, wheel.

Interrupts from the controller are disabled on purpose: the command path is
polled. A transfer path needs the interrupt-IN event handler, which is the point
where a USB stack has to join the IRQ router to reach the ISA path's vector 0x21/0x2C contract.

No USB keyboard or mouse produces events today. The PS/2 path is the live one.

The command ring does not work yet either. On `-device qemu-xhci` the
controller answers the capability read (version 0x0100, 64 slots, 8 ports), the
reset completes, `USBCMD.RS` sticks with `HCH` clear, but the No-Op command
never posts a completion event and the poll times out. Until that is solved
there is no point in writing descriptors, slots or transfer rings. The next
things to check are the runtime register offset used for `ERSTBA`/`ERDP`, the
`ERSTBA` alignment the controller expects, and a read-back of `CRCR` after the
doorbell. The boot log therefore reports `no-op FAIL` and the HID line stays
`PLANNED`.

## Limits

* Scancode set 2 and set 3 are not decoded; the controller translates.
* NumLock is not tracked, so keypad keys always report their digit meaning.
* Pause/Break (`0xE1`) is ignored.
* Non-US layouts and dead keys are missing.
* Only the first xHCI controller is used, and only if it needs no scratchpad
  buffers.
* No hotplug handling for PS/2; a USB device added later is not enumerated.
* The queue drops the oldest event when full. That is a policy, not a bug, but
  it means a stalled consumer loses input.

## Tests

`cargo test -p angel-input` covers the pure parts on the host: letters, digits,
shift, caps lock including the release path, the `0xE0` prefix, right control,
negative mouse deltas, both overflow bits, resynchronisation, the IntelliMouse
wheel, button transitions, event encoding and the queue overflow rule.
`scripts/test.sh` runs these and asserts on the boot log lines the kernel prints
for the PS/2 bring-up and its own in-kernel self-test.
