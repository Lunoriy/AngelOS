//! ANGEL USB — xHCI bring-up with a HID boot keyboard, a HID boot mouse and
//! USB mass-storage sticks.
//!
//! The PCI pass already listed the controllers; this module takes the first
//! xHCI function, maps its register window, resets it, gives it a command ring,
//! an event ring, a scratchpad array when it asks for one, and the doorbells.
//! It then walks the root ports, resets each one that has a device, addresses
//! the device, reads its descriptors and selects the interface the
//! configuration descriptor declares:
//!
//! * a HID boot keyboard (subclass 1, protocol 1) or a HID boot mouse
//!   (protocol 2) gets one interrupt IN endpoint armed after the scan;
//! * an interface with class 8, subclass 6, protocol 0x50 gets the bulk-only
//!   transport: two bulk rings, one CBW/CSW page and one data page, all owned by
//!   that device, and INQUIRY, READ CAPACITY(10), READ(10) and WRITE(10) over it.
//!
//! Every device owns its own context page, endpoint-0 ring, interrupt ring,
//! report page, bulk rings and data pages, all indexed by the device index in
//! `usb_endpoints::Table`, and a transfer event is matched to its device by
//! slot id and endpoint id. A stick in any root port therefore works, not only
//! the first one, and the keyboard's ring cannot be moved by a storage command.
//!
//! Everything is polled: the controller runs with interrupts masked and the
//! shell thread drains the event ring. Every register wait has a deadline in
//! microseconds, so a controller that never answers costs one line in the boot
//! log and nothing else. A port status event after the boot scan runs the
//! same reset, slot, address, descriptor and configuration path for that one
//! port only: a connect adds a device and arms a HID interrupt endpoint, a
//! disconnect releases its slot and endpoints and leaves the other devices
//! alone. There is no hub support, no SuperSpeed streams and no suspend.

// The driver outgrew one file, so its body lives in four source files that
// this module includes in order. They share one scope: one controller, one
// endpoint table and one set of register helpers.
include!("xhci/part01.rs");
include!("xhci/part02.rs");
include!("xhci/part03.rs");
include!("xhci/part04.rs");
include!("xhci/legacy.rs");
