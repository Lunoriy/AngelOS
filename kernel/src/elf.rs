//! ANGEL ELF — strict ELF64 executable loader for ring-3 processes.
//!
//! Native and static Linux programs use the fixed-address ET_EXEC loader.
//! An explicit Linux PIE launch also maps an ET_DYN interpreter and supplies
//! its entry with the executable's program headers. User-space ld.so owns
//! relocation and shared library resolution.

use crate::{memmap, paging};

const ELF_MAGIC: [u8; 4] = [0x7F, b'E', b'L', b'F'];
const ELFCLASS64: u8 = 2;
const ELFDATA2LSB: u8 = 1;
pub const ELFOSABI_NONE: u8 = 0;
pub const ELF_OSABI_LINUX: u8 = 3;
/// Explicit `linux-run` marker for an ELF with `EI_OSABI == ELFOSABI_NONE`:
/// `linux-run <path> --osabi-none-linux`. OSABI 3 needs no marker.
pub const OSABI_NONE_LINUX_MARKER: &str = "--osabi-none-linux";
const ET_EXEC: u16 = 2;
const ET_DYN: u16 = 3;
const EM_X86_64: u16 = 62;
const PT_DYNAMIC: u32 = 2;
const PT_INTERP: u32 = 3;
const PT_LOAD: u32 = 1;
const PF_X: u32 = 1;
const PF_W: u32 = 2;
const PF_R: u32 = 4;
const PAGE: u64 = memmap::PAGE_SIZE;

pub const HELLO: &[u8] = include_bytes!("../../build/user/hello.elf");
pub const HELLO_CPP: &[u8] = include_bytes!("../../build/user/hello_cpp.elf");
pub const HELLO_RUST: &[u8] = include_bytes!("../../build/user/hello_rust.elf");
pub const PYTHON: &[u8] = include_bytes!("../../build/user/python.elf");
pub const INFO: &[u8] = include_bytes!("../../build/user/info.elf");
pub const ID: &[u8] = include_bytes!("../../build/user/id.elf");
pub const MEMTEST: &[u8] = include_bytes!("../../build/user/memtest.elf");
pub const SYSCALL_TEST: &[u8] = include_bytes!("../../build/user/syscall_test.elf");
pub const SPAWN_TEST: &[u8] = include_bytes!("../../build/user/spawn_test.elf");
pub const MULTI: &[u8] = include_bytes!("../../build/user/multi.elf");
pub const USH: &[u8] = include_bytes!("../../build/user/ush.elf");
pub const INIT: &[u8] = include_bytes!("../../build/user/init.elf");
pub const SERVICE: &[u8] = include_bytes!("../../build/user/service.elf");
pub const PS: &[u8] = include_bytes!("../../build/user/ps.elf");
pub const FAULT: &[u8] = include_bytes!("../../build/user/fault.elf");
pub const STACKOVERFLOW: &[u8] = include_bytes!("../../build/user/stackoverflow.elf");
pub const ISOLATION_CHILD: &[u8] = include_bytes!("../../build/user/isolation_child.elf");
pub const ISOLATION: &[u8] = include_bytes!("../../build/user/isolation.elf");
pub const SYSBENCH: &[u8] = include_bytes!("../../build/user/sysbench.elf");
pub const RING: &[u8] = include_bytes!("../../build/user/ring.elf");
pub const KERNELACCESS: &[u8] = include_bytes!("../../build/user/kernelaccess.elf");
pub const CODEWRITE: &[u8] = include_bytes!("../../build/user/codewrite.elf");
pub const SLEEPYIELD: &[u8] = include_bytes!("../../build/user/sleepyield.elf");
pub const EXITCODE: &[u8] = include_bytes!("../../build/user/exitcode.elf");
pub const EXITSTATUS: &[u8] = include_bytes!("../../build/user/exitstatus.elf");
pub const ARGS: &[u8] = include_bytes!("../../build/user/args.elf");
pub const ARGSPAWN: &[u8] = include_bytes!("../../build/user/argspawn.elf");
pub const PERMTEST: &[u8] = include_bytes!("../../build/user/permtest.elf");
pub const IPC_TEST: &[u8] = include_bytes!("../../build/user/ipc_test.elf");
pub const IPC_PROBE: &[u8] = include_bytes!("../../build/user/ipc_probe.elf");
pub const IPC_CRASH: &[u8] = include_bytes!("../../build/user/ipc_crash.elf");
pub const IPC_PEER: &[u8] = include_bytes!("../../build/user/ipc_peer.elf");
pub const IPC_EXCHANGE: &[u8] = include_bytes!("../../build/user/ipc_exchange.elf");
pub const IPC_NET_PROBE: &[u8] = include_bytes!("../../build/user/ipc_net_probe.elf");
pub const VIDEO_DECODER: &[u8] = include_bytes!("../../build/user/video_decoder.elf");
pub const VIDEO_ATTACKER: &[u8] = include_bytes!("../../build/user/video_attacker.elf");
pub const BAD: &[u8] = include_bytes!("../../build/user/bad.elf");
pub const BAD_MAGIC: &[u8] = include_bytes!("../../build/user/badmagic.elf");
pub const BAD_WX: &[u8] = include_bytes!("../../build/user/badwx.elf");
pub const LINUX_PROBE: &[u8] = include_bytes!("../../build/user/linux-probe.elf");
pub const LINUX_PROBE_CHILD: &[u8] = include_bytes!("../../build/user/linux-probe-child.elf");

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    TooShort,
    BadMagic,
    Not64Bit,
    NotLittleEndian,
    UnsupportedOsabi,
    WrongType,
    NotStatic,
    WrongMachine,
    Interpreter,
    Dynamic,
    BadHeaderSize,
    BadProgramHeaders,
    BadSegment,
    BadAlignment,
    BadAddress,
    WriteExecute,
    Overlap,
    NoEntry,
    EntryNotExecutable,
    OutOfMemory,
}

