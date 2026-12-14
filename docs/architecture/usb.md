# USB keyboard

The kernel gets key bytes from three places: the serial console, the 8042
keyboard controller and, since this slice, an xHCI controller with one USB HID
boot keyboard. They all end in `kernel/src/input.rs`, and they all use the one
ASCII table in `kernel/src/keymap.rs`.

| File | Role |
| --- | --- |
| `kernel/src/xhci.rs` | xHCI controller, rings, enumeration, one interrupt IN endpoint |
| `kernel/src/xhci_core.rs` | ring pointers, bounded waits, HID boot-report decoder |
| `kernel/src/keymap.rs` | set-1 make code to byte; shared with PS/2 |
| `kernel/src/input.rs` | console order and the PS/2 scancode path |

`tests/xhci_hid.rs` compiles `keymap.rs` and `xhci_core.rs` into a host binary:

    rustc --edition 2021 --test tests/xhci_hid.rs -o build/xhci_hid_test
    ./build/xhci_hid_test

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
   `PORTSC.PRC` and `PORTSC.PED` with a speed.
6. `slot` — Enable Slot returned a slot and Address Device produced the address.
7. `config` / `endpoint` — a HID boot interface was selected, set to boot
   protocol, and its interrupt IN endpoint was configured.
8. `keyboard` — the endpoint is armed on its first report buffer.

Every wait has a deadline in microseconds (`RESET_TIMEOUT_US` and friends in
`kernel/src/xhci.rs`). A timeout prints which register did not change, the value
that was expected and the bound that expired, then the boot continues with PS/2
and the console.

## What is proven, what is not

Proven on a host (`tests/xhci_hid.rs`): the report decoder for letters, shift,
caps lock, control, enter, backspace, tab, space, an unknown usage code, a
rollover report, a held key and arrow keys; the enqueue and dequeue pointer wrap
including the Link TRB cycle; and that both wait helpers stop at their bound.

Not proven: anything that needs the controller. No xHCI hardware and no kernel
Rust toolchain were available, so the kernel build, the register sequence, the
port reset, enumeration and the interrupt IN transfer are unverified. Expect the
first real boot to need fixes in the TRB flags and the port power sequence.

## When the keyboard does not work

If `[ xhci ]` never appears, the kernel did not reach the USB step. If it says
`no xHCI function`, the machine has no xHCI controller (some boards expose
EHCI/OHCI only) and PS/2 or serial is all there is. If it stops at `reset`, the
controller is present but did not answer `HCRST`; the log names the register and
the timeout. If it reaches `running` but no `port` line follows, no device is
attached to a root port the driver can see. If a port is found but the log ends
in `[ xhci ] error`, the message names the failing step, and typing falls back
to PS/2, which is unchanged. In every one of these cases the boot finishes and
the shell still reads the serial console.

Only after the USB keyboard has delivered its first key byte does it outrank
PS/2; before that, PS/2 is asked first. `input.rs` decides that with
`xhci::keyboard_live()`.
