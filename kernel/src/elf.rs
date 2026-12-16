//! ANGEL ELF — ELF64 executable and shared-object loader for ring-3 processes.
//!
//! `ET_EXEC` images keep their fixed link-time addresses. `ET_DYN` images,
//! including PIE executables and shared objects, are mapped at a free aligned
//! base inside the user window. The pure parsing and relocation logic lives in
//! `dynamic.rs`; this file maps segments, loads DT_NEEDED objects from the
//! AngelFS library path and applies their relocations before the first user
//! instruction runs.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use crate::dynamic::{self, DynamicInfo, Memory, Object, RelocStats, SymbolName};
use crate::{memmap, paging, vfs};

pub use crate::dynamic::Error;

const PF_W: u32 = dynamic::PF_W;
const PF_X: u32 = dynamic::PF_X;
const PT_LOAD: u32 = dynamic::PT_LOAD;
const PAGE: u64 = memmap::PAGE_SIZE;

/// First address for ET_DYN images and libraries. It sits above the user stack
/// and above the initial anonymous mmap cursor.
pub const DYN_REGION_BASE: u64 = paging::USER_BASE + 0x2000_0000;
const MAX_LOADED_OBJECTS: usize = 16;

/// Shared-library search path on AngelFS, in order.
pub const LIBRARY_SEARCH_PATH: &[&str] = &["/lib", "/usr/lib", "/usr/pkgs"];
pub const TEST_LIBRARY_PATH: &str = "/usr/lib/libangel_dyn.so";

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
pub const DYN_TEST: &[u8] = include_bytes!("../../build/user/dyn_test.elf");
pub const DYN_TEST_LIB: &[u8] = include_bytes!("../../build/user/libangel_dyn.so");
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
pub const BAD: &[u8] = include_bytes!("../../build/user/bad.elf");
pub const BAD_MAGIC: &[u8] = include_bytes!("../../build/user/badmagic.elf");
pub const BAD_WX: &[u8] = include_bytes!("../../build/user/badwx.elf");

pub struct LoadInfo {
    pub entry: u64,
    pub pages: u64,
    pub bytes: u64,
}

#[derive(Clone, Copy)]
pub struct ProgramLoad {
    /// First instruction to run: the interpreter entry when PT_INTERP exists,
    /// otherwise the program entry.
    pub entry: u64,
    /// Real program entry point (AT_ENTRY).
    pub main_entry: u64,
    pub pages: u64,
    pub bytes: u64,
    /// Runtime address of the program header table (AT_PHDR).
    pub phdr: u64,
    pub phnum: u64,
    /// Interpreter load bias (AT_BASE), or zero without PT_INTERP.
    pub interp_base: u64,
    pub stack_pages: u64,
}

fn valid_user_range(start: u64, length: u64) -> bool {
    let Some(end) = start.checked_add(length) else {
        return false;
    };
    start >= paging::USER_BASE && end <= paging::USER_LIMIT && end >= start
}

fn validate_layout(bytes: &[u8], info: &dynamic::ImageInfo<'_>) -> Result<(), Error> {
    if info.elf_type == dynamic::ET_EXEC {
        if !valid_user_range(info.entry, 1) {
            return Err(Error::EntryNotExecutable);
        }
        for index in 0..info.phnum {
            let segment = dynamic::program_header(bytes, index)?;
            if segment.kind != PT_LOAD {
                continue;
            }
            if !valid_user_range(segment.vaddr, segment.memsz) {
                return Err(Error::BadAddress);
            }
        }
    } else if info.image_size() == 0
        || info.image_size() > paging::USER_LIMIT - paging::USER_BASE
    {
        return Err(Error::BadAddress);
    }
    Ok(())
}

/// Validate the ELF header and every PT_LOAD before allocating a single frame.
/// Both ET_EXEC and ET_DYN executables are accepted.
pub fn validate(bytes: &[u8]) -> Result<u64, Error> {
    let info = dynamic::validate(bytes, true)?;
    validate_layout(bytes, &info)?;
    Ok(info.entry)
}

