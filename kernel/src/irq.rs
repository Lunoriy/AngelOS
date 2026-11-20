//! ANGEL IRQ — generic device interrupt routing.
//!
//! Device lines are routed through the IOAPIC with an allocated IDT vector and
//! a registered kernel handler. The current firmware-independent policy is:
//!
//! 1. root-bus PCI INTx pins are swizzled onto the chipset PIRQ links
//!    (`(slot + pin) & 3`),
//! 2. the ICH9 LPC bridge (00:1f.0, config 0x60..0x63) supplies the GSI for
//!    each link; a firmware-programmed `Interrupt Line` is only a fallback,
//! 3. a vector from 0x60..0x7F is allocated, the gate is installed and the
//!    IOAPIC redirection is unmasked with the line's polarity/trigger.
//!
//! Dispatch is lock-free: the assembly stub pushes its vector number, saves the
//! full register set and calls [`angel_irq_dispatch`]. The handler must clear
//! its device's level source before the dispatcher sends the LAPIC EOI.
//!
//! This is INTx routing. MSI/MSI-X programming and IRQ affinity are separate
//! features and are not claimed here.

use core::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicU8, AtomicUsize, Ordering};

use crate::{acpi, apic, interrupts, pci};

pub const VECTOR_BASE: u8 = 0x60;
pub const VECTOR_COUNT: usize = 159;
pub const VECTOR_END: u8 = VECTOR_BASE + (VECTOR_COUNT as u8 - 1);
const VECTOR_WORDS: usize = (VECTOR_COUNT + 63) / 64;

pub type Handler = fn();

#[derive(Clone, Copy)]
pub struct Route {
    pub vector: u8,
    pub gsi: u32,
    pub destination: u8,
    pub polarity_low: bool,
    pub level: bool,
    pub link: u8,
    pub pirq: u8,
    pub interrupt_line: u8,
    pub bus: u8,
    pub device: u8,
    pub function: u8,
    pub pin: u8,
    pub owner: &'static str,
}

#[derive(Clone, Copy)]
pub struct RouterInfo {
    pub lpc_found: bool,
    pub pirq: [u8; 4],
    pub routes: usize,
    pub free_vectors: usize,
    pub allocated_vectors: usize,
    pub deliveries: u64,
    pub rejected: u64,
}

struct Slot {
    used: AtomicBool,
    vector: AtomicU8,
    gsi: AtomicU32,
    destination: AtomicU8,
    polarity_low: AtomicBool,
    level: AtomicBool,
    link: AtomicU8,
    pirq: AtomicU8,
    interrupt_line: AtomicU8,
    bus: AtomicU8,
    device: AtomicU8,
    function: AtomicU8,
    pin: AtomicU8,
    handler: AtomicUsize,
    owner: AtomicUsize,
    deliveries: AtomicU64,
}

impl Slot {
    const fn new() -> Self {
        Self {
            used: AtomicBool::new(false),
            vector: AtomicU8::new(0),
            gsi: AtomicU32::new(0),
            destination: AtomicU8::new(0),
            polarity_low: AtomicBool::new(false),
            level: AtomicBool::new(false),
            link: AtomicU8::new(0),
            pirq: AtomicU8::new(0),
            interrupt_line: AtomicU8::new(0),
            bus: AtomicU8::new(0),
            device: AtomicU8::new(0),
            function: AtomicU8::new(0),
            pin: AtomicU8::new(0),
            handler: AtomicUsize::new(0),
            owner: AtomicUsize::new(0),
            deliveries: AtomicU64::new(0),
        }
    }
}

static SLOTS: [Slot; VECTOR_COUNT] = [const { Slot::new() }; VECTOR_COUNT];
static ALLOCATED: [AtomicU64; VECTOR_WORDS] = [const { AtomicU64::new(0) }; VECTOR_WORDS];
static REJECTED: AtomicU64 = AtomicU64::new(0);

macro_rules! irq_stub {
    ($number:literal, $name:ident) => {
        core::arch::global_asm!(concat!(
            ".section .text\n",
            ".globl angel_irq_", stringify!($number), "\n",
            "angel_irq_", stringify!($number), ":\n",
            "push ", stringify!($number), "\n",
            "jmp angel_irq_common\n"
        ));
    };
}

macro_rules! irq_decl {
    ($number:literal, $name:ident) => {
        extern "C" {
            fn $name();
        }
    };
}

