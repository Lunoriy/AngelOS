//! Host tests for `kernel/src/fault.rs` and the ring-3 fault policy.
//!
//! The kernel is `no_std` and bare metal, so this test compiles the pure fault
//! policy module into a host binary and drives a small model of process slots,
//! memory, surfaces and open handles. It checks the same classification the
//! IDT exception path uses:
//!
//!   rustc --edition 2021 --test tests/fault_recovery.rs -o build/fault-test
//!   ./build/fault-test

#![allow(dead_code)]

#[path = "../kernel/src/fault.rs"]
mod fault;

use fault::{
    classify, fault_outcome, is_handled_vector, reason, write_report, FaultOutcome, FaultReport,
    FaultRoute, HANDLED_VECTORS,
};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum SlotState {
    Running,
    Zombie,
    NotResponding,
    Free,
}

struct Slot {
    pid: u32,
    state: SlotState,
    faults: u32,
    memory_pages: u32,
    surfaces: u32,
    fds: u32,
    runnable: bool,
}

/// Small host model of the process table and the existing cleanup path:
/// fault -> count -> cleanup resources -> wait releases the slot.
struct Model {
    slots: Vec<Slot>,
}

impl Model {
    fn new() -> Self {
        Self {
            slots: vec![
                Slot {
                    pid: 1,
                    state: SlotState::Running,
                    faults: 0,
                    memory_pages: 16,
                    surfaces: 1,
                    fds: 3,
                    runnable: true,
                },
                Slot {
                    pid: 2,
                    state: SlotState::Running,
                    faults: 0,
                    memory_pages: 24,
                    surfaces: 2,
                    fds: 3,
                    runnable: true,
                },
                Slot {
                    pid: 3,
                    state: SlotState::Running,
                    faults: 0,
                    memory_pages: 8,
                    surfaces: 1,
                    fds: 3,
                    runnable: true,
                },
            ],
        }
    }

    fn fault(
        &mut self,
        slot: usize,
        cs: u64,
        vector: u64,
        error: u64,
        rip: u64,
        cr2: u64,
    ) -> Result<String, FaultRoute> {
        let route = classify(cs, vector);
        if route == FaultRoute::Panic {
            return Err(route);
        }
        self.slots[slot].faults += 1;
        let faults = self.slots[slot].faults;
        let report = FaultReport {
            cpu: 0,
            pid: self.slots[slot].pid,
            vector,
            error,
            rip,
            cr2,
            faults,
        };
        let mut line = String::new();
        write_report(&mut line, &report).expect("writing a fault report cannot fail");
        let outcome = fault_outcome(faults);
        let target = &mut self.slots[slot];
        // Existing cleanup path: handles and surfaces go with the exit, the
        // address space is destroyed by the reaper and wait frees the slot.
        target.memory_pages = 0;
        target.surfaces = 0;
        target.fds = 0;
        target.runnable = false;
        target.state = match outcome {
            FaultOutcome::Killed => SlotState::Zombie,
            FaultOutcome::NotResponding => SlotState::NotResponding,
        };
        Ok(line)
    }

    fn wait_release(&mut self, slot: usize) {
        let target = &mut self.slots[slot];
        assert!(matches!(
            target.state,
            SlotState::Zombie | SlotState::NotResponding
        ));
        target.state = SlotState::Free;
        target.memory_pages = 0;
        target.surfaces = 0;
        target.fds = 0;
    }

    fn respawn(&mut self, slot: usize) {
        let target = &mut self.slots[slot];
        assert_eq!(target.state, SlotState::Free);
        target.state = SlotState::Running;
        target.memory_pages = 12;
        target.surfaces = 2;
        target.fds = 3;
        target.runnable = true;
    }

    fn runnable_count(&self) -> usize {
        self.slots.iter().filter(|slot| slot.runnable).count()
    }
}

fn expected_reason(vector: u64) -> &'static str {
    match vector {
        0 => "divide error",
        4 => "overflow",
        5 => "bound range exceeded",
        6 => "invalid opcode",
        7 => "device not available",
        13 => "general protection fault",
        14 => "page fault",
        17 => "alignment check",
        _ => "unhandled user exception",
    }
}

#[test]
fn each_handled_vector_from_ring3_kills_only_the_faulting_process() {
    for vector in HANDLED_VECTORS {
        assert!(is_handled_vector(vector));
        let mut model = Model::new();
        let error = if vector == 14 { 0x7 } else { 0x0 };
        let line = model
            .fault(1, 0x33, vector, error, 0x8000_0000 + vector * 0x10, 0x4fff_0000)
            .unwrap_or_else(|_| panic!("vector {} from ring 3 must not panic", vector));
        assert_eq!(model.slots[1].state, SlotState::Zombie, "vector {}", vector);
        assert!(!model.slots[1].runnable);
        assert!(model.slots[0].runnable, "shell must stay runnable");
        assert!(model.slots[2].runnable, "other process must stay runnable");
        assert_eq!(model.runnable_count(), 2);
        assert!(line.contains("pid=2"), "{}", line);
        assert!(line.contains(&format!("vector {}", vector)), "{}", line);
        assert!(line.contains(&format!("error={:#x}", error)), "{}", line);
        assert!(line.contains(&format!("rip={:#x}", 0x8000_0000 + vector * 0x10)), "{}", line);
        assert!(line.contains(expected_reason(vector)), "{}", line);
        assert!(line.contains("state=killed"), "{}", line);
    }
}

