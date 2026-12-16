//! ANGEL DYNAMIC — pure ELF64 dynamic-linker helpers.
//!
//! This module has no kernel dependencies so the host tests can compile it
//! directly. It validates ELF64 executables and shared objects, parses
//! `PT_DYNAMIC` / `DT_NEEDED`, resolves symbols through `DT_SYMTAB` and
//! `DT_STRTAB`, and applies x86-64 relocations through a small memory trait.

use core::fmt;

pub const PAGE_SIZE: u64 = 4096;
pub const ELF_HEADER_SIZE: usize = 64;
pub const PROGRAM_HEADER_SIZE: usize = 56;
pub const DYNAMIC_ENTRY_SIZE: usize = 16;
pub const SYMBOL_ENTRY_SIZE: usize = 24;
pub const RELA_ENTRY_SIZE: usize = 24;
pub const MAX_SYMBOLS: usize = 65536;
pub const MAX_NEEDED: usize = 16;
pub const MAX_ALIGN: u64 = 1 << 30;
pub const INTERP_MAX: usize = 128;

pub const ET_EXEC: u16 = 2;
pub const ET_DYN: u16 = 3;
pub const EM_X86_64: u16 = 62;

pub const PT_LOAD: u32 = 1;
pub const PT_DYNAMIC: u32 = 2;
pub const PT_INTERP: u32 = 3;
pub const PT_PHDR: u32 = 6;
pub const PT_GNU_STACK: u32 = 0x6474_e551;

pub const PF_X: u32 = 1;
pub const PF_W: u32 = 2;
pub const PF_R: u32 = 4;

pub const DT_NULL: u64 = 0;
pub const DT_NEEDED: u64 = 1;
pub const DT_PLTRELSZ: u64 = 2;
pub const DT_HASH: u64 = 4;
pub const DT_STRTAB: u64 = 5;
pub const DT_SYMTAB: u64 = 6;
pub const DT_RELA: u64 = 7;
pub const DT_RELASZ: u64 = 8;
pub const DT_RELAENT: u64 = 9;
pub const DT_STRSZ: u64 = 10;
pub const DT_SYMENT: u64 = 11;
pub const DT_SONAME: u64 = 14;
pub const DT_PLTREL: u64 = 20;
pub const DT_JMPREL: u64 = 23;
pub const DT_GNU_HASH: u64 = 0x6fff_fef5;

pub const R_X86_64_NONE: u32 = 0;
pub const R_X86_64_64: u32 = 1;
pub const R_X86_64_COPY: u32 = 5;
pub const R_X86_64_GLOB_DAT: u32 = 6;
pub const R_X86_64_JUMP_SLOT: u32 = 7;
pub const R_X86_64_RELATIVE: u32 = 8;

pub const STB_LOCAL: u8 = 0;
pub const STB_GLOBAL: u8 = 1;
pub const STB_WEAK: u8 = 2;
pub const STB_GNU_UNIQUE: u8 = 10;
pub const SHN_UNDEF: u16 = 0;
pub const SHT_DYNSYM: u32 = 11;

pub const AT_NULL: u64 = 0;
pub const AT_PHDR: u64 = 3;
pub const AT_PHNUM: u64 = 5;
pub const AT_PAGESZ: u64 = 6;
pub const AT_BASE: u64 = 7;
pub const AT_ENTRY: u64 = 9;
pub const AT_RANDOM: u64 = 25;
pub const AT_SYSINFO_EHDR: u64 = 33;
pub const MAX_AUXV: usize = 8;

#[derive(Clone, Copy, PartialEq, Eq)]
pub struct SymbolName {
    bytes: [u8; INTERP_MAX],
    len: usize,
}

impl SymbolName {
    pub const EMPTY: Self = Self {
        bytes: [0; INTERP_MAX],
        len: 0,
    };

    pub fn new(name: &str) -> Self {
        let mut result = Self::EMPTY;
        let bytes = name.as_bytes();
        let count = bytes.len().min(INTERP_MAX - 1);
        result.bytes[..count].copy_from_slice(&bytes[..count]);
        result.len = count;
        result
    }

    pub fn as_str(&self) -> &str {
        core::str::from_utf8(&self.bytes[..self.len]).unwrap_or("?")
    }
}

impl fmt::Display for SymbolName {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "'{}'", self.as_str())
    }
}

