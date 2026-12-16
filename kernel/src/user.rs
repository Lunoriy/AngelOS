//! ANGEL USER — process creation and the ring-3 boundary.
//!
//! Each process gets a private PML4, an ELF image inside the user window
//! (paging::USER_BASE..USER_LIMIT), a guarded user stack and a kernel stack for
//! syscalls/interrupts. The kernel never
//! executes user code in ring 0: the initial and subsequent entries use an
//! IRETQ frame with CS=0x33 / SS=0x2B.

use crate::{dynamic, elf, fault, memmap, paging, process, procenv, sched, smp};

/// User stack top. The first page below it is a guard page; the mapped stack
/// grows down from here.
pub const STACK_TOP: u64 = paging::USER_STACK_TOP;
const DEFAULT_STACK_PAGES: u64 = 15;

fn image(name: &str) -> Option<&'static [u8]> {
    match name {
        "hello" => Some(elf::HELLO),
        "hello_cpp" | "cpp" => Some(elf::HELLO_CPP),
        "hello_rust" | "rust" => Some(elf::HELLO_RUST),
        "python" | "py" => Some(elf::PYTHON),
        "info" => Some(elf::INFO),
        "id" | "whoami" => Some(elf::ID),
        "memtest" => Some(elf::MEMTEST),
        "syscall_test" | "syscall" => Some(elf::SYSCALL_TEST),
        "spawn_test" | "spawn" => Some(elf::SPAWN_TEST),
        "multi" => Some(elf::MULTI),
        "dyn_test" | "dyn-test" => Some(elf::DYN_TEST),
        "ush" | "shell" => Some(elf::USH),
        "init" => Some(elf::INIT),
        "service" | "svc" => Some(elf::SERVICE),
        "ps" => Some(elf::PS),
        "fault" => Some(elf::FAULT),
        "stackoverflow" => Some(elf::STACKOVERFLOW),
        "isolation_child" => Some(elf::ISOLATION_CHILD),
        "isolation" => Some(elf::ISOLATION),
        "sysbench" => Some(elf::SYSBENCH),
        "ring" => Some(elf::RING),
        "kernelaccess" => Some(elf::KERNELACCESS),
        "codewrite" => Some(elf::CODEWRITE),
        "sleepyield" => Some(elf::SLEEPYIELD),
        "exitcode" => Some(elf::EXITCODE),
        "exitstatus" => Some(elf::EXITSTATUS),
        "args" => Some(elf::ARGS),
        "argspawn" => Some(elf::ARGSPAWN),
        _ => None,
    }
}

const MAX_ARGS: usize = 8;
const MAX_ARG_BYTES: usize = 128;

fn write_user(root: u64, address: u64, bytes: &[u8]) -> bool {
    let mut offset = 0usize;
    while offset < bytes.len() {
        let Some(virtual_address) = address.checked_add(offset as u64) else {
            return false;
        };
        let physical = match paging::translate_in(root, virtual_address) {
            Some(physical) => physical as *mut u8,
            None => return false,
        };
        let page_offset = (virtual_address & (memmap::PAGE_SIZE - 1)) as usize;
        let chunk = (memmap::PAGE_SIZE as usize - page_offset).min(bytes.len() - offset);
        // SAFETY: the caller only passes stack pages just mapped writable in
        // `build_stack`; the root is not active yet, so no user thread can race.
        unsafe {
            core::ptr::copy_nonoverlapping(bytes.as_ptr().add(offset), physical, chunk);
        }
        offset += chunk;
    }
    true
}

fn random_bytes_for_stack(seed: u64) -> [u8; 16] {
    let mut state = seed ^ 0x9E37_79B9_7F4A_7C15;
    let mut out = [0u8; 16];
    for byte in out.iter_mut() {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        *byte = state as u8;
    }
    out
}