// One stub per vector keeps the vector number available to the common path
// without reading mutable global state from assembly.
macro_rules! irq_all {
    ($macro:ident) => {
        $macro!(0, angel_irq_0);
        $macro!(1, angel_irq_1);
        $macro!(2, angel_irq_2);
        $macro!(3, angel_irq_3);
        $macro!(4, angel_irq_4);
        $macro!(5, angel_irq_5);
        $macro!(6, angel_irq_6);
        $macro!(7, angel_irq_7);
        $macro!(8, angel_irq_8);
        $macro!(9, angel_irq_9);
        $macro!(10, angel_irq_10);
        $macro!(11, angel_irq_11);
        $macro!(12, angel_irq_12);
        $macro!(13, angel_irq_13);
        $macro!(14, angel_irq_14);
        $macro!(15, angel_irq_15);
        $macro!(16, angel_irq_16);
        $macro!(17, angel_irq_17);
        $macro!(18, angel_irq_18);
        $macro!(19, angel_irq_19);
        $macro!(20, angel_irq_20);
        $macro!(21, angel_irq_21);
        $macro!(22, angel_irq_22);
        $macro!(23, angel_irq_23);
        $macro!(24, angel_irq_24);
        $macro!(25, angel_irq_25);
        $macro!(26, angel_irq_26);
        $macro!(27, angel_irq_27);
        $macro!(28, angel_irq_28);
        $macro!(29, angel_irq_29);
        $macro!(30, angel_irq_30);
        $macro!(31, angel_irq_31);
        $macro!(32, angel_irq_32);
        $macro!(33, angel_irq_33);
        $macro!(34, angel_irq_34);
        $macro!(35, angel_irq_35);
        $macro!(36, angel_irq_36);
        $macro!(37, angel_irq_37);
        $macro!(38, angel_irq_38);
        $macro!(39, angel_irq_39);
        $macro!(40, angel_irq_40);
        $macro!(41, angel_irq_41);
        $macro!(42, angel_irq_42);
        $macro!(43, angel_irq_43);
        $macro!(44, angel_irq_44);
        $macro!(45, angel_irq_45);
        $macro!(46, angel_irq_46);
        $macro!(47, angel_irq_47);
        $macro!(48, angel_irq_48);
        $macro!(49, angel_irq_49);
        $macro!(50, angel_irq_50);
        $macro!(51, angel_irq_51);
        $macro!(52, angel_irq_52);
        $macro!(53, angel_irq_53);
        $macro!(54, angel_irq_54);
        $macro!(55, angel_irq_55);
        $macro!(56, angel_irq_56);
        $macro!(57, angel_irq_57);
        $macro!(58, angel_irq_58);
        $macro!(59, angel_irq_59);
        $macro!(60, angel_irq_60);
        $macro!(61, angel_irq_61);
        $macro!(62, angel_irq_62);
        $macro!(63, angel_irq_63);
        $macro!(64, angel_irq_64);
        $macro!(65, angel_irq_65);
        $macro!(66, angel_irq_66);
        $macro!(67, angel_irq_67);
        $macro!(68, angel_irq_68);
        $macro!(69, angel_irq_69);
        $macro!(70, angel_irq_70);
        $macro!(71, angel_irq_71);
        $macro!(72, angel_irq_72);
        $macro!(73, angel_irq_73);
        $macro!(74, angel_irq_74);
        $macro!(75, angel_irq_75);
        $macro!(76, angel_irq_76);
        $macro!(77, angel_irq_77);
        $macro!(78, angel_irq_78);
        $macro!(79, angel_irq_79);
        $macro!(80, angel_irq_80);
        $macro!(81, angel_irq_81);
        $macro!(82, angel_irq_82);
        $macro!(83, angel_irq_83);
        $macro!(84, angel_irq_84);
        $macro!(85, angel_irq_85);
        $macro!(86, angel_irq_86);
        $macro!(87, angel_irq_87);
        $macro!(88, angel_irq_88);
        $macro!(89, angel_irq_89);
        $macro!(90, angel_irq_90);
        $macro!(91, angel_irq_91);
        $macro!(92, angel_irq_92);
        $macro!(93, angel_irq_93);
        $macro!(94, angel_irq_94);
        $macro!(95, angel_irq_95);
        $macro!(96, angel_irq_96);
        $macro!(97, angel_irq_97);
        $macro!(98, angel_irq_98);
        $macro!(99, angel_irq_99);
        $macro!(100, angel_irq_100);
        $macro!(101, angel_irq_101);
        $macro!(102, angel_irq_102);
        $macro!(103, angel_irq_103);
        $macro!(104, angel_irq_104);
        $macro!(105, angel_irq_105);
        $macro!(106, angel_irq_106);
        $macro!(107, angel_irq_107);
        $macro!(108, angel_irq_108);
        $macro!(109, angel_irq_109);
        $macro!(110, angel_irq_110);
        $macro!(111, angel_irq_111);
        $macro!(112, angel_irq_112);
        $macro!(113, angel_irq_113);
        $macro!(114, angel_irq_114);
        $macro!(115, angel_irq_115);
        $macro!(116, angel_irq_116);
        $macro!(117, angel_irq_117);
        $macro!(118, angel_irq_118);
        $macro!(119, angel_irq_119);
        $macro!(120, angel_irq_120);
        $macro!(121, angel_irq_121);
        $macro!(122, angel_irq_122);
        $macro!(123, angel_irq_123);
        $macro!(124, angel_irq_124);
        $macro!(125, angel_irq_125);
        $macro!(126, angel_irq_126);
        $macro!(127, angel_irq_127);
        $macro!(128, angel_irq_128);
        $macro!(129, angel_irq_129);
        $macro!(130, angel_irq_130);
        $macro!(131, angel_irq_131);
        $macro!(132, angel_irq_132);
        $macro!(133, angel_irq_133);
        $macro!(134, angel_irq_134);
        $macro!(135, angel_irq_135);
        $macro!(136, angel_irq_136);
        $macro!(137, angel_irq_137);
        $macro!(138, angel_irq_138);
        $macro!(139, angel_irq_139);
        $macro!(140, angel_irq_140);
        $macro!(141, angel_irq_141);
        $macro!(142, angel_irq_142);
        $macro!(143, angel_irq_143);
        $macro!(144, angel_irq_144);
        $macro!(145, angel_irq_145);
        $macro!(146, angel_irq_146);
        $macro!(147, angel_irq_147);
        $macro!(148, angel_irq_148);
        $macro!(149, angel_irq_149);
        $macro!(150, angel_irq_150);
        $macro!(151, angel_irq_151);
        $macro!(152, angel_irq_152);
        $macro!(153, angel_irq_153);
        $macro!(154, angel_irq_154);
        $macro!(155, angel_irq_155);
        $macro!(156, angel_irq_156);
        $macro!(157, angel_irq_157);
        $macro!(158, angel_irq_158);
    };
}

