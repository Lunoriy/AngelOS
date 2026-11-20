//! ANGEL HW — the adaptive hardware engine (stage 1: detection).
//!
//! Everything the kernel needs to make hardware-dependent decisions is read
//! directly from CPUID: vendor, microarchitecture, topology (performance and
//! efficiency cores, SMT), cache hierarchy and instruction-set extensions.
//! Memory topology comes from the firmware memory map (see `memmap`).
//!
//! Later stages feed this data into ANGEL SCHED (core placement, cache-aware
//! scheduling) and ANGEL PERFORMANCE (profile tuning).

use core::arch::x86_64::{__cpuid, __cpuid_count, CpuidResult};

pub const F_SSE2: u64 = 1 << 0;
pub const F_SSE3: u64 = 1 << 1;
pub const F_SSSE3: u64 = 1 << 2;
pub const F_SSE41: u64 = 1 << 3;
pub const F_SSE42: u64 = 1 << 4;
pub const F_AVX: u64 = 1 << 5;
pub const F_FMA: u64 = 1 << 6;
pub const F_AES: u64 = 1 << 7;
pub const F_RDRAND: u64 = 1 << 8;
pub const F_POPCNT: u64 = 1 << 9;
pub const F_XSAVE: u64 = 1 << 10;
pub const F_OSXSAVE: u64 = 1 << 11;
pub const F_VMX: u64 = 1 << 12;
pub const F_SMEP: u64 = 1 << 13;
pub const F_SMAP: u64 = 1 << 14;
pub const F_FSGSBASE: u64 = 1 << 15;
pub const F_BMI1: u64 = 1 << 16;
pub const F_AVX2: u64 = 1 << 17;
pub const F_BMI2: u64 = 1 << 18;
pub const F_ERMS: u64 = 1 << 19;
pub const F_ADX: u64 = 1 << 20;
pub const F_SHA: u64 = 1 << 21;
pub const F_AVX512F: u64 = 1 << 22;
pub const F_AVX512BW: u64 = 1 << 23;
pub const F_AVX512VL: u64 = 1 << 24;
pub const F_AVX512DQ: u64 = 1 << 25;
pub const F_SVM: u64 = 1 << 26;
pub const F_NX: u64 = 1 << 27;
pub const F_LONG_MODE: u64 = 1 << 28;
pub const F_HYBRID: u64 = 1 << 29;
pub const F_INVARIANT_TSC: u64 = 1 << 30;

/// Names printed by `hw`, in reporting order.
pub const FEATURE_NAMES: &[(&str, u64)] = &[
    ("sse2", F_SSE2),
    ("sse3", F_SSE3),
    ("ssse3", F_SSSE3),
    ("sse4.1", F_SSE41),
    ("sse4.2", F_SSE42),
    ("avx", F_AVX),
    ("fma", F_FMA),
    ("avx2", F_AVX2),
    ("avx512f", F_AVX512F),
    ("avx512bw", F_AVX512BW),
    ("avx512vl", F_AVX512VL),
    ("avx512dq", F_AVX512DQ),
    ("aes", F_AES),
    ("sha", F_SHA),
    ("bmi1", F_BMI1),
    ("bmi2", F_BMI2),
    ("adx", F_ADX),
    ("popcnt", F_POPCNT),
    ("erms", F_ERMS),
    ("rdrand", F_RDRAND),
    ("xsave", F_XSAVE),
    ("osxsave", F_OSXSAVE),
    ("fsgsbase", F_FSGSBASE),
    ("smep", F_SMEP),
    ("smap", F_SMAP),
    ("nx", F_NX),
    ("vmx", F_VMX),
    ("svm", F_SVM),
    ("invtsc", F_INVARIANT_TSC),
    ("hybrid", F_HYBRID),
];

#[derive(Clone, Copy)]
pub struct CacheInfo {
    pub level: u8,
    pub kind: u8,
    pub size_kib: u32,
    pub ways: u16,
    pub line: u16,
    pub shared: u16,
}

impl CacheInfo {
    pub const EMPTY: CacheInfo = CacheInfo {
        level: 0,
        kind: 0,
        size_kib: 0,
        ways: 0,
        line: 0,
        shared: 0,
    };

    pub fn kind_name(&self) -> &'static str {
        match self.kind {
            1 => "data",
            2 => "instruction",
            3 => "unified",
            _ => "?",
        }
    }
}

pub struct CpuInfo {
    pub vendor: [u8; 12],
    pub brand: [u8; 48],
    pub brand_len: usize,
    pub family: u32,
    pub model: u32,
    pub stepping: u32,
    pub logical: u16,
    pub cores: u16,
    pub threads_per_core: u16,
    pub max_leaf: u32,
    pub max_ext_leaf: u32,
    pub features: u64,
    pub caches: [CacheInfo; 8],
    pub cache_count: usize,
    pub tsc_hz: u64,
    pub hybrid: bool,
}