fn stack_random_address(stack_pages: u64) -> u64 {
    let guard = STACK_TOP.saturating_sub((stack_pages + 1) * memmap::PAGE_SIZE);
    guard + memmap::PAGE_SIZE
}

fn build_stack(
    root: u64,
    argv: &[&[u8]],
    envp: &[&[u8]],
    stack_pages: u64,
    auxv: dynamic::Auxv,
    random_seed: u64,
) -> Option<u64> {
    let stack_pages = stack_pages.clamp(DEFAULT_STACK_PAGES, 64);
    if argv.len() > MAX_ARGS || envp.len() > MAX_ARGS {
        return None;
    }
    let guard = STACK_TOP - (stack_pages + 1) * memmap::PAGE_SIZE;
    let mut page = guard + memmap::PAGE_SIZE;
    while page < STACK_TOP {
        let frame = memmap::alloc_zeroed_frame()?;
        if !paging::map_user_page(root, page, frame, true, false) {
            memmap::free_frames(frame, 1);
            return None;
        }
        page += memmap::PAGE_SIZE;
    }
    // Strings, AT_RANDOM bytes and the initial stack block live low on the
    // mapped stack, far below the normal main frame so the child can reuse
    // the upper pages without overwriting them too early.
    let mut cursor = guard + memmap::PAGE_SIZE;
    let random_address = cursor;
    let random = random_bytes_for_stack(random_seed);
    if !write_user(root, random_address, &random) {
        return None;
    }
    cursor += 16;
    let mut arg_pointers = [0u64; MAX_ARGS];
    let mut env_pointers = [0u64; MAX_ARGS];

    for index in 0..argv.len() {
        let string = argv[index];
        if string.len() + 1 > MAX_ARG_BYTES {
            return None;
        }
        arg_pointers[index] = cursor;
        if !write_user(root, cursor, string) || !write_user(root, cursor + string.len() as u64, &[0]) {
            return None;
        }
        cursor = cursor.checked_add((string.len() + 1) as u64)?;
    }
    for index in 0..envp.len() {
        let string = envp[index];
        if string.len() + 1 > MAX_ARG_BYTES {
            return None;
        }
        env_pointers[index] = cursor;
        if !write_user(root, cursor, string) || !write_user(root, cursor + string.len() as u64, &[0]) {
            return None;
        }
        cursor = cursor.checked_add((string.len() + 1) as u64)?;
    }

    // Standard x86-64 process entry stack:
    //   argc, argv[0..], 0, envp[0..], 0, auxv[0..], AT_NULL, 0
    let word_count = 1 + (argv.len() + 1) + (envp.len() + 1) + auxv.word_count();
    let block_bytes = (word_count * 8) as u64;
    let block_ceiling = STACK_TOP - 64;
    if cursor.checked_add(512)? >= block_ceiling.checked_sub(block_bytes)? {
        return None;
    }
    let rsp = (block_ceiling - block_bytes) & !0xF;
    if rsp <= cursor + 64 {
        return None;
    }
    let mut at = rsp;
    let push_word = |value: u64, at: &mut u64| -> bool {
        if !write_user(root, *at, &value.to_le_bytes()) {
            return false;
        }
        *at = match at.checked_add(8) {
            Some(next) => next,
            None => return false,
        };
        true
    };
    if !push_word(argv.len() as u64, &mut at) {
        return None;
    }
    for index in 0..argv.len() {
        if !push_word(arg_pointers[index], &mut at) {
            return None;
        }
    }
    if !push_word(0, &mut at) {
        return None;
    }
    for index in 0..envp.len() {
        if !push_word(env_pointers[index], &mut at) {
            return None;
        }
    }
    if !push_word(0, &mut at) {
        return None;
    }
    let mut aux_words = [0u64; dynamic::MAX_AUXV * 2];
    let aux_count = auxv.write_words(&mut aux_words);
    for word in &aux_words[..aux_count] {
        if !push_word(*word, &mut at) {
            return None;
        }
    }
    Some(rsp)
}