/// Choose the process ABI from the ELF header. OSABI 3 is always Linux;
/// ELFOSABI_NONE becomes Linux only with the documented explicit marker.
pub fn abi_from_elf(bytes: &[u8], osabi_none_linux: bool) -> crate::linux_syscall::Abi {
    use crate::linux_syscall::Abi;
    if bytes.len() >= 8
        && bytes[0..4] == ELF_MAGIC
        && (bytes[7] == ELF_OSABI_LINUX || (bytes[7] == ELFOSABI_NONE && osabi_none_linux))
    {
        Abi::Linux
    } else {
        Abi::Native
    }
}

impl Error {
    pub fn as_str(self) -> &'static str {
        match self {
            Error::TooShort => "ELF image is truncated",
            Error::BadMagic => "not an ELF image",
            Error::Not64Bit => "ELF is not 64-bit",
            Error::NotLittleEndian => "ELF is not little-endian",
            Error::UnsupportedOsabi => "unsupported ELF OSABI (expected 3, or 0 with marker)",
            Error::WrongType => "ELF is not an executable",
            Error::NotStatic => "ELF is not a static executable",
            Error::WrongMachine => "ELF is not x86-64",
            Error::Interpreter => "ELF requests a dynamic interpreter",
            Error::Dynamic => "ELF requests a dynamic linker",
            Error::BadHeaderSize => "ELF header size is not 64 bytes",
            Error::BadProgramHeaders => "ELF program headers are missing or truncated",
            Error::BadSegment => "ELF has an invalid load segment",
            Error::BadAlignment => "ELF segment alignment is invalid",
            Error::BadAddress => "ELF segment is outside the user window",
            Error::WriteExecute => "ELF segment is writable and executable",
            Error::Overlap => "ELF load segments overlap",
            Error::NoEntry => "ELF has no entry point",
            Error::EntryNotExecutable => "ELF entry point is not executable",
            Error::OutOfMemory => "out of memory while loading ELF",
        }
    }
}

pub struct LoadInfo {
    pub entry: u64,
    pub pages: u64,
    pub bytes: u64,
}

#[derive(Clone, Copy)]
enum ImageKind {
    Static,
    LinuxPie,
    LinuxInterpreter,
}