impl CpuInfo {
    pub const EMPTY: CpuInfo = CpuInfo {
        vendor: [0; 12],
        brand: [0; 48],
        brand_len: 0,
        family: 0,
        model: 0,
        stepping: 0,
        logical: 1,
        cores: 1,
        threads_per_core: 1,
        max_leaf: 0,
        max_ext_leaf: 0,
        features: 0,
        caches: [CacheInfo::EMPTY; 8],
        cache_count: 0,
        tsc_hz: 0,
        hybrid: false,
    };

    pub fn vendor_str(&self) -> &str {
        core::str::from_utf8(&self.vendor).unwrap_or("unknown").trim_end_matches('\0')
    }

    pub fn brand_str(&self) -> &str {
        core::str::from_utf8(&self.brand[..self.brand_len]).unwrap_or("unknown")
    }

    pub fn has(&self, feature: u64) -> bool {
        self.features & feature != 0
    }

    /// Cache summary for one level/kind pair, if present.
    pub fn cache_by_id(&self, level: u8, kind: u8) -> Option<&CacheInfo> {
        for index in 0..self.cache_count {
            let cache = &self.caches[index];
            if cache.level == level && cache.kind == kind {
                return Some(cache);
            }
        }
        None
    }
}

static mut INFO: CpuInfo = CpuInfo::EMPTY;

pub fn info() -> &'static CpuInfo {
    unsafe { &*core::ptr::addr_of!(INFO) }
}

pub fn install(mut detected: CpuInfo) -> () {
    if detected.tsc_hz == 0 {
        detected.tsc_hz = info().tsc_hz;
    }
    unsafe {
        core::ptr::write(core::ptr::addr_of_mut!(INFO), detected);
    }
}

pub fn set_tsc_hz(hz: u64) {
    unsafe {
        let ptr = core::ptr::addr_of_mut!(INFO);
        (*ptr).tsc_hz = hz;
    }
}

fn cpuid_count(leaf: u32, subleaf: u32) -> CpuidResult {
    __cpuid_count(leaf, subleaf)
}

fn cpuid(leaf: u32) -> CpuidResult {
    __cpuid(leaf)
}

fn write_le(target: &mut [u8], offset: usize, value: u32) {
    let bytes = value.to_le_bytes();
    let mut index = 0;
    while index < 4 && offset + index < target.len() {
        target[offset + index] = bytes[index];
        index += 1;
    }
}