impl fmt::Debug for SymbolName {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Display::fmt(self, f)
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Error {
    TooShort,
    BadMagic,
    Not64Bit,
    NotLittleEndian,
    WrongType,
    WrongMachine,
    BadHeaderSize,
    BadProgramHeaders,
    BadSegment,
    BadAlignment,
    BadAddress,
    WriteExecute,
    Overlap,
    NoEntry,
    EntryNotExecutable,
    ExecutableStack,
    BadStack,
    BadInterp,
    BadDynamic,
    BadSymbolTable,
    BadStringTable,
    BadRelocation,
    UnknownRelocation(u32),
    MissingSymbol(SymbolName),
    LibraryNotFound(SymbolName),
    OutOfMemory,
}

impl fmt::Debug for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Display::fmt(self, f)
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::TooShort => f.write_str("ELF image is too short"),
            Error::BadMagic => f.write_str("bad ELF magic"),
            Error::Not64Bit => f.write_str("not a 64-bit ELF image"),
            Error::NotLittleEndian => f.write_str("not a little-endian ELF image"),
            Error::WrongType => f.write_str("unsupported ELF type (expected ET_EXEC or ET_DYN)"),
            Error::WrongMachine => f.write_str("unsupported ELF machine (expected x86-64)"),
            Error::BadHeaderSize => f.write_str("bad ELF header size"),
            Error::BadProgramHeaders => f.write_str("bad ELF program header table"),
            Error::BadSegment => f.write_str("bad ELF PT_LOAD segment"),
            Error::BadAlignment => f.write_str("bad ELF segment alignment"),
            Error::BadAddress => f.write_str("ELF segment outside the user address window"),
            Error::WriteExecute => f.write_str("ELF segment requests write and execute"),
            Error::Overlap => f.write_str("ELF segments overlap an existing mapping"),
            Error::NoEntry => f.write_str("ELF image has no entry point"),
            Error::EntryNotExecutable => f.write_str("ELF entry point is not executable"),
            Error::ExecutableStack => f.write_str("elf: PT_GNU_STACK requests an executable stack"),
            Error::BadStack => f.write_str("elf: invalid PT_GNU_STACK"),
            Error::BadInterp => f.write_str("elf: invalid PT_INTERP"),
            Error::BadDynamic => f.write_str("elf: invalid PT_DYNAMIC section"),
            Error::BadSymbolTable => f.write_str("elf: invalid dynamic symbol table"),
            Error::BadStringTable => f.write_str("elf: invalid dynamic string table"),
            Error::BadRelocation => f.write_str("elf: invalid relocation entry"),
            Error::UnknownRelocation(kind) => write!(f, "elf: unsupported relocation type {}", kind),
            Error::MissingSymbol(name) => write!(f, "elf: missing symbol {}", name),
            Error::LibraryNotFound(name) => write!(f, "elf: shared library not found: {}", name),
            Error::OutOfMemory => f.write_str("elf: out of memory"),
        }
    }
}

fn read_u16(bytes: &[u8], offset: usize) -> Option<u16> {
    let slice = bytes.get(offset..offset + 2)?;
    Some(u16::from_le_bytes([slice[0], slice[1]]))
}

fn read_u32(bytes: &[u8], offset: usize) -> Option<u32> {
    let slice = bytes.get(offset..offset + 4)?;
    Some(u32::from_le_bytes([slice[0], slice[1], slice[2], slice[3]]))
}