/// Create a ring-3 process from an embedded ELF image. Returns its pid, or None
/// after safely rejecting the image or failing allocation.
pub fn spawn(name: &str, parent_pid: u32) -> Option<u32> {
    spawn_on(name, parent_pid, smp::current_index())
}

pub fn spawn_on(name: &str, parent_pid: u32, cpu: usize) -> Option<u32> {
    // `spawn_on` is the explicit-affinity API used by `user smp` and the
    // shell's CPU selection. Do not let the scheduler migrate these threads.
    spawn_with_args_affinity(name, parent_pid, cpu, &[], &[], true)
}

pub fn spawn_with_args(
    name: &str,
    parent_pid: u32,
    cpu: usize,
    argv: &[&[u8]],
    envp: &[&[u8]],
) -> Option<u32> {
    spawn_with_args_affinity(name, parent_pid, cpu, argv, envp, true)
}

fn spawn_with_args_affinity(
    name: &str,
    parent_pid: u32,
    cpu: usize,
    argv: &[&[u8]],
    envp: &[&[u8]],
    pinned: bool,
) -> Option<u32> {
    spawn_as_affinity(name, parent_pid, cpu, 0, 0, argv, envp, pinned)
}

/// Spawn with explicit credentials. Kernel-shell services use root; syscall
/// spawns inherit the calling process's UID/GID.
pub fn spawn_as(
    name: &str,
    parent_pid: u32,
    cpu: usize,
    uid: u32,
    gid: u32,
    argv: &[&[u8]],
    envp: &[&[u8]],
) -> Option<u32> {
    spawn_as_affinity(name, parent_pid, cpu, uid, gid, argv, envp, true)
}

fn spawn_as_affinity(
    name: &str,
    parent_pid: u32,
    cpu: usize,
    uid: u32,
    gid: u32,
    argv: &[&[u8]],
    envp: &[&[u8]],
    pinned: bool,
) -> Option<u32> {
    spawn_as_priority_affinity(name, parent_pid, cpu, uid, gid, argv, envp, 0, pinned)
}

/// Same as [`spawn_as`], with an explicit scheduler priority. The user-space
/// init supervisor runs below the interactive shell so a persistent service
/// cannot starve console input.
pub fn spawn_as_priority(
    name: &str,
    parent_pid: u32,
    cpu: usize,
    uid: u32,
    gid: u32,
    argv: &[&[u8]],
    envp: &[&[u8]],
    priority: u8,
) -> Option<u32> {
    spawn_as_priority_affinity(name, parent_pid, cpu, uid, gid, argv, envp, priority, true)
}

fn spawn_as_priority_affinity(
    name: &str,
    parent_pid: u32,
    cpu: usize,
    uid: u32,
    gid: u32,
    argv: &[&[u8]],
    envp: &[&[u8]],
    priority: u8,
    pinned: bool,
) -> Option<u32> {
    let bytes = image(name)?;
    spawn_bytes_priority_affinity(
        bytes, name, parent_pid, cpu, uid, gid, argv, envp, priority, pinned,
    )
}