/// Detect the CPU. Pure CPUID: no firmware, no device tree, no platform tables.
pub fn detect() -> CpuInfo {
    let mut cpu = CpuInfo::EMPTY;

    let leaf0 = cpuid(0);
    cpu.max_leaf = leaf0.eax;
    write_le(&mut cpu.vendor, 0, leaf0.ebx);
    write_le(&mut cpu.vendor, 4, leaf0.edx);
    write_le(&mut cpu.vendor, 8, leaf0.ecx);

    let leaf1 = if cpu.max_leaf >= 1 { Some(cpuid(1)) } else { None };
    if let Some(leaf1) = leaf1 {
        let eax = leaf1.eax;
        let base_family = (eax >> 8) & 0xF;
        let ext_family = (eax >> 20) & 0xFF;
        let base_model = (eax >> 4) & 0xF;
        let ext_model = (eax >> 16) & 0xF;

        cpu.stepping = eax & 0xF;
        cpu.family = if base_family == 0xF { base_family + ext_family } else { base_family };
        cpu.model = if base_family == 0x6 || base_family == 0xF {
            base_model + (ext_model << 4)
        } else {
            base_model
        };
        cpu.logical = ((leaf1.ebx >> 16) & 0xFF) as u16;

        let mut features = 0u64;
        let ecx = leaf1.ecx;
        let edx = leaf1.edx;
        if edx & (1 << 26) != 0 {
            features |= F_SSE2;
        }
        if ecx & (1 << 0) != 0 {
            features |= F_SSE3;
        }
        if ecx & (1 << 9) != 0 {
            features |= F_SSSE3;
        }
        if ecx & (1 << 19) != 0 {
            features |= F_SSE41;
        }
        if ecx & (1 << 20) != 0 {
            features |= F_SSE42;
        }
        if ecx & (1 << 28) != 0 {
            features |= F_AVX;
        }
        if ecx & (1 << 12) != 0 {
            features |= F_FMA;
        }
        if ecx & (1 << 25) != 0 {
            features |= F_AES;
        }
        if ecx & (1 << 30) != 0 {
            features |= F_RDRAND;
        }
        if ecx & (1 << 23) != 0 {
            features |= F_POPCNT;
        }
        if ecx & (1 << 26) != 0 {
            features |= F_XSAVE;
        }
        if ecx & (1 << 27) != 0 {
            features |= F_OSXSAVE;
        }
        if ecx & (1 << 5) != 0 {
            features |= F_VMX;
        }
        cpu.features = features;
    }

    if cpu.max_leaf >= 7 {
        let leaf7 = cpuid_count(7, 0);
        let ebx = leaf7.ebx;
        if ebx & (1 << 7) != 0 {
            cpu.features |= F_SMEP;
        }
        if ebx & (1 << 20) != 0 {
            cpu.features |= F_SMAP;
        }
        if ebx & (1 << 0) != 0 {
            cpu.features |= F_FSGSBASE;
        }
        if ebx & (1 << 3) != 0 {
            cpu.features |= F_BMI1;
        }
        if ebx & (1 << 5) != 0 {
            cpu.features |= F_AVX2;
        }
        if ebx & (1 << 8) != 0 {
            cpu.features |= F_BMI2;
        }
        if ebx & (1 << 9) != 0 {
            cpu.features |= F_ERMS;
        }
        if ebx & (1 << 19) != 0 {
            cpu.features |= F_ADX;
        }
        if ebx & (1 << 29) != 0 {
            cpu.features |= F_SHA;
        }
        if ebx & (1 << 16) != 0 {
            cpu.features |= F_AVX512F;
        }
        if ebx & (1 << 30) != 0 {
            cpu.features |= F_AVX512BW;
        }
        if ebx & (1 << 31) != 0 {
            cpu.features |= F_AVX512VL;
        }
        if ebx & (1 << 17) != 0 {
            cpu.features |= F_AVX512DQ;
        }
        if (leaf7.edx >> 15) & 1 != 0 {
            cpu.hybrid = true;
            cpu.features |= F_HYBRID;
        }
    }

    // Extended leaves: brand string, long mode, NX, SVM, invariant TSC.
    let ext0 = cpuid(0x8000_0000);
    cpu.max_ext_leaf = ext0.eax;
    if cpu.max_ext_leaf >= 0x8000_0004 {
        let parts = [
            cpuid(0x8000_0002),
            cpuid(0x8000_0003),
            cpuid(0x8000_0004),
        ];
        for (index, part) in parts.iter().enumerate() {
            write_le(&mut cpu.brand, index * 16, part.eax);
            write_le(&mut cpu.brand, index * 16 + 4, part.ebx);
            write_le(&mut cpu.brand, index * 16 + 8, part.ecx);
            write_le(&mut cpu.brand, index * 16 + 12, part.edx);
        }
        // Some firmware/CPUID implementations pad the brand string with NULs
        // and spaces; the reported name is the text before the first NUL.
        let mut length = 48usize;
        let mut index = 0usize;
        while index < 48 {
            if cpu.brand[index] == 0 {
                length = index;
                break;
            }
            index += 1;
        }
        while length > 0 && cpu.brand[length - 1] == b' ' {
            length -= 1;
        }
        cpu.brand_len = length;
    }

    if cpu.max_ext_leaf >= 0x8000_0001 {
        let ext1 = cpuid(0x8000_0001);
        if ext1.ecx & (1 << 2) != 0 {
            cpu.features |= F_SVM;
        }
        if ext1.edx & (1 << 20) != 0 {
            cpu.features |= F_NX;
        }
        if ext1.edx & (1 << 29) != 0 {
            cpu.features |= F_LONG_MODE;
        }
    }
    if cpu.max_ext_leaf >= 0x8000_0007 {
        let ext7 = cpuid(0x8000_0007);
        if ext7.edx & (1 << 8) != 0 {
            cpu.features |= F_INVARIANT_TSC;
        }
    }

    // Topology: leaf 0x1F (V2 extended) or 0x0B (V1), SMT then core level.
    let (logical, threads_per_core) = topology(cpu.max_leaf, cpu.logical);
    cpu.logical = logical;
    cpu.threads_per_core = threads_per_core.max(1);
    cpu.cores = (logical / cpu.threads_per_core).max(1);

    detect_caches(&mut cpu);
    cpu
}

fn topology(max_leaf: u32, fallback_logical: u16) -> (u16, u16) {
    for leaf in [0x1F, 0x0B] {
        if max_leaf < leaf {
            continue;
        }
        let mut logical = 0u16;
        let mut threads_per_core = 0u16;
        for subleaf in 0..8 {
            let result = cpuid_count(leaf, subleaf);
            let count = (result.ebx & 0xFFFF) as u16;
            if count == 0 {
                break;
            }
            match result.ecx & 0xFF {
                1 => threads_per_core = count, // SMT level
                2 => logical = count,          // core level
                _ => {}
            }
        }
        if logical > 0 {
            return (logical, threads_per_core.max(1));
        }
    }
    (fallback_logical.max(1), 1)
}

fn detect_caches(cpu: &mut CpuInfo) {
    if cpu.max_leaf < 4 {
        return;
    }
    for subleaf in 0..16 {
        let result = cpuid_count(4, subleaf);
        let kind = (result.eax & 0x1F) as u8;
        if kind == 0 {
            break;
        }
        let level = ((result.eax >> 5) & 0x7) as u8;
        let shared = (((result.eax >> 14) & 0xFFF) + 1) as u16;
        let line = ((result.ebx & 0xFFF) + 1) as u16;
        let ways = (((result.ebx >> 22) & 0x3FF) + 1) as u16;
        let sets = result.ecx as u64 + 1;
        let size_bytes = ways as u64 * sets * line as u64 * shared as u64;
        if cpu.cache_count < cpu.caches.len() {
            cpu.caches[cpu.cache_count] = CacheInfo {
                level,
                kind,
                size_kib: (size_bytes / 1024) as u32,
                ways,
                line,
                shared,
            };
            cpu.cache_count += 1;
        }
    }
}