fn read_u64(bytes: &[u8], offset: usize) -> Option<u64> {
    let slice = bytes.get(offset..offset + 8)?;
    let mut value = [0u8; 8];
    value.copy_from_slice(slice);
    Some(u64::from_le_bytes(value))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Segment {
    pub kind: u32,
    pub flags: u32,
    pub offset: u64,
    pub vaddr: u64,
    pub filesz: u64,
    pub memsz: u64,
    pub align: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct StackInfo {
    pub size: u64,
    pub flags: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ImageInfo<'a> {
    pub elf_type: u16,
    pub entry: u64,
    pub phoff: u64,
    pub phentsize: u64,
    pub phnum: u64,
    pub min_vaddr: u64,
    pub max_vaddr: u64,
    pub max_align: u64,
    pub interp: Option<&'a str>,
    pub stack: Option<StackInfo>,
}

impl<'a> ImageInfo<'a> {
    pub fn image_size(&self) -> u64 {
        let min_page = self.min_vaddr & !(PAGE_SIZE - 1);
        self.max_vaddr.saturating_sub(min_page)
    }

    pub fn required_align(&self) -> u64 {
        if self.max_align <= 1 {
            PAGE_SIZE
        } else {
            self.max_align.max(PAGE_SIZE)
        }
    }

    pub fn stack_pages(&self) -> u64 {
        let requested = self.stack.map(|stack| stack.size).unwrap_or(0);
        let pages = if requested == 0 {
            15
        } else {
            (requested + PAGE_SIZE - 1) / PAGE_SIZE
        };
        pages.clamp(15, 64)
    }
}

pub fn program_header<'a>(bytes: &'a [u8], index: u64) -> Result<Segment, Error> {
    let phoff = read_u64(bytes, 32).ok_or(Error::TooShort)? as usize;
    let phentsize = read_u16(bytes, 54).ok_or(Error::TooShort)? as usize;
    let phnum = read_u16(bytes, 56).ok_or(Error::TooShort)? as usize;
    if phentsize < PROGRAM_HEADER_SIZE || index as usize >= phnum {
        return Err(Error::BadProgramHeaders);
    }
    let offset = phoff
        .checked_add((index as usize).checked_mul(phentsize).ok_or(Error::BadProgramHeaders)?)
        .ok_or(Error::BadProgramHeaders)?;
    if offset.checked_add(PROGRAM_HEADER_SIZE).ok_or(Error::BadProgramHeaders)? > bytes.len() {
        return Err(Error::BadProgramHeaders);
    }
    Ok(Segment {
        kind: read_u32(bytes, offset).ok_or(Error::BadProgramHeaders)?,
        flags: read_u32(bytes, offset + 4).ok_or(Error::BadProgramHeaders)?,
        offset: read_u64(bytes, offset + 8).ok_or(Error::BadProgramHeaders)?,
        vaddr: read_u64(bytes, offset + 16).ok_or(Error::BadProgramHeaders)?,
        filesz: read_u64(bytes, offset + 32).ok_or(Error::BadProgramHeaders)?,
        memsz: read_u64(bytes, offset + 40).ok_or(Error::BadProgramHeaders)?,
        align: read_u64(bytes, offset + 48).ok_or(Error::BadProgramHeaders)?,
    })
}

fn valid_align(align: u64) -> bool {
    align == 0 || align == 1 || (align.is_power_of_two() && align <= MAX_ALIGN)
}

/// Validate an ELF64 image and extract its load layout. `require_entry` is
/// false for shared objects, whose entry point is usually zero.
pub fn validate<'a>(bytes: &'a [u8], require_entry: bool) -> Result<ImageInfo<'a>, Error> {
    if bytes.len() < ELF_HEADER_SIZE {
        return Err(Error::TooShort);
    }
    if bytes[0..4] != [0x7F, b'E', b'L', b'F'] {
        return Err(Error::BadMagic);
    }
    if bytes[4] != 2 {
        return Err(Error::Not64Bit);
    }
    if bytes[5] != 1 {
        return Err(Error::NotLittleEndian);
    }
    let elf_type = read_u16(bytes, 16).ok_or(Error::TooShort)?;
    if elf_type != ET_EXEC && elf_type != ET_DYN {
        return Err(Error::WrongType);
    }
    if read_u16(bytes, 18).ok_or(Error::TooShort)? != EM_X86_64 {
        return Err(Error::WrongMachine);
    }
    if read_u16(bytes, 52).ok_or(Error::TooShort)? as usize != ELF_HEADER_SIZE {
        return Err(Error::BadHeaderSize);
    }
    let entry = read_u64(bytes, 24).ok_or(Error::TooShort)?;
    let phoff = read_u64(bytes, 32).ok_or(Error::TooShort)?;
    let phentsize = read_u16(bytes, 54).ok_or(Error::TooShort)? as usize;
    let phnum = read_u16(bytes, 56).ok_or(Error::TooShort)? as usize;
    if phnum == 0 || phentsize < PROGRAM_HEADER_SIZE {
        return Err(Error::BadProgramHeaders);
    }
    let table_size = phentsize.checked_mul(phnum).ok_or(Error::BadProgramHeaders)?;
    let table_end = (phoff as usize)
        .checked_add(table_size)
        .ok_or(Error::BadProgramHeaders)?;
    if table_end > bytes.len() {
        return Err(Error::BadProgramHeaders);
    }

    let mut saw_load = false;
    let mut entry_mapped = false;
    let mut min_vaddr = u64::MAX;
    let mut max_vaddr = 0u64;
    let mut max_align = 1u64;
    let mut ranges = [(0u64, 0u64); 32];
    let mut range_count = 0usize;
    let mut interp: Option<&'a str> = None;
    let mut stack: Option<StackInfo> = None;
    let mut dynamic_count = 0usize;

    for index in 0..phnum {
        let header = program_header(bytes, index as u64)?;
        match header.kind {
            PT_LOAD => {
                saw_load = true;
                if header.filesz > header.memsz || !valid_align(header.align) {
                    return Err(Error::BadAlignment);
                }
                if header.offset % PAGE_SIZE != header.vaddr % PAGE_SIZE {
                    return Err(Error::BadAlignment);
                }
                if header.align > 1 && header.vaddr % header.align != header.offset % header.align {
                    return Err(Error::BadAlignment);
                }
                if header.offset.checked_add(header.filesz).ok_or(Error::BadSegment)? > bytes.len() as u64 {
                    return Err(Error::BadSegment);
                }
                if header.memsz == 0 {
                    return Err(Error::BadSegment);
                }
                if header.flags & PF_W != 0 && header.flags & PF_X != 0 {
                    return Err(Error::WriteExecute);
                }
                if header.flags & (PF_R | PF_W | PF_X) == 0 {
                    return Err(Error::BadSegment);
                }
                let end = header.vaddr.checked_add(header.memsz).ok_or(Error::BadSegment)?;
                for previous in 0..range_count {
                    let (start, previous_end) = ranges[previous];
                    if header.vaddr < previous_end && start < end {
                        return Err(Error::Overlap);
                    }
                }
                if range_count < ranges.len() {
                    ranges[range_count] = (header.vaddr, end);
                    range_count += 1;
                }
                min_vaddr = min_vaddr.min(header.vaddr);
                max_vaddr = max_vaddr.max(end);
                if header.align > max_align {
                    max_align = header.align;
                }
                if entry >= header.vaddr && entry < end && header.flags & PF_X != 0 {
                    entry_mapped = true;
                }
            }
            PT_INTERP => {
                if interp.is_some() || header.filesz < 2 || header.filesz > INTERP_MAX as u64 {
                    return Err(Error::BadInterp);
                }
                let start = header.offset as usize;
                let end = start.checked_add(header.filesz as usize).ok_or(Error::BadInterp)?;
                let raw = bytes.get(start..end).ok_or(Error::BadInterp)?;
                let nul = raw.iter().position(|byte| *byte == 0).ok_or(Error::BadInterp)?;
                if nul == 0 || raw[nul] != 0 {
                    return Err(Error::BadInterp);
                }
                if nul + 1 != raw.len() {
                    return Err(Error::BadInterp);
                }
                let path = core::str::from_utf8(&raw[..nul]).map_err(|_| Error::BadInterp)?;
                if !path.starts_with('/') || path.bytes().any(|byte| byte == 0) {
                    return Err(Error::BadInterp);
                }
                interp = Some(path);
            }
            PT_GNU_STACK => {
                if stack.is_some() {
                    return Err(Error::BadStack);
                }
                if header.flags & PF_X != 0 {
                    return Err(Error::ExecutableStack);
                }
                if header.flags & PF_W == 0 {
                    return Err(Error::BadStack);
                }
                stack = Some(StackInfo {
                    size: header.memsz,
                    flags: header.flags,
                });
            }
            PT_DYNAMIC => {
                dynamic_count += 1;
                if dynamic_count > 1 {
                    return Err(Error::BadDynamic);
                }
                if header.offset.checked_add(header.filesz).ok_or(Error::BadDynamic)? > bytes.len() as u64 {
                    return Err(Error::BadDynamic);
                }
            }
            _ => {}
        }
    }
    if !saw_load {
        return Err(Error::BadProgramHeaders);
    }
    if require_entry && !entry_mapped {
        return Err(Error::EntryNotExecutable);
    }
    Ok(ImageInfo {
        elf_type,
        entry,
        phoff,
        phentsize: phentsize as u64,
        phnum: phnum as u64,
        min_vaddr,
        max_vaddr,
        max_align,
        interp,
        stack,
    })
}