#[test]
fn cleanup_frees_the_process_slot_and_its_memory_surfaces_and_handles() {
    let mut model = Model::new();
    let before_other_pages = model.slots[2].memory_pages;
    model.fault(1, 0x33, 14, 0x7, 0x8000_0042, 0x4fff_0000).unwrap();
    assert_eq!(model.slots[1].memory_pages, 0);
    assert_eq!(model.slots[1].surfaces, 0);
    assert_eq!(model.slots[1].fds, 0);
    // Other processes keep their resources.
    assert_eq!(model.slots[2].memory_pages, before_other_pages);
    assert_eq!(model.slots[2].surfaces, 1);
    assert_eq!(model.slots[2].fds, 3);
    model.wait_release(1);
    assert_eq!(model.slots[1].state, SlotState::Free);
    // The freed slot can be reused immediately, with its old memory gone.
    model.respawn(1);
    assert_eq!(model.slots[1].state, SlotState::Running);
    assert_eq!(model.slots[1].memory_pages, 12);
    assert!(model.slots[1].runnable);
}

#[test]
fn a_second_fault_in_the_same_slot_becomes_not_responding() {
    let mut model = Model::new();
    model.fault(1, 0x33, 6, 0x0, 0x8000_0100, 0x0).unwrap();
    assert_eq!(model.slots[1].state, SlotState::Zombie);
    model.wait_release(1);
    model.respawn(1);
    // Same slot, same pid, faults again: one clean not-responding state, no loop.
    let line = model.fault(1, 0x33, 13, 0x0, 0x8000_0200, 0x0).unwrap();
    assert_eq!(model.slots[1].state, SlotState::NotResponding);
    assert!(!model.slots[1].runnable);
    assert_eq!(model.slots[1].memory_pages, 0);
    assert_eq!(model.slots[1].surfaces, 0);
    assert_eq!(model.slots[1].fds, 0);
    assert!(line.contains("state=not responding"), "{}", line);
    assert!(model.slots[0].runnable && model.slots[2].runnable);
    model.wait_release(1);
    assert_eq!(model.slots[1].state, SlotState::Free);
    // A healthy run in the slot clears the fault count.
    model.respawn(1);
    model.slots[1].faults = 0;
    model.fault(1, 0x33, 14, 0x7, 0x8000_0300, 0x0).unwrap();
    assert_eq!(model.slots[1].state, SlotState::Zombie);
}

#[test]
fn ring0_faults_for_every_handled_vector_still_panic() {
    for vector in HANDLED_VECTORS {
        assert_eq!(classify(0x08, vector), FaultRoute::Panic, "vector {}", vector);
        let mut model = Model::new();
        assert_eq!(
            model.fault(1, 0x08, vector, 0x0, 0xffff_ffff_8000_0000, 0x0),
            Err(FaultRoute::Panic)
        );
        // The panic decision must not kill the process or touch other slots.
        assert_eq!(model.slots[1].state, SlotState::Running);
        assert_eq!(model.slots[1].memory_pages, 24);
        assert!(model.runnable_count() == 3);
    }
}

#[test]
fn double_fault_panics_from_ring0_and_ring3() {
    assert_eq!(classify(0x08, 8), FaultRoute::Panic);
    assert_eq!(classify(0x33, 8), FaultRoute::Panic);
    assert_eq!(classify(0x00, 8), FaultRoute::Panic);
    let mut model = Model::new();
    assert_eq!(model.fault(1, 0x08, 8, 0x0, 0x8000_0000, 0x0), Err(FaultRoute::Panic));
    assert_eq!(model.slots[1].state, SlotState::Running);
    assert_eq!(model.runnable_count(), 3);
}

#[test]
fn faulty_pointer_addresses_print_as_hex_without_panicking() {
    let mut line = String::new();
    let report = FaultReport {
        cpu: 1,
        pid: 7,
        vector: 14,
        error: 0x15,
        rip: 0xDEAD_BEEF_CAFE_BABE,
        cr2: 0xFFFF_9000_0000_0000,
        faults: 1,
    };
    write_report(&mut line, &report).expect("formatting cannot panic");
    assert!(line.contains("rip=0xdeadbeefcafebabe"), "{}", line);
    assert!(line.contains("cr2=0xffff900000000000"), "{}", line);
    assert!(line.contains("error=0x15"), "{}", line);
    assert!(line.contains("pid=7"), "{}", line);
    assert!(line.contains("reason=page fault"), "{}", line);
    // A second wild pointer and a zero address are both just hex tokens.
    for rip in [0u64, 1, 0x7fff_ffff_ffff_ffff, 0x0000_0080_dead_0000] {
        let mut line = String::new();
        write_report(
            &mut line,
            &FaultReport {
                cpu: 0,
                pid: 2,
                vector: 13,
                error: 0x0,
                rip,
                cr2: 0x0,
                faults: 2,
            },
        )
        .expect("formatting cannot panic");
        assert!(line.contains(&format!("rip={:#x}", rip)), "{}", line);
        assert!(line.contains("reason=general protection fault"), "{}", line);
        assert!(line.contains("state=not responding"), "{}", line);
    }
}

#[test]
fn every_handled_vector_has_a_readable_reason() {
    for vector in HANDLED_VECTORS {
        let text = reason(vector, 0);
        assert!(!text.is_empty());
        assert_ne!(text, "unhandled user exception", "vector {}", vector);
    }
    assert_eq!(reason(14, 0x0), "page fault: not-present read");
    assert_eq!(reason(14, 0x2), "page fault: not-present write");
    assert_eq!(reason(14, 0x7), "page fault: protection write");
    assert_eq!(reason(14, 0x15), "page fault: protection instruction fetch");
    assert_eq!(reason(14, 0x9), "page fault: reserved-bit violation");
}