irq_all!(irq_stub);
irq_all!(irq_decl);

core::arch::global_asm!(
    r#"
    .section .text
    .globl angel_irq_common
angel_irq_common:
    push r15
    push r14
    push r13
    push r12
    push r11
    push r10
    push r9
    push r8
    push rdi
    push rsi
    push rbp
    push rbx
    push rdx
    push rcx
    push rax
    mov rbp, rsp
    sub rsp, 40
    and rsp, -16
    mov rdi, [rbp + 120]
    add rdi, 0x60
    call angel_irq_dispatch
    mov rsp, rbp
    pop rax
    pop rcx
    pop rdx
    pop rbx
    pop rbp
    pop rsi
    pop rdi
    pop r8
    pop r9
    pop r10
    pop r11
    pop r12
    pop r13
    pop r14
    pop r15
    add rsp, 8
    iretq
"#
);

fn stub_address(index: usize) -> usize {
    let stubs = [
        angel_irq_0 as *const () as usize,
        angel_irq_1 as *const () as usize,
        angel_irq_2 as *const () as usize,
        angel_irq_3 as *const () as usize,
        angel_irq_4 as *const () as usize,
        angel_irq_5 as *const () as usize,
        angel_irq_6 as *const () as usize,
        angel_irq_7 as *const () as usize,
        angel_irq_8 as *const () as usize,
        angel_irq_9 as *const () as usize,
        angel_irq_10 as *const () as usize,
        angel_irq_11 as *const () as usize,
        angel_irq_12 as *const () as usize,
        angel_irq_13 as *const () as usize,
        angel_irq_14 as *const () as usize,
        angel_irq_15 as *const () as usize,
        angel_irq_16 as *const () as usize,
        angel_irq_17 as *const () as usize,
        angel_irq_18 as *const () as usize,
        angel_irq_19 as *const () as usize,
        angel_irq_20 as *const () as usize,
        angel_irq_21 as *const () as usize,
        angel_irq_22 as *const () as usize,
        angel_irq_23 as *const () as usize,
        angel_irq_24 as *const () as usize,
        angel_irq_25 as *const () as usize,
        angel_irq_26 as *const () as usize,
        angel_irq_27 as *const () as usize,
        angel_irq_28 as *const () as usize,
        angel_irq_29 as *const () as usize,
        angel_irq_30 as *const () as usize,
        angel_irq_31 as *const () as usize,
        angel_irq_32 as *const () as usize,
        angel_irq_33 as *const () as usize,
        angel_irq_34 as *const () as usize,
        angel_irq_35 as *const () as usize,
        angel_irq_36 as *const () as usize,
        angel_irq_37 as *const () as usize,
        angel_irq_38 as *const () as usize,
        angel_irq_39 as *const () as usize,
        angel_irq_40 as *const () as usize,
        angel_irq_41 as *const () as usize,
        angel_irq_42 as *const () as usize,
        angel_irq_43 as *const () as usize,
        angel_irq_44 as *const () as usize,
        angel_irq_45 as *const () as usize,
        angel_irq_46 as *const () as usize,
        angel_irq_47 as *const () as usize,
        angel_irq_48 as *const () as usize,
        angel_irq_49 as *const () as usize,
        angel_irq_50 as *const () as usize,
        angel_irq_51 as *const () as usize,
        angel_irq_52 as *const () as usize,
        angel_irq_53 as *const () as usize,
        angel_irq_54 as *const () as usize,
        angel_irq_55 as *const () as usize,
        angel_irq_56 as *const () as usize,
        angel_irq_57 as *const () as usize,
        angel_irq_58 as *const () as usize,
        angel_irq_59 as *const () as usize,
        angel_irq_60 as *const () as usize,
        angel_irq_61 as *const () as usize,
        angel_irq_62 as *const () as usize,
        angel_irq_63 as *const () as usize,
        angel_irq_64 as *const () as usize,
        angel_irq_65 as *const () as usize,
        angel_irq_66 as *const () as usize,
        angel_irq_67 as *const () as usize,
        angel_irq_68 as *const () as usize,
        angel_irq_69 as *const () as usize,
        angel_irq_70 as *const () as usize,
        angel_irq_71 as *const () as usize,
        angel_irq_72 as *const () as usize,
        angel_irq_73 as *const () as usize,
        angel_irq_74 as *const () as usize,
        angel_irq_75 as *const () as usize,
        angel_irq_76 as *const () as usize,
        angel_irq_77 as *const () as usize,
        angel_irq_78 as *const () as usize,
        angel_irq_79 as *const () as usize,
        angel_irq_80 as *const () as usize,
        angel_irq_81 as *const () as usize,
        angel_irq_82 as *const () as usize,
        angel_irq_83 as *const () as usize,
        angel_irq_84 as *const () as usize,
        angel_irq_85 as *const () as usize,
        angel_irq_86 as *const () as usize,
        angel_irq_87 as *const () as usize,
        angel_irq_88 as *const () as usize,
        angel_irq_89 as *const () as usize,
        angel_irq_90 as *const () as usize,
        angel_irq_91 as *const () as usize,
        angel_irq_92 as *const () as usize,
        angel_irq_93 as *const () as usize,
        angel_irq_94 as *const () as usize,
        angel_irq_95 as *const () as usize,
        angel_irq_96 as *const () as usize,
        angel_irq_97 as *const () as usize,
        angel_irq_98 as *const () as usize,
        angel_irq_99 as *const () as usize,
        angel_irq_100 as *const () as usize,
        angel_irq_101 as *const () as usize,
        angel_irq_102 as *const () as usize,
        angel_irq_103 as *const () as usize,
        angel_irq_104 as *const () as usize,
        angel_irq_105 as *const () as usize,
        angel_irq_106 as *const () as usize,
        angel_irq_107 as *const () as usize,
        angel_irq_108 as *const () as usize,
        angel_irq_109 as *const () as usize,
        angel_irq_110 as *const () as usize,
        angel_irq_111 as *const () as usize,
        angel_irq_112 as *const () as usize,
        angel_irq_113 as *const () as usize,
        angel_irq_114 as *const () as usize,
        angel_irq_115 as *const () as usize,
        angel_irq_116 as *const () as usize,
        angel_irq_117 as *const () as usize,
        angel_irq_118 as *const () as usize,
        angel_irq_119 as *const () as usize,
        angel_irq_120 as *const () as usize,
        angel_irq_121 as *const () as usize,
        angel_irq_122 as *const () as usize,
        angel_irq_123 as *const () as usize,
        angel_irq_124 as *const () as usize,
        angel_irq_125 as *const () as usize,
        angel_irq_126 as *const () as usize,
        angel_irq_127 as *const () as usize,
        angel_irq_128 as *const () as usize,
        angel_irq_129 as *const () as usize,
        angel_irq_130 as *const () as usize,
        angel_irq_131 as *const () as usize,
        angel_irq_132 as *const () as usize,
        angel_irq_133 as *const () as usize,
        angel_irq_134 as *const () as usize,
        angel_irq_135 as *const () as usize,
        angel_irq_136 as *const () as usize,
        angel_irq_137 as *const () as usize,
        angel_irq_138 as *const () as usize,
        angel_irq_139 as *const () as usize,
        angel_irq_140 as *const () as usize,
        angel_irq_141 as *const () as usize,
        angel_irq_142 as *const () as usize,
        angel_irq_143 as *const () as usize,
        angel_irq_144 as *const () as usize,
        angel_irq_145 as *const () as usize,
        angel_irq_146 as *const () as usize,
        angel_irq_147 as *const () as usize,
        angel_irq_148 as *const () as usize,
        angel_irq_149 as *const () as usize,
        angel_irq_150 as *const () as usize,
        angel_irq_151 as *const () as usize,
        angel_irq_152 as *const () as usize,
        angel_irq_153 as *const () as usize,
        angel_irq_154 as *const () as usize,
        angel_irq_155 as *const () as usize,
        angel_irq_156 as *const () as usize,
        angel_irq_157 as *const () as usize,
        angel_irq_158 as *const () as usize,
    ];
    stubs.get(index).copied().unwrap_or(0)
}

