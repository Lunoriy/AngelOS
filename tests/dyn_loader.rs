//! Host tests for the ELF dynamic loader helpers, relocation math, symbol
//! lookup, ELF layout checks, auxv layout and process cwd/env/credentials.
//!
//! Build and run with:
//!   rustc --edition 2021 --test tests/dyn_loader.rs -o build/dyn_loader_test
//!   ./build/dyn_loader_test

#![allow(dead_code)]

#[path = "../kernel/src/dynamic.rs"]
mod dynamic;
#[path = "../kernel/src/procenv.rs"]
mod procenv;

use dynamic::*;
use procenv::*;

const FLAT_BASE: u64 = 0x10_0000;
const MAIN_BIAS: u64 = 0x10_0000;
const LIB_BIAS: u64 = 0x11_0000;

fn put_u16(bytes: &mut [u8], offset: usize, value: u16) {
    bytes[offset..offset + 2].copy_from_slice(&value.to_le_bytes());
}

fn put_u32(bytes: &mut [u8], offset: usize, value: u32) {
    bytes[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
}

fn put_u64(bytes: &mut [u8], offset: usize, value: u64) {
    bytes[offset..offset + 8].copy_from_slice(&value.to_le_bytes());
}

fn put_string(bytes: &mut Vec<u8>, offset: usize, value: &str) {
    bytes[offset..offset + value.len()].copy_from_slice(value.as_bytes());
}

struct SymbolSpec {
    name: &'static str,
    value: u64,
    size: u64,
    shndx: u16,
    bind: u8,
    kind: u8,
}

impl SymbolSpec {
    fn defined(name: &'static str, value: u64, size: u64) -> Self {
        Self {
            name,
            value,
            size,
            shndx: 1,
            bind: STB_GLOBAL,
            kind: 1,
        }
    }

    fn undefined(name: &'static str, size: u64) -> Self {
        Self {
            name,
            value: 0,
            size,
            shndx: SHN_UNDEF,
            bind: STB_GLOBAL,
            kind: 0,
        }
    }
}

struct RelocSpec {
    offset: u64,
    kind: u32,
    symbol: u32,
    addend: i64,
    plt: bool,
}

impl RelocSpec {
    fn rela(offset: u64, kind: u32, symbol: u32, addend: i64) -> Self {
        Self {
            offset,
            kind,
            symbol,
            addend,
            plt: false,
        }
    }

    fn plt(offset: u64, kind: u32, symbol: u32) -> Self {
        Self {
            offset,
            kind,
            symbol,
            addend: 0,
            plt: true,
        }
    }
}

fn append(bytes: &mut Vec<u8>, data: &[u8], align: usize) -> usize {
    while bytes.len() % align != 0 {
        bytes.push(0);
    }
    let offset = bytes.len();
    bytes.extend_from_slice(data);
    offset
}

fn encode_symbol(name_offset: u32, spec: &SymbolSpec) -> [u8; 24] {
    let mut entry = [0u8; 24];
    put_u32(&mut entry, 0, name_offset);
    entry[4] = (spec.bind << 4) | (spec.kind & 0x0f);
    entry[5] = 0;
    put_u16(&mut entry, 6, spec.shndx);
    put_u64(&mut entry, 8, spec.value);
    put_u64(&mut entry, 16, spec.size);
    entry
}

fn encode_rela(spec: &RelocSpec) -> [u8; 24] {
    let mut entry = [0u8; 24];
    put_u64(&mut entry, 0, spec.offset);
    let info = ((spec.symbol as u64) << 32) | spec.kind as u64;
    put_u64(&mut entry, 8, info);
    put_u64(&mut entry, 16, spec.addend as u64);
    entry
}

/// Build a small ET_DYN shared-style ELF image with dynamic tables at file
/// offsets equal to their virtual addresses. Symbol indices in relocations are
/// 1-based indexes into `symbols` (index 0 is the null symbol).
fn build_object(
    symbols: &[SymbolSpec],
    relocs: &[RelocSpec],
    needed: &[&str],
    soname: Option<&str>,
) -> Vec<u8> {
    let mut bytes = vec![0u8; 64 + 2 * 56];
    let mut strtab = vec![0u8];
    let mut add_name = |text: &str| -> u64 {
        let offset = strtab.len() as u64;
        strtab.extend_from_slice(text.as_bytes());
        strtab.push(0);
        offset
    };
    let mut needed_offsets = Vec::new();
    for name in needed {
        needed_offsets.push(add_name(name));
    }
    let soname_offset = soname.map(|name| add_name(name));
    let mut symbol_offsets = Vec::new();
    for symbol in symbols {
        symbol_offsets.push(add_name(symbol.name));
    }

    let strtab_off = append(&mut bytes, &strtab, 8);
    let mut symtab = Vec::new();
    symtab.extend_from_slice(&[0u8; 24]);
    for (index, symbol) in symbols.iter().enumerate() {
        symtab.extend_from_slice(&encode_symbol(symbol_offsets[index] as u32, symbol));
    }
    let symtab_off = append(&mut bytes, &symtab, 8);

    let nchain = (symbols.len() + 1) as u32;
    let mut hash = Vec::new();
    hash.extend_from_slice(&1u32.to_le_bytes());
    hash.extend_from_slice(&nchain.to_le_bytes());
    hash.extend_from_slice(&0u32.to_le_bytes());
    for _ in 0..nchain {
        hash.extend_from_slice(&0u32.to_le_bytes());
    }
    let hash_off = append(&mut bytes, &hash, 8);

    let normal: Vec<&RelocSpec> = relocs.iter().filter(|item| !item.plt).collect();
    let plt: Vec<&RelocSpec> = relocs.iter().filter(|item| item.plt).collect();
    let mut rela_offset = 0u64;
    let mut rela_size = 0u64;
    if !normal.is_empty() {
        let mut table = Vec::new();
        for spec in &normal {
            table.extend_from_slice(&encode_rela(spec));
        }
        rela_offset = append(&mut bytes, &table, 8) as u64;
        rela_size = table.len() as u64;
    }
    let mut jmprel_offset = 0u64;
    let mut pltrel_size = 0u64;
    if !plt.is_empty() {
        let mut table = Vec::new();
        for spec in &plt {
            table.extend_from_slice(&encode_rela(spec));
        }
        jmprel_offset = append(&mut bytes, &table, 8) as u64;
        pltrel_size = table.len() as u64;
    }

    let mut dynamic = Vec::new();
    let tag = |dynamic: &mut Vec<u8>, kind: u64, value: u64| {
        dynamic.extend_from_slice(&kind.to_le_bytes());
        dynamic.extend_from_slice(&value.to_le_bytes());
    };
    for offset in &needed_offsets {
        tag(&mut dynamic, DT_NEEDED, *offset);
    }
    if let Some(offset) = soname_offset {
        tag(&mut dynamic, DT_SONAME, offset);
    }
    tag(&mut dynamic, DT_STRTAB, strtab_off as u64);
    tag(&mut dynamic, DT_STRSZ, strtab.len() as u64);
    tag(&mut dynamic, DT_SYMTAB, symtab_off as u64);
    tag(&mut dynamic, DT_SYMENT, 24);
    tag(&mut dynamic, DT_HASH, hash_off as u64);
    if rela_size != 0 {
        tag(&mut dynamic, DT_RELA, rela_offset);
        tag(&mut dynamic, DT_RELASZ, rela_size);
        tag(&mut dynamic, DT_RELAENT, 24);
    }
    if pltrel_size != 0 {
        tag(&mut dynamic, DT_JMPREL, jmprel_offset);
        tag(&mut dynamic, DT_PLTRELSZ, pltrel_size);
        tag(&mut dynamic, DT_PLTREL, 7);
    }
    tag(&mut dynamic, DT_NULL, 0);
    let dynamic_off = append(&mut bytes, &dynamic, 8);
    let dynamic_len = dynamic.len();

    let total = bytes.len();
    // ELF header.
    bytes[0..4].copy_from_slice(&[0x7F, b'E', b'L', b'F']);
    bytes[4] = 2;
    bytes[5] = 1;
    bytes[6] = 1;
    put_u16(&mut bytes, 16, ET_DYN);
    put_u16(&mut bytes, 18, EM_X86_64);
    put_u32(&mut bytes, 20, 1);
    put_u64(&mut bytes, 24, 0);
    put_u64(&mut bytes, 32, 64);
    put_u64(&mut bytes, 40, 0);
    put_u32(&mut bytes, 48, 0);
    put_u16(&mut bytes, 52, 64);
    put_u16(&mut bytes, 54, 56);
    put_u16(&mut bytes, 56, 2);
    put_u16(&mut bytes, 58, 64);
    put_u16(&mut bytes, 60, 0);
    put_u16(&mut bytes, 62, 0);
    // PT_LOAD covering the whole file.
    let load = 64;
    put_u32(&mut bytes, load, PT_LOAD);
    put_u32(&mut bytes, load + 4, PF_R | PF_W);
    put_u64(&mut bytes, load + 8, 0);
    put_u64(&mut bytes, load + 16, 0);
    put_u64(&mut bytes, load + 24, 0);
    put_u64(&mut bytes, load + 32, total as u64);
    put_u64(&mut bytes, load + 40, total as u64);
    put_u64(&mut bytes, load + 48, 0x1000);
    // PT_DYNAMIC.
    let dynamic_header = 64 + 56;
    put_u32(&mut bytes, dynamic_header, PT_DYNAMIC);
    put_u32(&mut bytes, dynamic_header + 4, PF_R | PF_W);
    put_u64(&mut bytes, dynamic_header + 8, dynamic_off as u64);
    put_u64(&mut bytes, dynamic_header + 16, dynamic_off as u64);
    put_u64(&mut bytes, dynamic_header + 24, 0);
    put_u64(&mut bytes, dynamic_header + 32, dynamic_len as u64);
    put_u64(&mut bytes, dynamic_header + 40, dynamic_len as u64);
    put_u64(&mut bytes, dynamic_header + 48, 8);
    bytes
}

struct FlatMemory {
    data: Vec<u8>,
}

impl FlatMemory {
    fn new() -> Self {
        Self {
            data: vec![0u8; 0x2_0000],
        }
    }

    fn index(&self, address: u64, length: usize) -> Result<usize, Error> {
        let offset = address.checked_sub(FLAT_BASE).ok_or(Error::BadRelocation)? as usize;
        if offset.checked_add(length).ok_or(Error::BadRelocation)? > self.data.len() {
            return Err(Error::BadRelocation);
        }
        Ok(offset)
    }

    fn set(&mut self, address: u64, bytes: &[u8]) {
        let index = self.index(address, bytes.len()).unwrap();
        self.data[index..index + bytes.len()].copy_from_slice(bytes);
    }

    fn get(&self, address: u64, length: usize) -> &[u8] {
        let index = self.index(address, length).unwrap();
        &self.data[index..index + length]
    }
}

impl Memory for FlatMemory {
    fn read_u64(&mut self, address: u64) -> Result<u64, Error> {
        let mut bytes = [0u8; 8];
        self.read_bytes(address, &mut bytes)?;
        Ok(u64::from_le_bytes(bytes))
    }

    fn write_u64(&mut self, address: u64, value: u64) -> Result<(), Error> {
        self.write_bytes(address, &value.to_le_bytes())
    }

    fn read_bytes(&mut self, address: u64, out: &mut [u8]) -> Result<(), Error> {
        let index = self.index(address, out.len())?;
        out.copy_from_slice(&self.data[index..index + out.len()]);
        Ok(())
    }

    fn write_bytes(&mut self, address: u64, data: &[u8]) -> Result<(), Error> {
        let index = self.index(address, data.len())?;
        self.data[index..index + data.len()].copy_from_slice(data);
        Ok(())
    }
}

fn library_bytes() -> Vec<u8> {
    build_object(
        &[
            SymbolSpec::defined("target_fn", 0x100, 0x20),
            SymbolSpec::defined("copy_value", 0x300, 4),
            SymbolSpec {
                name: "local_only",
                value: 0x180,
                size: 8,
                shndx: 1,
                bind: STB_LOCAL,
                kind: 1,
            },
        ],
        &[],
        &[],
        Some("libtest.so"),
    )
}

fn main_with(reloc: RelocSpec, symbol: SymbolSpec) -> (Vec<u8>, Vec<u8>) {
    let main_bytes = build_object(&[symbol], &[reloc], &["libtest.so"], None);
    (main_bytes, library_bytes())
}

fn run_one(reloc: RelocSpec, symbol: SymbolSpec, memory: &mut FlatMemory) -> Result<RelocStats, Error> {
    let (main_bytes, lib_bytes) = main_with(reloc, symbol);
    let main = Object::new("main", &main_bytes, MAIN_BIAS)?;
    let lib = Object::new("libtest.so", &lib_bytes, LIB_BIAS)?;
    let objects = [main, lib];
    apply_relocations(memory, &objects, 0)
}

#[test]
fn relative_relocation_adds_load_bias() {
    let mut memory = FlatMemory::new();
    let stats = run_one(
        RelocSpec::rela(0x800, R_X86_64_RELATIVE, 0, 0x1234),
        SymbolSpec::undefined("unused", 0),
        &mut memory,
    )
    .unwrap();
    assert_eq!(stats.relative, 1);
    assert_eq!(stats.total, 1);
    assert_eq!(
        memory.read_u64(MAIN_BIAS + 0x800).unwrap(),
        MAIN_BIAS + 0x1234
    );
}

#[test]
fn glob_dat_relocation_writes_symbol_value() {
    let mut memory = FlatMemory::new();
    let stats = run_one(
        RelocSpec::rela(0x808, R_X86_64_GLOB_DAT, 1, 0),
        SymbolSpec::undefined("target_fn", 0),
        &mut memory,
    )
    .unwrap();
    assert_eq!(stats.glob_dat, 1);
    assert_eq!(
        memory.read_u64(MAIN_BIAS + 0x808).unwrap(),
        LIB_BIAS + 0x100
    );
}

#[test]
fn jump_slot_relocation_writes_symbol_value() {
    let mut memory = FlatMemory::new();
    let stats = run_one(
        RelocSpec::plt(0x810, R_X86_64_JUMP_SLOT, 1),
        SymbolSpec::undefined("target_fn", 0),
        &mut memory,
    )
    .unwrap();
    assert_eq!(stats.jump_slot, 1);
    assert_eq!(
        memory.read_u64(MAIN_BIAS + 0x810).unwrap(),
        LIB_BIAS + 0x100
    );
}

#[test]
fn absolute_relocation_adds_the_addend() {
    let mut memory = FlatMemory::new();
    let stats = run_one(
        RelocSpec::rela(0x818, R_X86_64_64, 1, 0x10),
        SymbolSpec::undefined("target_fn", 0),
        &mut memory,
    )
    .unwrap();
    assert_eq!(stats.absolute, 1);
    assert_eq!(
        memory.read_u64(MAIN_BIAS + 0x818).unwrap(),
        LIB_BIAS + 0x110
    );
}

#[test]
fn copy_relocation_copies_the_definition_bytes() {
    let mut memory = FlatMemory::new();
    memory.set(LIB_BIAS + 0x300, &[4, 3, 2, 1, 9, 9]);
    let stats = run_one(
        RelocSpec::rela(0x820, R_X86_64_COPY, 1, 0),
        SymbolSpec::undefined("copy_value", 4),
        &mut memory,
    )
    .unwrap();
    assert_eq!(stats.copy, 1);
    assert_eq!(memory.get(MAIN_BIAS + 0x820, 6), &[4, 3, 2, 1, 0, 0]);
}

#[test]
fn missing_symbol_is_a_clear_error_not_a_panic() {
    let mut memory = FlatMemory::new();
    let result = run_one(
        RelocSpec::rela(0x828, R_X86_64_GLOB_DAT, 1, 0),
        SymbolSpec::undefined("nowhere", 0),
        &mut memory,
    );
    match result {
        Err(Error::MissingSymbol(name)) => assert_eq!(name.as_str(), "nowhere"),
        other => panic!("expected MissingSymbol, got {:?}", other),
    }
    // The formatted message names the missing symbol as well.
    let message = format!("{}", Error::MissingSymbol(SymbolName::new("nowhere")));
    assert!(message.contains("nowhere"), "{}", message);
}

#[test]
fn unknown_relocation_type_is_reported() {
    let mut memory = FlatMemory::new();
    let result = run_one(
        RelocSpec::rela(0x830, 1234, 0, 0),
        SymbolSpec::undefined("unused", 0),
        &mut memory,
    );
    assert_eq!(result, Err(Error::UnknownRelocation(1234)));
}

#[test]
fn symbols_resolve_in_load_order_and_locals_stay_hidden() {
    let main_bytes = build_object(
        &[
            SymbolSpec::defined("shared", 0x10, 8),
            SymbolSpec {
                name: "hidden",
                value: 0x18,
                size: 8,
                shndx: 1,
                bind: STB_LOCAL,
                kind: 1,
            },
        ],
        &[],
        &[],
        None,
    );
    let lib1_bytes = build_object(
        &[
            SymbolSpec::defined("shared", 0x20, 8),
            SymbolSpec::defined("lib_only", 0x30, 8),
        ],
        &[],
        &[],
        Some("lib1.so"),
    );
    let lib2_bytes = build_object(
        &[
            SymbolSpec::defined("shared", 0x40, 8),
            SymbolSpec::defined("lib_only", 0x50, 8),
        ],
        &[],
        &[],
        Some("lib2.so"),
    );
    let main = Object::new("main", &main_bytes, MAIN_BIAS).unwrap();
    let lib1 = Object::new("lib1.so", &lib1_bytes, LIB_BIAS).unwrap();
    let lib2 = Object::new("lib2.so", &lib2_bytes, LIB_BIAS + 0x10_0000).unwrap();
    let objects = [main, lib1, lib2];

    let shared = lookup_symbol(&objects, "shared").unwrap();
    assert_eq!(shared.object_index, 0);
    assert_eq!(shared.value, MAIN_BIAS + 0x10);

    let only = lookup_symbol(&objects, "lib_only").unwrap();
    assert_eq!(only.object_index, 1, "library order decides");
    assert_eq!(only.value, LIB_BIAS + 0x30);

    assert!(lookup_symbol(&objects, "hidden").is_none(), "local symbols are not exported");

    // Without the main definition the first library wins.
    let main_without = build_object(&[], &[], &[], None);
    let plain = Object::new("main", &main_without, MAIN_BIAS).unwrap();
    let lib1 = Object::new("lib1.so", &lib1_bytes, LIB_BIAS).unwrap();
    let lib2 = Object::new("lib2.so", &lib2_bytes, LIB_BIAS + 0x10_0000).unwrap();
    let objects = [plain, lib1, lib2];
    let shared = lookup_symbol(&objects, "shared").unwrap();
    assert_eq!(shared.object_index, 1);
    assert_eq!(shared.value, LIB_BIAS + 0x20);
}

#[test]
fn dynamic_section_lists_needed_and_soname() {
    let bytes = build_object(
        &[],
        &[],
        &["libalpha.so", "libbeta.so"],
        Some("libtest.so"),
    );
    let info = parse_dynamic(&bytes).unwrap().unwrap();
    assert_eq!(info.needed_count, 2);
    assert_eq!(needed_name(&bytes, &info, 0).unwrap(), "libalpha.so");
    assert_eq!(needed_name(&bytes, &info, 1).unwrap(), "libbeta.so");
    assert_eq!(soname(&bytes, &info).unwrap(), Some("libtest.so"));
}

#[test]
fn et_dyn_base_selection_honours_alignment_and_limit() {
    let cursor = 0x0000_0080_0000_1234u64;
    let align = 0x20_0000u64;
    let base = select_dyn_base(cursor, align, 0, 0x3000, 0x0000_0080_8000_0000).unwrap();
    assert_eq!(base % align, 0);
    assert!(base >= cursor);
    assert!(base + 0x3000 <= 0x0000_0080_8000_0000);

    // The image must fit inside the window below `limit`.
    assert_eq!(
        select_dyn_base(cursor, align, 0, 0x1000, base + 0x800),
        None
    );

    // Non-zero min_vaddr keeps the aligned load bias and maps above cursor.
    let bias = select_dyn_base(cursor, 0x1_0000, 0x1000, 0x2000, 0x0000_0080_8000_0000).unwrap();
    assert_eq!(bias % 0x1_0000, 0);
    assert!(bias + 0x1000 >= cursor);
    assert!(bias + 0x1000 + 0x2000 <= 0x0000_0080_8000_0000);

    // p_align 0/1 means the default page alignment.
    let page_base = select_dyn_base(cursor, 1, 0, 0x1000, 0x0000_0080_8000_0000).unwrap();
    assert_eq!(page_base % PAGE_SIZE, 0);
}

fn build_interp_image(interp: &[u8], stack_flags: u32) -> Vec<u8> {
    let phnum = 3usize;
    let header_end = 64 + phnum * 56;
    let interp_offset = header_end;
    let total = header_end + interp.len();
    let mut bytes = vec![0u8; total];
    bytes[0..4].copy_from_slice(&[0x7F, b'E', b'L', b'F']);
    bytes[4] = 2;
    bytes[5] = 1;
    bytes[6] = 1;
    put_u16(&mut bytes, 16, ET_DYN);
    put_u16(&mut bytes, 18, EM_X86_64);
    put_u32(&mut bytes, 20, 1);
    put_u64(&mut bytes, 24, 0x40);
    put_u64(&mut bytes, 32, 64);
    put_u16(&mut bytes, 52, 64);
    put_u16(&mut bytes, 54, 56);
    put_u16(&mut bytes, 56, phnum as u16);
    bytes[interp_offset..interp_offset + interp.len()].copy_from_slice(interp);

    let load = 64;
    put_u32(&mut bytes, load, PT_LOAD);
    put_u32(&mut bytes, load + 4, PF_R | PF_X);
    put_u64(&mut bytes, load + 8, 0);
    put_u64(&mut bytes, load + 16, 0);
    put_u64(&mut bytes, load + 32, total as u64);
    put_u64(&mut bytes, load + 40, total as u64);
    put_u64(&mut bytes, load + 48, 0x1000);

    let interp_header = load + 56;
    put_u32(&mut bytes, interp_header, PT_INTERP);
    put_u32(&mut bytes, interp_header + 4, PF_R);
    put_u64(&mut bytes, interp_header + 8, interp_offset as u64);
    put_u64(&mut bytes, interp_header + 16, interp_offset as u64);
    put_u64(&mut bytes, interp_header + 32, interp.len() as u64);
    put_u64(&mut bytes, interp_header + 40, interp.len() as u64);
    put_u64(&mut bytes, interp_header + 48, 1);

    let stack_header = interp_header + 56;
    put_u32(&mut bytes, stack_header, PT_GNU_STACK);
    put_u32(&mut bytes, stack_header + 4, stack_flags);
    put_u64(&mut bytes, stack_header + 40, 0x20000);
    put_u64(&mut bytes, stack_header + 48, 16);
    bytes
}

#[test]
fn pt_interp_is_parsed_and_validated() {
    let image = build_interp_image(b"/lib/angel-ld.so\0", PF_R | PF_W);
    let info = validate(&image, true).unwrap();
    assert_eq!(info.elf_type, ET_DYN);
    assert_eq!(info.interp, Some("/lib/angel-ld.so"));
    assert_eq!(info.stack_pages(), 32);
    assert_eq!(
        phdr_address(&image, 0x80_0000_0000, 64),
        Some(0x80_0000_0040)
    );

    let missing_nul = build_interp_image(b"/lib/no-nul", PF_R | PF_W);
    assert_eq!(validate(&missing_nul, false), Err(Error::BadInterp));

    let relative = build_interp_image(b"lib/angel-ld.so\0", PF_R | PF_W);
    assert_eq!(validate(&relative, false), Err(Error::BadInterp));
}

#[test]
fn pt_gnu_stack_rejects_executable_stack() {
    let executable = build_interp_image(b"/lib/angel-ld.so\0", PF_R | PF_W | PF_X);
    assert_eq!(validate(&executable, false), Err(Error::ExecutableStack));
    let valid = build_interp_image(b"/lib/angel-ld.so\0", PF_R | PF_W);
    let info = validate(&valid, false).unwrap();
    assert_eq!(info.stack.map(|stack| stack.size), Some(0x20000));
}

#[test]
fn auxv_has_the_expected_layout_and_optional_vdso() {
    let auxv = build_auxv(0x1000, 5, 0x2000, 0x3000, PAGE_SIZE, 0x4000, None);
    let kinds: Vec<u64> = auxv.entries().iter().map(|entry| entry.kind).collect();
    assert_eq!(
        kinds,
        vec![AT_PHDR, AT_PHNUM, AT_ENTRY, AT_BASE, AT_PAGESZ, AT_RANDOM, AT_NULL]
    );
    assert_eq!(auxv.get(AT_PHDR), Some(0x1000));
    assert_eq!(auxv.get(AT_PHNUM), Some(5));
    assert_eq!(auxv.get(AT_ENTRY), Some(0x2000));
    assert_eq!(auxv.get(AT_BASE), Some(0x3000));
    assert_eq!(auxv.get(AT_PAGESZ), Some(4096));
    assert_eq!(auxv.get(AT_RANDOM), Some(0x4000));
    assert_eq!(auxv.get(AT_SYSINFO_EHDR), None, "no vDSO is provided");
    assert_eq!(auxv.entries().last().map(|entry| entry.kind), Some(AT_NULL));
    assert_eq!(auxv.word_count(), 14);
    let mut words = [0u64; 20];
    assert_eq!(auxv.write_words(&mut words), 14);
    assert_eq!(&words[..6], &[AT_PHDR, 0x1000, AT_PHNUM, 5, AT_ENTRY, 0x2000]);
    assert_eq!(&words[12..14], &[AT_NULL, 0]);

    let with_vdso = build_auxv(1, 2, 3, 4, 4096, 5, Some(0x5000));
    assert_eq!(with_vdso.get(AT_SYSINFO_EHDR), Some(0x5000));
    assert_eq!(with_vdso.entries().len(), 8);
    assert_eq!(with_vdso.word_count(), 16);
}

#[test]
fn chdir_getcwd_round_trip() {
    let mut cwd = CwdPath::root();
    assert_eq!(cwd.as_str(), "/");
    cwd.chdir("/tmp").unwrap();
    assert_eq!(cwd.as_str(), "/tmp");
    cwd.chdir("nested/../other").unwrap();
    assert_eq!(cwd.as_str(), "/tmp/other");
    cwd.chdir("../../..").unwrap();
    assert_eq!(cwd.as_str(), "/");
    cwd.chdir("usr/lib").unwrap();
    assert_eq!(cwd.as_str(), "/usr/lib");
    cwd.chdir(".").unwrap();
    assert_eq!(cwd.as_str(), "/usr/lib");

    let mut out = [0u8; PATH_MAX];
    let len = cwd.resolve(".", &mut out).unwrap();
    assert_eq!(&out[..len], b"/usr/lib");

    let long = format!("/{}", "a".repeat(PATH_MAX));
    assert_eq!(cwd.chdir(&long), Err(PathError::TooLong));
    assert_eq!(cwd.as_str(), "/usr/lib");
}

#[test]
fn environment_block_keeps_entries_per_process() {
    let mut env = EnvBlock::new();
    assert!(env.is_empty());
    assert!(env.set("ANGEL=1"));
    assert!(env.set("PATH=/bin:/usr/bin"));
    assert_eq!(env.get("ANGEL"), Some("1"));
    assert_eq!(env.get("PATH"), Some("/bin:/usr/bin"));
    assert!(env.set("ANGEL=2"), "same key replaces");
    assert_eq!(env.len(), 2);
    assert_eq!(env.get("ANGEL"), Some("2"));
    assert!(!env.set("NOEQUALS"));
    assert!(!env.set("=value"));
    let mut copy = env;
    copy.clear();
    assert!(copy.is_empty());
    assert_eq!(env.len(), 2, "blocks are independent values");
    let mut out = [[0u8; ENV_ENTRY_MAX]; ENV_MAX];
    assert_eq!(env.snapshot(&mut out), 2);
    assert_eq!(&out[0][..env.byte_len(0)], b"ANGEL=2");
}

#[test]
fn syscall_numbers_and_credentials_match_the_abi() {
    assert_eq!(SYS_GETCWD, 79);
    assert_eq!(SYS_CHDIR, 80);
    assert_eq!(SYS_FCHDIR, 81);
    assert_eq!(SYS_GETUID, 102);
    assert_eq!(SYS_GETGID, 104);
    assert_eq!(SYS_GETEUID, 107);
    assert_eq!(SYS_GETEGID, 108);

    let root = Credentials::root();
    assert_eq!((root.uid, root.euid, root.gid, root.egid), (0, 0, 0, 0));
    let angel = Credentials::new(1000, 1001);
    assert_eq!(angel.uid, 1000);
    assert_eq!(angel.euid, 1000);
    assert_eq!(angel.gid, 1001);
    assert_eq!(angel.egid, 1001);
}