/// Translate a link-time virtual address to a file offset using PT_LOAD.
pub fn vaddr_to_offset(bytes: &[u8], vaddr: u64) -> Option<usize> {
    let phnum = read_u16(bytes, 56)? as usize;
    for index in 0..phnum {
        let header = program_header(bytes, index as u64).ok()?;
        if header.kind != PT_LOAD {
            continue;
        }
        let end = header.vaddr.checked_add(header.filesz)?;
        if vaddr >= header.vaddr && vaddr < end {
            let delta = vaddr - header.vaddr;
            let offset = header.offset.checked_add(delta)?;
            if offset < bytes.len() as u64 {
                return Some(offset as usize);
            }
        }
    }
    None
}

/// Runtime virtual address of the program header table in the mapped image.
pub fn phdr_address(bytes: &[u8], load_bias: u64, phoff: u64) -> Option<u64> {
    let phnum = read_u16(bytes, 56)? as usize;
    for index in 0..phnum {
        let header = program_header(bytes, index as u64).ok()?;
        if header.kind == PT_PHDR {
            return load_bias.checked_add(header.vaddr);
        }
    }
    for index in 0..phnum {
        let header = program_header(bytes, index as u64).ok()?;
        if header.kind != PT_LOAD {
            continue;
        }
        let end = header.offset.checked_add(header.filesz)?;
        if phoff >= header.offset && phoff < end {
            let delta = phoff - header.offset;
            return load_bias
                .checked_add(header.vaddr)
                .and_then(|value| value.checked_add(delta));
        }
    }
    None
}

/// Round `value` up to `align`; returns None when `align` is not a power of two
/// or the addition overflows.
pub fn align_up(value: u64, align: u64) -> Option<u64> {
    if align == 0 || !align.is_power_of_two() {
        return None;
    }
    let mask = align - 1;
    value.checked_add(mask).map(|sum| sum & !mask)
}

/// Choose an aligned load bias for an ET_DYN image. `cursor` is the first free
/// page, `min_vaddr` the lowest link-time vaddr and `span` the image size in
/// bytes. The returned bias is aligned to the largest PT_LOAD alignment and
/// `bias + min_vaddr_page + span` must fit below `limit`.
pub fn select_dyn_base(
    cursor: u64,
    max_align: u64,
    min_vaddr: u64,
    span: u64,
    limit: u64,
) -> Option<u64> {
    let align = if max_align <= 1 {
        PAGE_SIZE
    } else {
        max_align.max(PAGE_SIZE)
    };
    if !align.is_power_of_two() || align > MAX_ALIGN || span == 0 {
        return None;
    }
    let min_page = min_vaddr & !(PAGE_SIZE - 1);
    // The load bias must keep the file-offset congruence of every segment, so
    // align the bias itself, then check the mapped range.
    let floor = cursor.checked_sub(min_page).unwrap_or(0);
    let bias = align_up(floor, align)?;
    let low = bias.checked_add(min_page)?;
    let high = low.checked_add(span)?;
    if low < cursor || high < low || high > limit {
        None
    } else {
        Some(bias)
    }
}