/// Install all device gates. Called once after the own IDT is loaded; the
/// dispatcher itself reads only atomics and never takes a sleeping lock.
pub fn init() {
    for index in 0..VECTOR_COUNT {
        interrupts::install_irq_gate(VECTOR_BASE + index as u8, stub_address(index));
    }
}

fn find_lpc() -> Option<pci::Device> {
    for index in 0..pci::info().devices {
        let Some(device) = pci::device(index) else {
            break;
        };
        if device.bus == 0 && device.device == 0x1F && device.function == 0 {
            return Some(device);
        }
    }
    None
}

fn pirq_value(lpc: &pci::Device, link: u8) -> Option<u8> {
    pci::config_read_u8(lpc, 0x60 + link as u16)
}

/// Read the four PIRQ routing bytes without programming anything.
pub fn router_info() -> RouterInfo {
    let lpc = find_lpc();
    let mut pirq = [0xFFu8; 4];
    if let Some(lpc) = lpc.as_ref() {
        for link in 0..4u8 {
            if let Some(value) = pirq_value(lpc, link) {
                pirq[link as usize] = value;
            }
        }
    }
    let mut deliveries = 0u64;
    let mut routes = 0usize;
    for slot in &SLOTS {
        if slot.used.load(Ordering::Acquire) {
            routes += 1;
            deliveries += slot.deliveries.load(Ordering::Relaxed);
        }
    }
    let free_vectors = free_vector_count();
    RouterInfo {
        lpc_found: lpc.is_some(),
        pirq,
        routes,
        free_vectors,
        allocated_vectors: VECTOR_COUNT - free_vectors,
        deliveries,
        rejected: REJECTED.load(Ordering::Relaxed),
    }
}