pub struct LinuxImage {
    pub entry: u64,
    pub phdr: u64,
    pub phent: u64,
    pub phnum: u64,
    pub interpreter_base: u64,
}

// Keep both images below the native stack, brk and mmap regions. Ranges are
// disjoint even for malformed input and both biases are 2 MiB aligned.
const LINUX_PIE_BASE: u64 = paging::USER_BASE + 0x0200_0000;
const LINUX_INTERPRETER_BASE: u64 = paging::USER_BASE + 0x0600_0000;
const LINUX_IMAGE_LIMIT: u64 = paging::USER_BASE + 0x0800_0000;
pub const LINUX_INTERPRETER_PATH: &str = "/lib64/ld-linux-x86-64.so.2";

struct Image<'a> {
    bytes: &'a [u8],
    bias: u64,
    entry: u64,
    phoff: usize,
    phentsize: usize,
    phnum: usize,
    phdr: Option<u64>,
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

fn valid_user_range(start: u64, length: u64) -> bool {
    let Some(end) = start.checked_add(length) else {
        return false;
    };
    start >= paging::USER_BASE && end <= paging::USER_LIMIT && end >= start
}

/// True when the header names a position-independent executable (ET_DYN).
pub fn is_pie_executable(bytes: &[u8]) -> bool {
    bytes.len() >= 18
        && bytes[0..4] == ELF_MAGIC
        && bytes[4] == ELFCLASS64
        && bytes[5] == ELFDATA2LSB
        && read_u16(bytes, 16) == Some(ET_DYN)
}

/// Validate the ELF header and every PT_LOAD before allocating a single frame.
pub fn validate(bytes: &[u8]) -> Result<u64, Error> {
    Ok(parse(bytes, ImageKind::Static)?.entry)
}