/// Load bias for a fixed ET_EXEC image (always zero) or a chosen ET_DYN base.
pub fn load_bias(base: u64, elf_type: u16, min_vaddr: u64) -> u64 {
    if elf_type == ET_EXEC {
        0
    } else {
        let min_page = min_vaddr & !(PAGE_SIZE - 1);
        base.wrapping_sub(min_page)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DynamicInfo {
    pub needed: [u64; MAX_NEEDED],
    pub needed_count: usize,
    pub soname: Option<u64>,
    pub strtab: u64,
    pub strsz: u64,
    pub symtab: u64,
    pub syment: u64,
    pub hash: u64,
    pub gnu_hash: u64,
    pub rela: u64,
    pub relasz: u64,
    pub relaent: u64,
    pub jmprel: u64,
    pub pltrelsz: u64,
    pub pltrel: u64,
}

impl DynamicInfo {
    pub const EMPTY: Self = Self {
        needed: [0; MAX_NEEDED],
        needed_count: 0,
        soname: None,
        strtab: 0,
        strsz: 0,
        symtab: 0,
        syment: 0,
        hash: 0,
        gnu_hash: 0,
        rela: 0,
        relasz: 0,
        relaent: 0,
        jmprel: 0,
        pltrelsz: 0,
        pltrel: 0,
    };
}

pub fn parse_dynamic(bytes: &[u8]) -> Result<Option<DynamicInfo>, Error> {
    let phnum = read_u16(bytes, 56).ok_or(Error::TooShort)? as usize;
    let mut dynamic: Option<Segment> = None;
    for index in 0..phnum {
        let header = program_header(bytes, index as u64)?;
        if header.kind == PT_DYNAMIC {
            if dynamic.is_some() {
                return Err(Error::BadDynamic);
            }
            dynamic = Some(header);
        }
    }
    let Some(header) = dynamic else {
        return Ok(None);
    };
    let start = header.offset as usize;
    let end = start
        .checked_add(header.filesz as usize)
        .ok_or(Error::BadDynamic)?;
    let table = bytes.get(start..end).ok_or(Error::BadDynamic)?;
    let mut info = DynamicInfo::EMPTY;
    let mut saw_null = false;
    let mut offset = 0usize;
    while offset + DYNAMIC_ENTRY_SIZE <= table.len() {
        let tag = read_u64(table, offset).ok_or(Error::BadDynamic)?;
        let value = read_u64(table, offset + 8).ok_or(Error::BadDynamic)?;
        offset += DYNAMIC_ENTRY_SIZE;
        if tag == DT_NULL {
            saw_null = true;
            break;
        }
        match tag {
            DT_NEEDED => {
                if info.needed_count >= MAX_NEEDED {
                    return Err(Error::BadDynamic);
                }
                info.needed[info.needed_count] = value;
                info.needed_count += 1;
            }
            DT_SONAME => info.soname = Some(value),
            DT_STRTAB => info.strtab = value,
            DT_STRSZ => info.strsz = value,
            DT_SYMTAB => info.symtab = value,
            DT_SYMENT => info.syment = value,
            DT_HASH => info.hash = value,
            DT_GNU_HASH => info.gnu_hash = value,
            DT_RELA => info.rela = value,
            DT_RELASZ => info.relasz = value,
            DT_RELAENT => info.relaent = value,
            DT_JMPREL => info.jmprel = value,
            DT_PLTRELSZ => info.pltrelsz = value,
            DT_PLTREL => info.pltrel = value,
            _ => {}
        }
    }
    if !saw_null && !table.is_empty() {
        // A dynamic table without DT_NULL is malformed; fail clearly.
        return Err(Error::BadDynamic);
    }
    Ok(Some(info))
}

fn strtab_slice<'a>(bytes: &'a [u8], info: &DynamicInfo) -> Result<&'a [u8], Error> {
    if info.strtab == 0 || info.strsz == 0 {
        return Err(Error::BadStringTable);
    }
    let offset = vaddr_to_offset(bytes, info.strtab).ok_or(Error::BadStringTable)?;
    let end = offset
        .checked_add(info.strsz as usize)
        .ok_or(Error::BadStringTable)?;
    bytes.get(offset..end).ok_or(Error::BadStringTable)
}

pub fn dynamic_string<'a>(
    bytes: &'a [u8],
    info: &DynamicInfo,
    offset: u64,
) -> Result<&'a str, Error> {
    let table = strtab_slice(bytes, info)?;
    if offset >= table.len() as u64 {
        return Err(Error::BadStringTable);
    }
    let start = offset as usize;
    let end = table[start..]
        .iter()
        .position(|byte| *byte == 0)
        .map(|relative| start + relative)
        .ok_or(Error::BadStringTable)?;
    core::str::from_utf8(&table[start..end]).map_err(|_| Error::BadStringTable)
}

pub fn needed_name<'a>(
    bytes: &'a [u8],
    info: &DynamicInfo,
    index: usize,
) -> Result<&'a str, Error> {
    let offset = *info.needed.get(index).ok_or(Error::BadDynamic)?;
    dynamic_string(bytes, info, offset)
}

pub fn soname<'a>(bytes: &'a [u8], info: &DynamicInfo) -> Result<Option<&'a str>, Error> {
    match info.soname {
        Some(offset) => Ok(Some(dynamic_string(bytes, info, offset)?)),
        None => Ok(None),
    }
}

fn gnu_hash_symbol_count(bytes: &[u8], address: u64) -> Result<usize, Error> {
    let offset = vaddr_to_offset(bytes, address).ok_or(Error::BadSymbolTable)?;
    let nbuckets = read_u32(bytes, offset).ok_or(Error::BadSymbolTable)? as u64;
    let symoffset = read_u32(bytes, offset + 4).ok_or(Error::BadSymbolTable)? as u64;
    let bloom_size = read_u32(bytes, offset + 8).ok_or(Error::BadSymbolTable)? as u64;
    if nbuckets == 0 || symoffset as usize > MAX_SYMBOLS {
        return Err(Error::BadSymbolTable);
    }
    let bloom_start = (offset as u64).checked_add(16).ok_or(Error::BadSymbolTable)?;
    let buckets_start = bloom_start
        .checked_add(bloom_size.checked_mul(8).ok_or(Error::BadSymbolTable)?)
        .ok_or(Error::BadSymbolTable)?;
    let chains_start = buckets_start
        .checked_add(nbuckets.checked_mul(4).ok_or(Error::BadSymbolTable)?)
        .ok_or(Error::BadSymbolTable)?;
    if chains_start > bytes.len() as u64 {
        return Err(Error::BadSymbolTable);
    }
    let mut max_index = symoffset;
    for bucket in 0..nbuckets {
        let bucket_at = buckets_start
            .checked_add(bucket.checked_mul(4).ok_or(Error::BadSymbolTable)?)
            .ok_or(Error::BadSymbolTable)? as usize;
        let start = read_u32(bytes, bucket_at).ok_or(Error::BadSymbolTable)? as u64;
        if start == 0 || start < symoffset {
            continue;
        }
        if start >= MAX_SYMBOLS as u64 {
            return Err(Error::BadSymbolTable);
        }
        let mut index = start;
        loop {
            let chain_at = chains_start
                .checked_add(
                    index
                        .checked_sub(symoffset)
                        .and_then(|value| value.checked_mul(4))
                        .ok_or(Error::BadSymbolTable)?,
                )
                .ok_or(Error::BadSymbolTable)?;
            let value = read_u32(bytes, chain_at as usize).ok_or(Error::BadSymbolTable)?;
            if index + 1 > max_index {
                max_index = index + 1;
            }
            if value & 1 != 0 {
                break;
            }
            index += 1;
            if index as usize >= MAX_SYMBOLS {
                return Err(Error::BadSymbolTable);
            }
        }
    }
    if max_index as usize > MAX_SYMBOLS {
        return Err(Error::BadSymbolTable);
    }
    Ok(max_index as usize)
}