fn vector_index(vector: u8) -> Option<usize> {
    if vector < VECTOR_BASE || vector > VECTOR_END {
        return None;
    }
    Some((vector - VECTOR_BASE) as usize)
}

/// Allocate the lowest free device vector. The bitmap covers the whole
/// 0x60..0xFE device window; fixed vectors (exceptions, PIC, LAPIC timer, IPIs,
/// IOAPIC probe and spurious) are outside this allocator.
pub fn alloc_vector() -> Option<u8> {
    for index in 0..VECTOR_COUNT {
        let word = index / 64;
        let bit = 1u64 << (index % 64);
        let mut bits = ALLOCATED[word].load(Ordering::Relaxed);
        loop {
            if bits & bit != 0 {
                break;
            }
            match ALLOCATED[word].compare_exchange_weak(
                bits,
                bits | bit,
                Ordering::AcqRel,
                Ordering::Relaxed,
            ) {
                Ok(_) => return Some(VECTOR_BASE + index as u8),
                Err(actual) => bits = actual,
            }
        }
    }
    None
}

pub fn free_vector(vector: u8) -> bool {
    let Some(index) = vector_index(vector) else {
        return false;
    };
    let word = index / 64;
    let bit = 1u64 << (index % 64);
    let previous = ALLOCATED[word].fetch_and(!bit, Ordering::AcqRel);
    previous & bit != 0
}

pub fn is_vector_allocated(vector: u8) -> bool {
    vector_index(vector)
        .map(|index| ALLOCATED[index / 64].load(Ordering::Relaxed) & (1u64 << (index % 64)) != 0)
        .unwrap_or(false)
}

pub fn free_vector_count() -> usize {
    (0..VECTOR_COUNT)
        .filter(|index| {
            ALLOCATED[index / 64].load(Ordering::Relaxed) & (1u64 << (index % 64)) == 0
        })
        .count()
}

#[derive(Clone, Copy)]
pub struct VectorTestReport {
    pub ok: bool,
    pub allocated: usize,
    pub free_after: usize,
    pub reused: bool,
    pub unique: bool,
    pub invalid_rejected: bool,
    pub double_free_rejected: bool,
    pub error: &'static str,
}

impl VectorTestReport {
    const EMPTY: Self = Self {
        ok: false,
        allocated: 0,
        free_after: 0,
        reused: false,
        unique: false,
        invalid_rejected: false,
        double_free_rejected: false,
        error: "not attempted",
    };
}