fn spawn_bytes_priority_affinity(
    bytes: &[u8],
    name: &str,
    parent_pid: u32,
    cpu: usize,
    uid: u32,
    gid: u32,
    argv: &[&[u8]],
    envp: &[&[u8]],
    priority: u8,
    pinned: bool,
) -> Option<u32> {
    // Validate before allocating the process root so malformed input cannot
    // even create an address space.
    if let Err(error) = elf::validate(bytes) {
        crate::kprintln!("  [loader] {} rejected: {}", name, error);
        return None;
    }
    let root = paging::create_user_root()?;
    let loaded = match elf::load_program(root, bytes, uid, gid) {
        Ok(loaded) => loaded,
        Err(error) => {
            crate::kprintln!("  [loader] {} load failed: {}", name, error);
            paging::destroy_user_root(root);
            return None;
        }
    };
    let mut inherited_storage = [[0u8; procenv::ENV_ENTRY_MAX]; procenv::ENV_MAX];
    let mut inherited_refs: [&[u8]; procenv::ENV_MAX] = [&[]; procenv::ENV_MAX];
    let effective_envp: &[&[u8]] = if envp.is_empty() && parent_pid != 0 {
        let count = process::environment_for_pid(parent_pid, &mut inherited_storage);
        for index in 0..count {
            let length = inherited_storage[index]
                .iter()
                .position(|byte| *byte == 0)
                .unwrap_or(procenv::ENV_ENTRY_MAX);
            inherited_refs[index] = &inherited_storage[index][..length];
        }
        &inherited_refs[..count]
    } else {
        envp
    };
    let stack_pages = loaded.stack_pages.clamp(DEFAULT_STACK_PAGES, 64);
    let random_address = stack_random_address(stack_pages);
    let auxv = dynamic::build_auxv(
        loaded.phdr,
        loaded.phnum,
        loaded.main_entry,
        loaded.interp_base,
        memmap::PAGE_SIZE,
        random_address,
        None,
    );
    let seed = unsafe { core::arch::x86_64::_rdtsc() } ^ (bytes.as_ptr() as usize as u64);
    let user_rsp = match build_stack(root, argv, effective_envp, stack_pages, auxv, seed) {
        Some(rsp) => rsp,
        None => {
            paging::destroy_user_root(root);
            return None;
        }
    };
    let index = match process::allocate(parent_pid, root, name, uid, gid) {
        Some(index) => index,
        None => {
            paging::destroy_user_root(root);
            return None;
        }
    };
    process::inherit_cwd(parent_pid, index);
    if !process::set_environment(index, effective_envp) {
        process::release(index);
        paging::destroy_user_root(root);
        return None;
    }
    let pid = process::pid(index);
    let Some(thread_id) = sched::spawn_user_affinity(
        cpu,
        priority,
        loaded.entry,
        user_rsp,
        root,
        index,
        "user",
        pinned,
    ) else {
        process::release(index);
        return None;
    };
    process::set_thread(index, thread_id);
    Some(pid)
}

/// Shell-side synchronous execution: spawn, wait for the child, return status.
pub fn run_on(name: &str, cpu: usize) -> bool {
    let Some(pid) = spawn_on(name, 0, cpu) else {
        crate::kprintln!("  user        '{}' rejected on cpu {}", name, cpu);
        return false;
    };
    let code = process::wait(0, pid);
    if code == 0 {
        true
    } else {
        crate::kprintln!("  user        '{}' exited with status {}", name, code);
        false
    }
}

pub fn run_with_args(name: &str, argv: &[&[u8]], envp: &[&[u8]]) -> bool {
    run_with_args_as(name, 0, 0, argv, envp)
}

pub fn run_with_args_as(
    name: &str,
    uid: u32,
    gid: u32,
    argv: &[&[u8]],
    envp: &[&[u8]],
) -> bool {
    let Some(pid) = spawn_as(name, 0, smp::current_index(), uid, gid, argv, envp) else {
        crate::kprintln!("  user        '{}' rejected (unknown name, malformed ELF or out of memory)", name);
        return false;
    };
    let code = process::wait(0, pid);
    if code == 0 {
        true
    } else {
        crate::kprintln!("  user        '{}' exited with status {}", name, code);
        false
    }
}

pub fn run(name: &str) -> bool {
    run_as(name, 0, 0)
}