fn parse(bytes: &[u8], mode: ImageKind) -> Result<Image<'_>, Error> {
    let (bias, limit) = match mode {
        ImageKind::Static => (0, paging::USER_LIMIT),
        ImageKind::LinuxPie => (LINUX_PIE_BASE, LINUX_INTERPRETER_BASE),
        ImageKind::LinuxInterpreter => (LINUX_INTERPRETER_BASE, LINUX_IMAGE_LIMIT),
    };
    let is_static = matches!(mode, ImageKind::Static);
    if bytes.len() < 64 {
        return Err(Error::TooShort);
    }
    if bytes[0..4] != ELF_MAGIC {
        return Err(Error::BadMagic);
    }
    if bytes[4] != ELFCLASS64 {
        return Err(Error::Not64Bit);
    }
    if bytes[5] != ELFDATA2LSB {
        return Err(Error::NotLittleEndian);
    }
    let osabi = bytes[7];
    if osabi != ELFOSABI_NONE && osabi != ELF_OSABI_LINUX {
        return Err(Error::UnsupportedOsabi);
    }
    let kind = read_u16(bytes, 16).ok_or(Error::TooShort)?;
    if is_static && kind == ET_DYN {
        return Err(Error::NotStatic);
    }
    if kind != if is_static { ET_EXEC } else { ET_DYN } {
        return Err(Error::WrongType);
    }
    if read_u16(bytes, 18).ok_or(Error::TooShort)? != EM_X86_64 {
        return Err(Error::WrongMachine);
    }
    if read_u16(bytes, 52).ok_or(Error::TooShort)? as usize != 64 {
        return Err(Error::BadHeaderSize);
    }
    let entry = read_u64(bytes, 24)
        .and_then(|entry| entry.checked_add(bias))
        .ok_or(Error::BadAddress)?;
    let phoff = read_u64(bytes, 32).ok_or(Error::TooShort)? as usize;
    let phentsize = read_u16(bytes, 54).ok_or(Error::TooShort)? as usize;
    let phnum = read_u16(bytes, 56).ok_or(Error::TooShort)? as usize;
    if phnum == 0 || phentsize < 56 || (!is_static && phentsize != 56) {
        return Err(Error::BadProgramHeaders);
    }
    let table_end = phoff
        .checked_add(phentsize.checked_mul(phnum).ok_or(Error::BadProgramHeaders)?)
        .ok_or(Error::BadProgramHeaders)?;
    if table_end > bytes.len() {
        return Err(Error::BadProgramHeaders);
    }

    let mut saw_load = false;
    let mut saw_interp = false;
    let mut saw_dynamic = false;
    let mut phdr = None;
    let mut entry_mapped = false;
    let mut ranges: [(u64, u64); 16] = [(0, 0); 16];
    let mut range_count = 0usize;
    for index in 0..phnum {
        let offset = phoff + index * phentsize;
        let p_type = read_u32(bytes, offset).ok_or(Error::BadProgramHeaders)?;
        let p_flags = read_u32(bytes, offset + 4).ok_or(Error::BadProgramHeaders)?;
        let p_offset = read_u64(bytes, offset + 8).ok_or(Error::BadProgramHeaders)?;
        let p_vaddr = read_u64(bytes, offset + 16).ok_or(Error::BadProgramHeaders)?;
        let p_filesz = read_u64(bytes, offset + 32).ok_or(Error::BadProgramHeaders)?;
        let p_memsz = read_u64(bytes, offset + 40).ok_or(Error::BadProgramHeaders)?;
        let p_align = read_u64(bytes, offset + 48).ok_or(Error::BadProgramHeaders)?;
        if p_type == PT_INTERP {
            let matches_path = || {
                let end = p_offset.checked_add(p_filesz)?;
                let path = bytes.get(p_offset as usize..end as usize)?;
                Some(path.strip_suffix(&[0])? == LINUX_INTERPRETER_PATH.as_bytes())
            };
            if !matches!(mode, ImageKind::LinuxPie) || saw_interp || matches_path() != Some(true) {
                return Err(Error::Interpreter);
            }
            saw_interp = true;
        }
        if p_type == PT_DYNAMIC {
            if is_static || saw_dynamic {
                return Err(Error::Dynamic);
            }
            saw_dynamic = true;
        }
        if p_type != PT_LOAD {
            continue;
        }
        saw_load = true;
        if p_filesz > p_memsz || p_align == 0 || !p_align.is_power_of_two() {
            return Err(Error::BadAlignment);
        }
        let p_vaddr = p_vaddr.checked_add(bias).ok_or(Error::BadAddress)?;
        if p_offset % PAGE != p_vaddr % PAGE || p_vaddr % p_align != p_offset % p_align {
            return Err(Error::BadAlignment);
        }
        let file_end = p_offset.checked_add(p_filesz).ok_or(Error::BadSegment)?;
        if file_end > bytes.len() as u64 {
            return Err(Error::BadSegment);
        }
        if !valid_user_range(p_vaddr, p_memsz) || p_memsz == 0 || p_vaddr + p_memsz > limit {
            return Err(Error::BadAddress);
        }
        if p_flags & PF_W != 0 && p_flags & PF_X != 0 {
            return Err(Error::WriteExecute);
        }
        if p_flags & (PF_R | PF_W | PF_X) == 0 {
            return Err(Error::BadSegment);
        }
        let end = p_vaddr + p_memsz;
        let first_page = p_vaddr & !(PAGE - 1);
        let end_page = (end + PAGE - 1) & !(PAGE - 1);
        for &(start, previous_end) in &ranges[..range_count] {
            if first_page < previous_end && start < end_page {
                return Err(Error::Overlap);
            }
        }
        if range_count >= ranges.len() {
            return Err(Error::BadSegment);
        }
        ranges[range_count] = (first_page, end_page);
        range_count += 1;
        if p_offset <= phoff as u64 && table_end as u64 <= file_end && p_flags & PF_R != 0 {
            phdr = Some(p_vaddr + (phoff as u64 - p_offset));
        }
        if entry >= p_vaddr && entry < end && p_flags & PF_X != 0 {
            entry_mapped = true;
        }
    }
    if !saw_load {
        return Err(Error::BadProgramHeaders);
    }
    if !entry_mapped || !valid_user_range(entry, 1) {
        return Err(Error::EntryNotExecutable);
    }
    if !is_static && !saw_dynamic {
        return Err(Error::Dynamic);
    }
    if matches!(mode, ImageKind::LinuxPie) && (!saw_interp || phdr.is_none()) {
        return Err(if saw_interp { Error::BadProgramHeaders } else { Error::Interpreter });
    }
    Ok(Image { bytes, bias, entry, phoff, phentsize, phnum, phdr })
}