/// Exercise the allocator without programming IRQ hardware: exhaust the whole
/// device window, verify uniqueness, free one vector, reuse it, then free all.
pub fn vector_test() -> VectorTestReport {
    let mut report = VectorTestReport::EMPTY;
    if router_info().routes != 0 {
        report.error = "vector test needs no active routes";
        return report;
    }
    let mut vectors = [0u8; VECTOR_COUNT];
    let mut seen = [false; 256];
    let mut allocated = 0usize;
    while allocated < VECTOR_COUNT {
        let Some(vector) = alloc_vector() else {
            report.error = "allocator exhausted before the device window";
            for vector in &vectors[..allocated] {
                free_vector(*vector);
            }
            return report;
        };
        if seen[vector as usize] {
            report.error = "allocator returned a duplicate vector";
            for vector in &vectors[..allocated] {
                free_vector(*vector);
            }
            free_vector(vector);
            return report;
        }
        seen[vector as usize] = true;
        vectors[allocated] = vector;
        allocated += 1;
    }
    report.allocated = allocated;
    report.unique = true;

    if let Some(extra) = alloc_vector() {
        free_vector(extra);
        report.error = "allocator handed out an extra vector";
        for vector in &vectors[..allocated] {
            free_vector(*vector);
        }
        return report;
    }

    let free_one = vectors[7];
    let freed = free_vector(free_one);
    let reused = alloc_vector() == Some(free_one);
    for vector in &vectors[..allocated] {
        free_vector(*vector);
    }
    report.free_after = free_vector_count();
    report.reused = freed && reused;
    report.invalid_rejected = !free_vector(VECTOR_BASE - 1) && !free_vector(VECTOR_END + 1);
    report.double_free_rejected = !free_vector(vectors[0]);
    report.ok = report.allocated == VECTOR_COUNT
        && report.free_after == VECTOR_COUNT
        && report.reused
        && report.unique
        && report.invalid_rejected
        && report.double_free_rejected;
    report.error = if report.ok { "ok" } else { "allocator invariant failed" };
    report
}

fn alloc_slot() -> Option<usize> {
    let vector = alloc_vector()?;
    let index = vector_index(vector)?;
    let slot = &SLOTS[index];
    if slot
        .used
        .compare_exchange(false, true, Ordering::AcqRel, Ordering::Relaxed)
        .is_ok()
    {
        slot.vector.store(vector, Ordering::Release);
        Some(index)
    } else {
        // A vector marked free must not have a live slot. Recover the vector
        // rather than handing out a route table entry that is already in use.
        free_vector(vector);
        None
    }
}

fn clear_slot(index: usize) {
    let slot = &SLOTS[index];
    slot.handler.store(0, Ordering::Release);
    slot.owner.store(0, Ordering::Release);
    slot.vector.store(0, Ordering::Release);
    slot.gsi.store(0, Ordering::Release);
    slot.used.store(false, Ordering::Release);
}

/// Route one GSI to a fresh vector on the current CPU.
pub fn route_gsi(
    gsi: u32,
    handler: Handler,
    polarity_low: bool,
    level: bool,
    owner: &'static str,
) -> Result<Route, &'static str> {
    route_gsi_on(gsi, apic::cpuid_apic_id() as u8, handler, polarity_low, level, owner)
}

/// Route one GSI to a fresh vector and a handler on an explicit xAPIC
/// destination. The slot is published before the redirection is unmasked; the
/// readback confirms vector, mask and destination.
pub fn route_gsi_on(
    gsi: u32,
    destination: u8,
    handler: Handler,
    polarity_low: bool,
    level: bool,
    owner: &'static str,
) -> Result<Route, &'static str> {
    let Some(index) = alloc_slot() else {
        REJECTED.fetch_add(1, Ordering::Relaxed);
        return Err("no free IRQ vector");
    };
    let slot = &SLOTS[index];
    let vector = slot.vector.load(Ordering::Acquire);
    slot.vector.store(vector, Ordering::Release);
    slot.gsi.store(gsi, Ordering::Release);
    slot.destination.store(destination, Ordering::Release);
    slot.polarity_low.store(polarity_low, Ordering::Release);
    slot.level.store(level, Ordering::Release);
    slot.link.store(0xFF, Ordering::Release);
    slot.pirq.store(0xFF, Ordering::Release);
    slot.interrupt_line.store(0xFF, Ordering::Release);
    slot.bus.store(0, Ordering::Release);
    slot.device.store(0, Ordering::Release);
    slot.function.store(0, Ordering::Release);
    slot.pin.store(0, Ordering::Release);
    slot.handler.store(handler as usize, Ordering::Release);
    slot.owner.store(owner.as_ptr() as usize, Ordering::Release);
    slot.deliveries.store(0, Ordering::Release);

    let programmed = apic::set_redirection_flags(
        gsi,
        vector,
        destination,
        false,
        polarity_low,
        level,
    );
    if !programmed {
        let _ = apic::set_redirection_flags(gsi, vector, destination, true, polarity_low, level);
        clear_slot(index);
        free_vector(vector);
        REJECTED.fetch_add(1, Ordering::Relaxed);
        return Err("IOAPIC redirection readback failed");
    }

    Ok(Route {
        vector,
        gsi,
        destination,
        polarity_low,
        level,
        link: 0xFF,
        pirq: 0xFF,
        interrupt_line: 0xFF,
        bus: 0,
        device: 0,
        function: 0,
        pin: 0,
        owner,
    })
}