/// Run an ELF image stored in the VFS, such as an installed package program.
/// The bytes are read with the caller's credentials and then pass through the
/// same validation and loader path as the embedded images.
pub fn run_file_as(
    path: &str,
    name: &str,
    uid: u32,
    gid: u32,
    argv: &[&[u8]],
    envp: &[&[u8]],
) -> bool {
    let bytes = match crate::vfs::read_file(path, uid, gid) {
        Ok(bytes) => bytes,
        Err(error) => {
            crate::kprintln!("  user        '{}' cannot be loaded from {}: {}", name, path, error);
            return false;
        }
    };
    let Some(pid) = spawn_bytes_priority_affinity(
        &bytes,
        name,
        0,
        smp::current_index(),
        uid,
        gid,
        argv,
        envp,
        0,
        true,
    ) else {
        crate::kprintln!(
            "  user        '{}' rejected (malformed ELF or out of memory)",
            name
        );
        return false;
    };
    let code = process::wait(0, pid);
    if code == 0 {
        true
    } else {
        crate::kprintln!("  user        '{}' exited with status {}", name, code);
        false
    }
}

/// Run a user image under a shell login identity.
pub fn run_as(name: &str, uid: u32, gid: u32) -> bool {
    let Some(pid) = spawn_as(name, 0, smp::current_index(), uid, gid, &[], &[]) else {
        crate::kprintln!("  user        '{}' rejected (unknown name, malformed ELF or out of memory)", name);
        return false;
    };
    let code = process::wait(0, pid);
    if code == 0 {
        true
    } else {
        crate::kprintln!("  user        '{}' exited with status {}", name, code);
        false
    }
}

/// Destructive tests are expected to kill only their process. A shell-side
/// wait returning -1 is the expected outcome, not a kernel failure.
pub fn security() -> bool {
    let mut failures = 0usize;
    for name in ["fault", "stackoverflow", "kernelaccess", "codewrite"] {
        let Some(pid) = spawn(name, 0) else {
            crate::kprintln!("[user] security {} spawn FAIL", name);
            failures += 1;
            continue;
        };
        let code = process::wait(0, pid);
        if code == -1 {
            crate::kprintln!("[user] security {} killed safely: PASS", name);
        } else {
            crate::kprintln!("[user] security {} unexpected exit {}: FAIL", name, code);
            failures += 1;
        }
    }
    if !run_bad_elf() {
        failures += 1;
    }
    crate::kprintln!(
        "[user] security summary {} failures: {}",
        failures,
        if failures == 0 { "PASS" } else { "FAIL" }
    );
    failures == 0
}

pub fn run_bad_elf() -> bool {
    let mut ok = true;
    for (name, bytes) in [
        ("truncated", elf::BAD),
        ("magic", elf::BAD_MAGIC),
        ("w+x", elf::BAD_WX),
    ] {
        match elf::validate(bytes) {
            Ok(_) => {
                crate::kprintln!("  user        malformed ELF ({}) was accepted: FAIL", name);
                ok = false;
            }
            Err(error) => {
                crate::kprintln!("  user        malformed ELF ({}) rejected: {:?}: PASS", name, error);
            }
        }
    }
    ok
}

/// Ring-3 exception path. A user fault terminates only the current process;
/// the kernel remains alive and the shell continues. Kernel faults still use
/// the fatal stage-2 policy in `interrupts`.
pub fn handle_user_fault(vector: u64, error: u64, rip: u64, cr2: u64) -> ! {
    let index = process::current_index();
    let pid = index.map(process::pid).unwrap_or(0);
    let faults = index.map(process::record_fault).unwrap_or(1);
    let report = fault::FaultReport {
        cpu: smp::current_index(),
        pid,
        vector,
        error,
        rip,
        cr2,
        faults,
    };
    struct Console;
    impl core::fmt::Write for Console {
        fn write_str(&mut self, text: &str) -> core::fmt::Result {
            crate::serial::write_str(text);
            Ok(())
        }
    }
    let _ = fault::write_report(&mut Console, &report);
    crate::serial::write_str("\n");
    // The existing exit path marks the process, closes its handles and
    // releases surfaces; the idle reaper frees its address space and the
    // parent's wait releases the slot.
    sched::exit_code(-1)
}