/// The caller owns the fresh root and destroys it on any mapping error.
pub fn load(root: u64, bytes: &[u8]) -> Result<LoadInfo, Error> {
    map_image(root, parse(bytes, ImageKind::Static)?)
}

pub fn load_linux_pie(root: u64, bytes: &[u8], interpreter: &[u8]) -> Result<(u64, LinuxImage), Error> {
    let main = parse(bytes, ImageKind::LinuxPie)?;
    let linker = parse(interpreter, ImageKind::LinuxInterpreter)?;
    let info = LinuxImage {
        entry: main.entry,
        phdr: main.phdr.ok_or(Error::BadProgramHeaders)?,
        phent: main.phentsize as u64,
        phnum: main.phnum as u64,
        interpreter_base: linker.bias,
    };
    map_image(root, main)?;
    let linked = map_image(root, linker)?;
    Ok((linked.entry, info))
}

fn map_image(root: u64, image: Image<'_>) -> Result<LoadInfo, Error> {
    let Image { bytes, bias, entry, phoff, phentsize, phnum, .. } = image;
    let mut pages = 0u64;
    let mut copied = 0u64;

    for index in 0..phnum {
        let offset = phoff + index * phentsize;
        let p_type = read_u32(bytes, offset).ok_or(Error::BadProgramHeaders)?;
        if p_type != PT_LOAD {
            continue;
        }
        let p_flags = read_u32(bytes, offset + 4).ok_or(Error::BadProgramHeaders)?;
        let p_offset = read_u64(bytes, offset + 8).ok_or(Error::BadProgramHeaders)? as usize;
        let p_vaddr = read_u64(bytes, offset + 16).ok_or(Error::BadProgramHeaders)? + bias;
        let p_filesz = read_u64(bytes, offset + 32).ok_or(Error::BadProgramHeaders)?;
        let p_memsz = read_u64(bytes, offset + 40).ok_or(Error::BadProgramHeaders)?;
        let writable = p_flags & PF_W != 0;
        let executable = p_flags & PF_X != 0;

        let first = p_vaddr & !(PAGE - 1);
        let last = (p_vaddr + p_memsz + PAGE - 1) & !(PAGE - 1);
        let mut page = first;
        while page < last {
            let frame = memmap::alloc_zeroed_frame().ok_or(Error::OutOfMemory)?;
            if !paging::map_user_page(root, page, frame, writable, executable) {
                memmap::free_frames(frame, 1);
                return Err(Error::Overlap);
            }
            pages += 1;
            page += PAGE;
        }

        // Copy only the file-backed part; zeroed frames already provide BSS.
        let mut copied_in_segment = 0u64;
        while copied_in_segment < p_filesz {
            let source = p_offset + copied_in_segment as usize;
            let destination = p_vaddr + copied_in_segment;
            let page_offset = destination & (PAGE - 1);
            let count = (PAGE - page_offset).min(p_filesz - copied_in_segment) as usize;
            let physical = paging::translate_in(root, destination).ok_or(Error::BadAddress)?;
            // SAFETY: `physical` is a live frame mapped in the kernel identity
            // map; the source range was validated against the embedded image.
            unsafe {
                core::ptr::copy_nonoverlapping(
                    bytes.as_ptr().add(source),
                    physical as *mut u8,
                    count,
                );
            }
            copied_in_segment += count as u64;
            copied += count as u64;
        }
    }

    if !paging::user_range_ok(root, entry, 1, false, true) {
        return Err(Error::EntryNotExecutable);
    }
    Ok(LoadInfo { entry, pages, bytes: copied })
}