/// Route a root-bus PCI INTx pin through the ICH9 PIRQ links. Devices behind
/// bridges are rejected: their swizzle needs the bridge's secondary-bus
/// mapping, which this bounded router does not guess.
pub fn route_pci(device: &pci::Device, handler: Handler, owner: &'static str) -> Result<Route, &'static str> {
    route_pci_on(device, apic::cpuid_apic_id() as u8, handler, owner)
}

pub fn route_pci_on(device: &pci::Device, destination: u8, handler: Handler, owner: &'static str) -> Result<Route, &'static str> {
    if device.bus != 0 {
        REJECTED.fetch_add(1, Ordering::Relaxed);
        return Err("only root-bus PCI INTx is routed");
    }
    if device.interrupt_pin < 1 || device.interrupt_pin > 4 {
        REJECTED.fetch_add(1, Ordering::Relaxed);
        return Err("PCI function has no legacy INTx pin");
    }

    let lpc = find_lpc();
    let ich9 = lpc
        .as_ref()
        .map(|lpc| lpc.vendor == 0x8086 && lpc.device_id == 0x2918)
        .unwrap_or(false);
    // Standard root-bus swizzle: pin A=1, slot N -> link (N + pin - 1) & 3.
    // q35/ICH9 slots 25-31 are the exception: their INTA..INTD pins map
    // directly to PIRQA..PIRQD (the ACPI _PRT has prt_slot_lnkA for them).
    let link = if ich9 && device.device >= 25 {
        device.interrupt_pin - 1
    } else {
        ((device.device as u16 + device.interrupt_pin as u16 - 1) & 3) as u8
    };
    let (gsi, pirq_raw, polarity_low, level) = if let Some(lpc) = lpc {
        if let Some(raw) = pirq_value(&lpc, link) {
            if raw & 0x80 != 0 {
                REJECTED.fetch_add(1, Ordering::Relaxed);
                return Err("chipset PIRQ link is disabled");
            }
            // ICH9 APIC mode has a fixed PIRQA-H -> GSI 16-23 mapping; the
            // low nibble is the legacy PIC route (10/11 here). QEMU/ICH9 and
            // the hardware datasheet agree on the fixed APIC mapping.
            let gsi = if lpc.vendor == 0x8086 && lpc.device_id == 0x2918 {
                16 + link as u32
            } else {
                (raw & 0x0F) as u32
            };
            if gsi == 0 {
                REJECTED.fetch_add(1, Ordering::Relaxed);
                return Err("chipset PIRQ link has no APIC GSI");
            }
            (gsi, raw, true, true)
        } else {
            (0, 0, false, false)
        }
    } else {
        (0, 0, false, false)
    };

    let (gsi, pirq_raw, polarity_low, level) = if gsi != 0 {
        (gsi, pirq_raw, polarity_low, level)
    } else if device.interrupt_line >= 1 && device.interrupt_line <= 15 {
        let Some((fallback_gsi, flags)) = acpi::isa_irq_gsi(device.interrupt_line) else {
            REJECTED.fetch_add(1, Ordering::Relaxed);
            return Err("no GSI for PCI interrupt line");
        };
        let low = flags & 0b11 == 0b11;
        let level = (flags >> 2) & 0b11 == 0b11;
        (fallback_gsi, 0xFF, low, level)
    } else {
        REJECTED.fetch_add(1, Ordering::Relaxed);
        return Err("PCI INTx has no PIRQ route or valid interrupt line");
    };

    let mut route = route_gsi_on(gsi, destination, handler, polarity_low, level, owner)?;
    let index = (route.vector - VECTOR_BASE) as usize;
    if index < VECTOR_COUNT {
        let slot = &SLOTS[index];
        slot.link.store(link, Ordering::Release);
        slot.pirq.store(pirq_raw, Ordering::Release);
        slot.interrupt_line.store(device.interrupt_line, Ordering::Release);
        slot.bus.store(device.bus, Ordering::Release);
        slot.device.store(device.device, Ordering::Release);
        slot.function.store(device.function, Ordering::Release);
        slot.pin.store(device.interrupt_pin, Ordering::Release);
    }
    route.link = link;
    route.pirq = pirq_raw;
    route.interrupt_line = device.interrupt_line;
    route.bus = device.bus;
    route.device = device.device;
    route.function = device.function;
    route.pin = device.interrupt_pin;
    Ok(route)
}

/// Change the destination CPU of an active route without changing its vector,
/// GSI, polarity or trigger. The IOAPIC high word is read back.
pub fn set_affinity(vector: u8, destination: u8) -> Result<Route, &'static str> {
    let Some(index) = vector_index(vector) else {
        return Err("vector outside the device window");
    };
    let slot = &SLOTS[index];
    if !slot.used.load(Ordering::Acquire) {
        return Err("vector has no active route");
    }
    let gsi = slot.gsi.load(Ordering::Acquire);
    let polarity_low = slot.polarity_low.load(Ordering::Acquire);
    let level = slot.level.load(Ordering::Acquire);
    let flags = interrupts::irq_save();
    let programmed = apic::set_redirection_flags(
        gsi,
        vector,
        destination,
        false,
        polarity_low,
        level,
    );
    if programmed {
        slot.destination.store(destination, Ordering::Release);
    }
    interrupts::irq_restore(flags);
    if programmed {
        route_at(index).ok_or("route disappeared during affinity update")
    } else {
        Err("IOAPIC affinity readback failed")
    }
}

/// Mask and release a route. The vector is reusable only after the redirection
/// readback confirms its mask bit.
pub fn unroute(vector: u8) -> bool {
    if vector < VECTOR_BASE || vector > VECTOR_END {
        return false;
    }
    let index = (vector - VECTOR_BASE) as usize;
    let slot = &SLOTS[index];
    if !slot.used.load(Ordering::Acquire) {
        return false;
    }
    let gsi = slot.gsi.load(Ordering::Acquire);
    let destination = slot.destination.load(Ordering::Acquire);
    let polarity_low = slot.polarity_low.load(Ordering::Acquire);
    let level = slot.level.load(Ordering::Acquire);
    let masked = apic::set_redirection_flags(gsi, vector, destination, true, polarity_low, level);
    if masked {
        clear_slot(index);
        free_vector(vector);
    }
    masked
}

pub fn route_at(index: usize) -> Option<Route> {
    if index >= VECTOR_COUNT {
        return None;
    }
    let slot = &SLOTS[index];
    if !slot.used.load(Ordering::Acquire) {
        return None;
    }
    let owner_pointer = slot.owner.load(Ordering::Acquire) as *const u8;
    // The owner string is a static literal supplied at route time.
    let owner = if owner_pointer.is_null() {
        "?"
    } else {
        unsafe { core::str::from_utf8_unchecked(core::slice::from_raw_parts(owner_pointer, owner_len(owner_pointer))) }
    };
    Some(Route {
        vector: slot.vector.load(Ordering::Acquire),
        gsi: slot.gsi.load(Ordering::Acquire),
        destination: slot.destination.load(Ordering::Acquire),
        polarity_low: slot.polarity_low.load(Ordering::Acquire),
        level: slot.level.load(Ordering::Acquire),
        link: slot.link.load(Ordering::Acquire),
        pirq: slot.pirq.load(Ordering::Acquire),
        interrupt_line: slot.interrupt_line.load(Ordering::Acquire),
        bus: slot.bus.load(Ordering::Acquire),
        device: slot.device.load(Ordering::Acquire),
        function: slot.function.load(Ordering::Acquire),
        pin: slot.pin.load(Ordering::Acquire),
        owner,
    })
}

fn owner_len(pointer: *const u8) -> usize {
    // All owners are short static ASCII labels. Bounded to avoid following a
    // corrupt pointer indefinitely.
    let mut length = 0usize;
    while length < 64 {
        let byte = unsafe { core::ptr::read_volatile(pointer.add(length)) };
        if byte == 0 {
            break;
        }
        length += 1;
    }
    length
}

pub fn deliveries(vector: u8) -> u64 {
    if vector < VECTOR_BASE || vector > VECTOR_END {
        return 0;
    }
    SLOTS[(vector - VECTOR_BASE) as usize]
        .deliveries
        .load(Ordering::Relaxed)
}

#[no_mangle]
pub extern "C" fn angel_irq_dispatch(vector: u64) {
    let index = vector.wrapping_sub(VECTOR_BASE as u64) as usize;
    if index < VECTOR_COUNT {
        let slot = &SLOTS[index];
        if slot.used.load(Ordering::Acquire) {
            slot.deliveries.fetch_add(1, Ordering::Relaxed);
            let handler = slot.handler.load(Ordering::Acquire);
            if handler != 0 {
                let callback: Handler = unsafe { core::mem::transmute(handler) };
                callback();
            }
        }
    }
    // A level source stays asserted until its handler clears the device. EOI is
    // deliberately after the handler so the line cannot immediately retrigger.
    apic::eoi();
}