fn section_symbol_count(bytes: &[u8]) -> Option<usize> {
    let shoff = read_u64(bytes, 40)? as usize;
    let shentsize = read_u16(bytes, 58)? as usize;
    let shnum = read_u16(bytes, 60)? as usize;
    if shoff == 0 || shentsize < 64 || shnum == 0 {
        return None;
    }
    let table_end = shoff.checked_add(shentsize.checked_mul(shnum)?)?;
    if table_end > bytes.len() {
        return None;
    }
    for index in 0..shnum {
        let offset = shoff.checked_add(index.checked_mul(shentsize)?)?;
        let kind = read_u32(bytes, offset + 4)?;
        if kind != SHT_DYNSYM {
            continue;
        }
        let size = read_u64(bytes, offset + 32)?;
        let entsize = read_u64(bytes, offset + 56)?;
        let entry = if entsize == 0 { SYMBOL_ENTRY_SIZE as u64 } else { entsize };
        if entry < SYMBOL_ENTRY_SIZE as u64 {
            return None;
        }
        let count = (size / entry) as usize;
        if count <= MAX_SYMBOLS {
            return Some(count);
        }
    }
    None
}

/// Number of entries in DT_SYMTAB, found through DT_HASH, DT_GNU_HASH or the
/// section header table when present.
pub fn symbol_count(bytes: &[u8], info: &DynamicInfo) -> Result<usize, Error> {
    if info.symtab == 0 {
        return Ok(0);
    }
    if info.syment != 0 && info.syment as usize != SYMBOL_ENTRY_SIZE {
        return Err(Error::BadSymbolTable);
    }
    if info.hash != 0 {
        let offset = vaddr_to_offset(bytes, info.hash).ok_or(Error::BadSymbolTable)?;
        let count = read_u32(bytes, offset + 4).ok_or(Error::BadSymbolTable)? as usize;
        if count > MAX_SYMBOLS {
            return Err(Error::BadSymbolTable);
        }
        return Ok(count);
    }
    if info.gnu_hash != 0 {
        return gnu_hash_symbol_count(bytes, info.gnu_hash);
    }
    if let Some(count) = section_symbol_count(bytes) {
        return Ok(count);
    }
    Err(Error::BadSymbolTable)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Symbol<'a> {
    pub name: &'a str,
    pub info: u8,
    pub other: u8,
    pub shndx: u16,
    pub value: u64,
    pub size: u64,
}

impl<'a> Symbol<'a> {
    pub fn bind(&self) -> u8 {
        self.info >> 4
    }

    pub fn kind(&self) -> u8 {
        self.info & 0x0f
    }

    pub fn is_defined(&self) -> bool {
        self.shndx != SHN_UNDEF
    }

    pub fn is_exported(&self) -> bool {
        self.is_defined()
            && !self.name.is_empty()
            && matches!(self.bind(), STB_GLOBAL | STB_WEAK | STB_GNU_UNIQUE)
    }
}

pub fn read_symbol<'a>(
    bytes: &'a [u8],
    info: &DynamicInfo,
    index: usize,
) -> Result<Symbol<'a>, Error> {
    if info.symtab == 0 {
        return Err(Error::BadSymbolTable);
    }
    if info.syment != 0 && info.syment as usize != SYMBOL_ENTRY_SIZE {
        return Err(Error::BadSymbolTable);
    }
    if index >= MAX_SYMBOLS {
        return Err(Error::BadSymbolTable);
    }
    let base = vaddr_to_offset(bytes, info.symtab).ok_or(Error::BadSymbolTable)?;
    let entry_size = if info.syment == 0 {
        SYMBOL_ENTRY_SIZE
    } else {
        info.syment as usize
    };
    let offset = base
        .checked_add(index.checked_mul(entry_size).ok_or(Error::BadSymbolTable)?)
        .ok_or(Error::BadSymbolTable)?;
    if offset.checked_add(SYMBOL_ENTRY_SIZE).ok_or(Error::BadSymbolTable)? > bytes.len() {
        return Err(Error::BadSymbolTable);
    }
    let name_offset = read_u32(bytes, offset).ok_or(Error::BadSymbolTable)? as u64;
    let name = if name_offset == 0 {
        ""
    } else {
        dynamic_string(bytes, info, name_offset)?
    };
    Ok(Symbol {
        name,
        info: bytes[offset + 4],
        other: bytes[offset + 5],
        shndx: read_u16(bytes, offset + 6).ok_or(Error::BadSymbolTable)?,
        value: read_u64(bytes, offset + 8).ok_or(Error::BadSymbolTable)?,
        size: read_u64(bytes, offset + 16).ok_or(Error::BadSymbolTable)?,
    })
}