fn map_image(
    root: u64,
    bytes: &[u8],
    info: &dynamic::ImageInfo<'_>,
    bias: u64,
) -> Result<(u64, u64), Error> {
    let mut pages = 0u64;
    let mut copied = 0u64;
    for index in 0..info.phnum {
        let segment = dynamic::program_header(bytes, index)?;
        if segment.kind != PT_LOAD {
            continue;
        }
        let runtime_vaddr = bias
            .checked_add(segment.vaddr)
            .ok_or(Error::BadAddress)?;
        if !valid_user_range(runtime_vaddr, segment.memsz) {
            return Err(Error::BadAddress);
        }
        let writable = segment.flags & PF_W != 0;
        let executable = segment.flags & PF_X != 0;
        let first = runtime_vaddr & !(PAGE - 1);
        let last = (runtime_vaddr
            .checked_add(segment.memsz)
            .and_then(|end| end.checked_add(PAGE - 1))
            .ok_or(Error::BadAddress)?)
            & !(PAGE - 1);
        let mut page = first;
        while page < last {
            if paging::translate_in(root, page).is_some() {
                return Err(Error::Overlap);
            }
            let frame = memmap::alloc_zeroed_frame().ok_or(Error::OutOfMemory)?;
            if !paging::map_user_page(root, page, frame, writable, executable) {
                memmap::free_frames(frame, 1);
                return Err(Error::Overlap);
            }
            pages += 1;
            page += PAGE;
        }
        let mut copied_in_segment = 0u64;
        while copied_in_segment < segment.filesz {
            let source = (segment.offset + copied_in_segment) as usize;
            let destination = runtime_vaddr + copied_in_segment;
            let page_offset = destination & (PAGE - 1);
            let count = (PAGE - page_offset).min(segment.filesz - copied_in_segment) as usize;
            let physical = paging::translate_in(root, destination).ok_or(Error::BadAddress)?;
            // SAFETY: the destination frame is mapped in the kernel identity
            // map and the source range was validated against the image bytes.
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
    Ok((pages, copied))
}

fn choose_bias(
    info: &dynamic::ImageInfo<'_>,
    cursor: u64,
) -> Result<(u64, u64), Error> {
    if info.elf_type == dynamic::ET_EXEC {
        return Ok((0, cursor));
    }
    let bias = dynamic::select_dyn_base(
        cursor,
        info.required_align(),
        info.min_vaddr,
        info.image_size(),
        paging::USER_LIMIT,
    )
    .ok_or(Error::BadAddress)?;
    let end = bias
        .checked_add(info.max_vaddr)
        .and_then(|value| dynamic::align_up(value, PAGE))
        .ok_or(Error::BadAddress)?;
    Ok((bias, end.max(cursor)))
}

/// Map one validated image into `root`. On error every page mapped so far is
/// reclaimed by `destroy_user_root` (the caller owns the root).
pub fn load(root: u64, bytes: &[u8]) -> Result<LoadInfo, Error> {
    let info = dynamic::validate(bytes, true)?;
    validate_layout(bytes, &info)?;
    let (bias, _) = choose_bias(&info, DYN_REGION_BASE)?;
    let (pages, copied) = map_image(root, bytes, &info, bias)?;
    let entry = bias.checked_add(info.entry).ok_or(Error::BadAddress)?;
    if !paging::user_range_ok(root, entry, 1, false, true) {
        return Err(Error::EntryNotExecutable);
    }
    Ok(LoadInfo {
        entry,
        pages,
        bytes: copied,
    })
}

struct LoadedObject {
    name: String,
    soname: Option<String>,
    bytes: Vec<u8>,
    bias: u64,
    dynamic: Option<DynamicInfo>,
    symbols: usize,
}

impl LoadedObject {
    fn matches(&self, name: &str) -> bool {
        self.name == name || self.soname.as_deref() == Some(name)
    }
}

fn read_library(name: &str, uid: u32, gid: u32) -> Result<(String, Vec<u8>), Error> {
    let mut candidates: Vec<String> = Vec::new();
    if name.starts_with('/') {
        candidates.push(String::from(name));
    } else {
        for directory in LIBRARY_SEARCH_PATH {
            candidates.push(format!("{}/{}", directory, name));
        }
    }
    for path in candidates {
        if let Ok(bytes) = vfs::read_file(&path, uid, gid) {
            return Ok((path, bytes));
        }
    }
    Err(Error::LibraryNotFound(SymbolName::new(name)))
}

fn load_object_bytes(
    root: u64,
    name: &str,
    bytes: Vec<u8>,
    cursor: &mut u64,
    require_entry: bool,
) -> Result<LoadedObject, Error> {
    let info = dynamic::validate(&bytes, require_entry)?;
    validate_layout(&bytes, &info)?;
    let (bias, next) = choose_bias(&info, *cursor)?;
    let (pages, copied) = map_image(root, &bytes, &info, bias)?;
    let _ = (pages, copied);
    *cursor = next;
    let dynamic = dynamic::parse_dynamic(&bytes)?;
    let symbols = match dynamic {
        Some(info) => dynamic::symbol_count(&bytes, &info)?,
        None => 0,
    };
    let soname = match dynamic {
        Some(ref info) => dynamic::soname(&bytes, info)?.map(String::from),
        None => None,
    };
    Ok(LoadedObject {
        name: String::from(name),
        soname,
        bytes,
        bias,
        dynamic,
        symbols,
    })
}

struct UserMemory {
    root: u64,
}

fn user_read(root: u64, address: u64, out: &mut [u8]) -> Result<(), Error> {
    if out.is_empty() {
        return Ok(());
    }
    if !paging::user_range_ok(root, address, out.len() as u64, false, false) {
        return Err(Error::BadRelocation);
    }
    let mut offset = 0usize;
    while offset < out.len() {
        let va = address.checked_add(offset as u64).ok_or(Error::BadRelocation)?;
        let physical = paging::translate_in(root, va).ok_or(Error::BadRelocation)?;
        let page_offset = (va & (PAGE - 1)) as usize;
        let count = (PAGE as usize - page_offset).min(out.len() - offset);
        // SAFETY: the physical frame is mapped in the kernel identity map and
        // belongs to the process root under construction.
        unsafe {
            core::ptr::copy_nonoverlapping(
                physical as *const u8,
                out.as_mut_ptr().add(offset),
                count,
            );
        }
        offset += count;
    }
    Ok(())
}

fn user_write(root: u64, address: u64, data: &[u8]) -> Result<(), Error> {
    if data.is_empty() {
        return Ok(());
    }
    if !paging::user_range_ok(root, address, data.len() as u64, true, false) {
        return Err(Error::BadRelocation);
    }
    let mut offset = 0usize;
    while offset < data.len() {
        let va = address.checked_add(offset as u64).ok_or(Error::BadRelocation)?;
        let physical = paging::translate_in(root, va).ok_or(Error::BadRelocation)?;
        let page_offset = (va & (PAGE - 1)) as usize;
        let count = (PAGE as usize - page_offset).min(data.len() - offset);
        // SAFETY: the destination range was validated as writable user memory
        // in this root, and the frame is identity-mapped in the kernel.
        unsafe {
            core::ptr::copy_nonoverlapping(
                data.as_ptr().add(offset),
                physical as *mut u8,
                count,
            );
        }
        offset += count;
    }
    Ok(())
}

impl Memory for UserMemory {
    fn read_u64(&mut self, address: u64) -> Result<u64, Error> {
        let mut bytes = [0u8; 8];
        user_read(self.root, address, &mut bytes)?;
        Ok(u64::from_le_bytes(bytes))
    }

    fn write_u64(&mut self, address: u64, value: u64) -> Result<(), Error> {
        user_write(self.root, address, &value.to_le_bytes())
    }

    fn read_bytes(&mut self, address: u64, out: &mut [u8]) -> Result<(), Error> {
        user_read(self.root, address, out)
    }

    fn write_bytes(&mut self, address: u64, data: &[u8]) -> Result<(), Error> {
        user_write(self.root, address, data)
    }
}

/// Load a program, its interpreter (when PT_INTERP is present) and every
/// DT_NEEDED shared object from AngelFS, then apply all relocations.
pub fn load_program(root: u64, bytes: &[u8], uid: u32, gid: u32) -> Result<ProgramLoad, Error> {
    let main_info = dynamic::validate(bytes, true)?;
    validate_layout(bytes, &main_info)?;
    let mut cursor = DYN_REGION_BASE;
    let (main_bias, next) = choose_bias(&main_info, cursor)?;
    let (mut pages, mut copied) = map_image(root, bytes, &main_info, main_bias)?;
    cursor = next;
    let main_dynamic = dynamic::parse_dynamic(bytes)?;
    let main_symbols = match main_dynamic {
        Some(ref info) => dynamic::symbol_count(bytes, info)?,
        None => 0,
    };
    let main_soname = match main_dynamic {
        Some(ref info) => dynamic::soname(bytes, info)?.map(String::from),
        None => None,
    };
    let main_entry = main_bias.checked_add(main_info.entry).ok_or(Error::BadAddress)?;
    // Static AngelOS executables start their first PT_LOAD at file offset
    // 0x1000, so their program header table is not mapped. ET_DYN images
    // and real Linux executables keep it inside the first load segment.
    let phdr = dynamic::phdr_address(bytes, main_bias, main_info.phoff).unwrap_or(0);

    let mut loaded: Vec<LoadedObject> = Vec::new();
    loaded.push(LoadedObject {
        name: String::from("main"),
        soname: main_soname,
        bytes: bytes.to_vec(),
        bias: main_bias,
        dynamic: main_dynamic,
        symbols: main_symbols,
    });

    let mut start_entry = main_entry;
    let mut interp_base = 0u64;
    if let Some(path) = main_info.interp {
        let (resolved, interpreter) = read_library(path, uid, gid)?;
        let info = dynamic::validate(&interpreter, false)?;
        let (bias, _) = choose_bias(&info, cursor)?;
        let (interp_pages, interp_bytes) = map_image(root, &interpreter, &info, bias)?;
        pages += interp_pages;
        copied += interp_bytes;
        let next_cursor = bias
            .checked_add(info.max_vaddr)
            .and_then(|value| dynamic::align_up(value, PAGE))
            .ok_or(Error::BadAddress)?;
        cursor = next_cursor.max(cursor);
        interp_base = bias;
        start_entry = bias.checked_add(info.entry).ok_or(Error::BadAddress)?;
        let dynamic = dynamic::parse_dynamic(&interpreter)?;
        let symbols = match dynamic {
            Some(ref info) => dynamic::symbol_count(&interpreter, info)?,
            None => 0,
        };
        let soname = match dynamic {
            Some(ref info) => dynamic::soname(&interpreter, info)?.map(String::from),
            None => None,
        };
        loaded.push(LoadedObject {
            name: resolved,
            soname,
            bytes: interpreter,
            bias,
            dynamic,
            symbols,
        });
    }

    let mut processed = 0usize;
    while processed < loaded.len() {
        let names: Vec<String> = match loaded[processed].dynamic {
            Some(ref info) => {
                let mut names = Vec::new();
                for index in 0..info.needed_count {
                    let name = dynamic::needed_name(&loaded[processed].bytes, info, index)?;
                    names.push(String::from(name));
                }
                names
            }
            None => Vec::new(),
        };
        for name in names {
            if loaded.iter().any(|item| item.matches(&name)) {
                continue;
            }
            if loaded.len() >= MAX_LOADED_OBJECTS {
                return Err(Error::BadDynamic);
            }
            let (resolved, library) = read_library(&name, uid, gid)?;
            let info = dynamic::validate(&library, false)?;
            let (bias, next) = choose_bias(&info, cursor)?;
            let (lib_pages, lib_bytes) = map_image(root, &library, &info, bias)?;
            pages += lib_pages;
            copied += lib_bytes;
            cursor = next;
            let dynamic = dynamic::parse_dynamic(&library)?;
            let symbols = match dynamic {
                Some(ref info) => dynamic::symbol_count(&library, info)?,
                None => 0,
            };
            let soname = match dynamic {
                Some(ref info) => dynamic::soname(&library, info)?.map(String::from),
                None => None,
            };
            loaded.push(LoadedObject {
                name: resolved,
                soname,
                bytes: library,
                bias,
                dynamic,
                symbols,
            });
        }
        processed += 1;
    }

    if loaded.len() <= MAX_LOADED_OBJECTS {
        let objects: Vec<Object<'_>> = loaded
            .iter()
            .map(|item| Object {
                name: &item.name,
                bytes: &item.bytes,
                load_bias: item.bias,
                dynamic: item.dynamic,
                symbols: item.symbols,
            })
            .collect();
        let mut memory = UserMemory { root };
        let mut reloc_stats = RelocStats::default();
        for index in (0..objects.len()).rev() {
            let stats = dynamic::apply_relocations(&mut memory, &objects, index)?;
            reloc_stats.total += stats.total;
            reloc_stats.relative += stats.relative;
            reloc_stats.glob_dat += stats.glob_dat;
            reloc_stats.jump_slot += stats.jump_slot;
            reloc_stats.absolute += stats.absolute;
            reloc_stats.copy += stats.copy;
        }
        let _ = reloc_stats;
    }

    if !paging::user_range_ok(root, start_entry, 1, false, true) {
        return Err(Error::EntryNotExecutable);
    }
    Ok(ProgramLoad {
        entry: start_entry,
        main_entry,
        pages,
        bytes: copied,
        phdr,
        phnum: main_info.phnum,
        interp_base,
        stack_pages: main_info.stack_pages(),
    })
}

/// Put the embedded test library on the AngelFS library path. Called once
/// after the VFS is initialized so the dynamic test program can load it.
pub fn seed_test_library() -> bool {
    if vfs::stat(TEST_LIBRARY_PATH).is_some() {
        return true;
    }
    vfs::create_file(TEST_LIBRARY_PATH, DYN_TEST_LIB, 0, 0).is_ok()
}