#[derive(Clone, Copy)]
pub struct Object<'a> {
    pub name: &'a str,
    pub bytes: &'a [u8],
    pub load_bias: u64,
    pub dynamic: Option<DynamicInfo>,
    pub symbols: usize,
}

impl<'a> Object<'a> {
    pub fn new(name: &'a str, bytes: &'a [u8], load_bias: u64) -> Result<Self, Error> {
        let dynamic = parse_dynamic(bytes)?;
        let symbols = match dynamic {
            Some(info) => symbol_count(bytes, &info)?,
            None => 0,
        };
        Ok(Self {
            name,
            bytes,
            load_bias,
            dynamic,
            symbols,
        })
    }

    pub fn symbol(&self, index: usize) -> Result<Symbol<'a>, Error> {
        let info = self.dynamic.ok_or(Error::BadSymbolTable)?;
        read_symbol(self.bytes, &info, index)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ResolvedSymbol {
    pub value: u64,
    pub size: u64,
    pub object_index: usize,
}

pub fn lookup_symbol(objects: &[Object<'_>], name: &str) -> Option<ResolvedSymbol> {
    lookup_symbol_excluding(objects, name, None)
}

/// Search objects in load order (executable first, then DT_NEEDED order).
/// `skip` is used by R_X86_64_COPY to ignore the executable's own copy symbol.
pub fn lookup_symbol_excluding(
    objects: &[Object<'_>],
    name: &str,
    skip: Option<usize>,
) -> Option<ResolvedSymbol> {
    if name.is_empty() {
        return None;
    }
    for (object_index, object) in objects.iter().enumerate() {
        if skip == Some(object_index) || object.dynamic.is_none() {
            continue;
        }
        for index in 0..object.symbols {
            let Ok(symbol) = object.symbol(index) else {
                continue;
            };
            if symbol.name == name && symbol.is_exported() {
                return Some(ResolvedSymbol {
                    value: object.load_bias.wrapping_add(symbol.value),
                    size: symbol.size,
                    object_index,
                });
            }
        }
    }
    None
}

/// Memory seen by the relocation engine. Addresses are runtime virtual
/// addresses; the kernel implementation translates them through the new root.
pub trait Memory {
    fn read_u64(&mut self, address: u64) -> Result<u64, Error>;
    fn write_u64(&mut self, address: u64, value: u64) -> Result<(), Error>;
    fn read_bytes(&mut self, address: u64, out: &mut [u8]) -> Result<(), Error>;
    fn write_bytes(&mut self, address: u64, data: &[u8]) -> Result<(), Error>;
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct RelocStats {
    pub total: usize,
    pub relative: usize,
    pub glob_dat: usize,
    pub jump_slot: usize,
    pub absolute: usize,
    pub copy: usize,
}

fn apply_one(
    memory: &mut dyn Memory,
    objects: &[Object<'_>],
    object_index: usize,
    offset: u64,
    kind: u32,
    symbol_index: u32,
    addend: i64,
    stats: &mut RelocStats,
) -> Result<(), Error> {
    let object = objects.get(object_index).ok_or(Error::BadRelocation)?;
    let target = object.load_bias.wrapping_add(offset);
    match kind {
        R_X86_64_NONE => {}
        R_X86_64_RELATIVE => {
            memory.write_u64(target, object.load_bias.wrapping_add(addend as u64))?;
            stats.relative += 1;
        }
        R_X86_64_64 | R_X86_64_GLOB_DAT | R_X86_64_JUMP_SLOT | R_X86_64_COPY => {
            if symbol_index as usize >= object.symbols {
                return Err(Error::BadRelocation);
            }
            let symbol = object.symbol(symbol_index as usize)?;
            if symbol.name.is_empty() {
                return Err(Error::MissingSymbol(SymbolName::EMPTY));
            }
            let name = SymbolName::new(symbol.name);
            if kind == R_X86_64_COPY {
                let resolved = lookup_symbol_excluding(objects, symbol.name, Some(object_index))
                    .ok_or(Error::MissingSymbol(name))?;
                let source = resolved.value;
                let mut size = symbol.size;
                if size == 0 {
                    size = resolved.size;
                }
                if size > 1 << 20 {
                    return Err(Error::BadRelocation);
                }
                let mut done = 0u64;
                let mut chunk = [0u8; 64];
                while done < size {
                    let count = ((size - done) as usize).min(chunk.len());
                    memory.read_bytes(source.wrapping_add(done), &mut chunk[..count])?;
                    memory.write_bytes(target.wrapping_add(done), &chunk[..count])?;
                    done += count as u64;
                }
                stats.copy += 1;
            } else {
                let resolved = lookup_symbol(objects, symbol.name)
                    .ok_or(Error::MissingSymbol(name))?;
                let value = match kind {
                    R_X86_64_64 => resolved.value.wrapping_add(addend as u64),
                    R_X86_64_GLOB_DAT => {
                        stats.glob_dat += 1;
                        resolved.value
                    }
                    R_X86_64_JUMP_SLOT => {
                        stats.jump_slot += 1;
                        resolved.value
                    }
                    _ => resolved.value,
                };
                if kind == R_X86_64_64 {
                    stats.absolute += 1;
                }
                memory.write_u64(target, value)?;
            }
        }
        other => return Err(Error::UnknownRelocation(other)),
    }
    stats.total += 1;
    Ok(())
}

fn apply_table(
    bytes: &[u8],
    memory: &mut dyn Memory,
    objects: &[Object<'_>],
    object_index: usize,
    table: u64,
    size: u64,
    entry_size: u64,
    stats: &mut RelocStats,
) -> Result<(), Error> {
    if table == 0 || size == 0 {
        return Ok(());
    }
    let entry = if entry_size == 0 {
        RELA_ENTRY_SIZE as u64
    } else {
        entry_size
    };
    if entry < RELA_ENTRY_SIZE as u64 {
        return Err(Error::BadRelocation);
    }
    let offset = vaddr_to_offset(bytes, table).ok_or(Error::BadRelocation)?;
    let end = offset
        .checked_add(size as usize)
        .ok_or(Error::BadRelocation)?;
    if end > bytes.len() {
        return Err(Error::BadRelocation);
    }
    let count = (size / entry) as usize;
    for index in 0..count {
        let at = offset
            .checked_add(index.checked_mul(entry as usize).ok_or(Error::BadRelocation)?)
            .ok_or(Error::BadRelocation)?;
        let r_offset = read_u64(bytes, at).ok_or(Error::BadRelocation)?;
        let r_info = read_u64(bytes, at + 8).ok_or(Error::BadRelocation)?;
        let r_addend = read_u64(bytes, at + 16).ok_or(Error::BadRelocation)? as i64;
        let kind = (r_info & 0xffff_ffff) as u32;
        let symbol_index = (r_info >> 32) as u32;
        apply_one(
            memory,
            objects,
            object_index,
            r_offset,
            kind,
            symbol_index,
            r_addend,
            stats,
        )?;
    }
    Ok(())
}

/// Apply DT_RELA and DT_JMPREL relocations for one loaded object.
pub fn apply_relocations(
    memory: &mut dyn Memory,
    objects: &[Object<'_>],
    object_index: usize,
) -> Result<RelocStats, Error> {
    let object = objects.get(object_index).ok_or(Error::BadRelocation)?;
    let Some(info) = object.dynamic else {
        return Ok(RelocStats::default());
    };
    if info.symtab != 0 && object.symbols == 0 {
        return Err(Error::BadSymbolTable);
    }
    if info.symtab == 0 {
        if info.relasz != 0 || info.pltrelsz != 0 {
            return Err(Error::BadSymbolTable);
        }
        return Ok(RelocStats::default());
    }
    if info.strtab == 0 {
        return Err(Error::BadStringTable);
    }
    let mut stats = RelocStats::default();
    apply_table(
        object.bytes,
        memory,
        objects,
        object_index,
        info.rela,
        info.relasz,
        info.relaent,
        &mut stats,
    )?;
    if info.jmprel != 0 && info.pltrelsz != 0 {
        if info.pltrel != 0 && info.pltrel != 7 {
            return Err(Error::BadRelocation);
        }
        apply_table(
            object.bytes,
            memory,
            objects,
            object_index,
            info.jmprel,
            info.pltrelsz,
            RELA_ENTRY_SIZE as u64,
            &mut stats,
        )?;
    }
    Ok(stats)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AuxvEntry {
    pub kind: u64,
    pub value: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Auxv {
    entries: [AuxvEntry; MAX_AUXV],
    len: usize,
}

impl Auxv {
    pub fn entries(&self) -> &[AuxvEntry] {
        &self.entries[..self.len]
    }

    pub fn get(&self, kind: u64) -> Option<u64> {
        self.entries()
            .iter()
            .find(|entry| entry.kind == kind)
            .map(|entry| entry.value)
    }

    pub fn word_count(&self) -> usize {
        self.len * 2
    }

    pub fn write_words(&self, out: &mut [u64]) -> usize {
        let mut count = 0usize;
        for entry in self.entries() {
            if count + 2 > out.len() {
                break;
            }
            out[count] = entry.kind;
            out[count + 1] = entry.value;
            count += 2;
        }
        count
    }
}

/// Build the initial auxiliary vector. AT_SYSINFO_EHDR is present only when a
/// real vDSO address is supplied; this kernel does not provide one.
pub fn build_auxv(
    phdr: u64,
    phnum: u64,
    entry: u64,
    base: u64,
    pagesz: u64,
    random: u64,
    sysinfo_ehdr: Option<u64>,
) -> Auxv {
    let mut entries = [AuxvEntry { kind: 0, value: 0 }; MAX_AUXV];
    let mut len = 0usize;
    let mut push = |kind: u64, value: u64| {
        if len < MAX_AUXV {
            entries[len] = AuxvEntry { kind, value };
            len += 1;
        }
    };
    push(AT_PHDR, phdr);
    push(AT_PHNUM, phnum);
    push(AT_ENTRY, entry);
    push(AT_BASE, base);
    push(AT_PAGESZ, pagesz);
    push(AT_RANDOM, random);
    if let Some(address) = sysinfo_ehdr {
        push(AT_SYSINFO_EHDR, address);
    }
    push(AT_NULL, 0);
    Auxv { entries, len }
}
