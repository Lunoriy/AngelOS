//! ANGEL USER — process creation and the ring-3 boundary.
//!
//! Each process gets a private PML4, an ELF image inside the user window
//! (paging::USER_BASE..USER_LIMIT), a guarded user stack and a kernel stack for
//! syscalls/interrupts. The kernel never
//! executes user code in ring 0: the initial and subsequent entries use an
//! IRETQ frame with CS=0x33 / SS=0x2B.

use crate::{elf, fault, memmap, paging, process, sched, smp};

/// Native AngelOS user stack top. The 16 pages below it are guard + 15 mapped
/// stack pages. Linux processes use `LINUX_STACK_TOP` instead.
pub const STACK_TOP: u64 = paging::USER_STACK_TOP;
/// Linux stack sits near the top of the user window, far away from the native
/// AngelOS stack and from the separate Linux brk/mmap window in `process.rs`.
pub const LINUX_STACK_TOP: u64 = paging::USER_BASE + 0x3F00_0000;
/// Built-in Linux probe path, served from the kernel image.
pub const LINUX_PROBE_PATH: &str = "/system/bin/linux-probe";
pub const LINUX_PROBE_CHILD_PATH: &str = "/system/bin/linux-probe-child";
const STACK_PAGES: u64 = 15;
/// Linux threads get the conventional 8 MiB stack; glibc and the dynamic
/// loader use far more than the small native stack.
const LINUX_STACK_PAGES: u64 = 2048;

#[derive(Clone, Copy, Debug)]
pub enum SpawnError {
    Elf(elf::Error),
    NotLinux,
    OutOfMemory,
    Stack,
    Process,
    Scheduler,
}

impl SpawnError {
    pub fn as_str(self) -> &'static str {
        match self {
            SpawnError::Elf(error) => error.as_str(),
            SpawnError::NotLinux => "ELF OSABI 0 needs the --osabi-none-linux marker",
            SpawnError::OutOfMemory => "out of memory",
            SpawnError::Stack => "stack setup failed",
            SpawnError::Process => "process table is full",
            SpawnError::Scheduler => "scheduler rejected the thread",
        }
    }
}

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
        "permtest" => Some(elf::PERMTEST),
        "ipc_test" => Some(elf::IPC_TEST),
        "ipc_probe" => Some(elf::IPC_PROBE),
        "ipc_crash" => Some(elf::IPC_CRASH),
        "ipc_peer" => Some(elf::IPC_PEER),
        "ipc_exchange" => Some(elf::IPC_EXCHANGE),
        "ipc_net_probe" => Some(elf::IPC_NET_PROBE),
        "video_decoder" => Some(elf::VIDEO_DECODER),
        "video_attacker" => Some(elf::VIDEO_ATTACKER),
        _ => None,
    }
}

const MAX_ARGS: usize = crate::pipes::ring3::MAX_STACK_ARGS;
const MAX_ARG_BYTES: usize = crate::pipes::ring3::MAX_STACK_ARG_BYTES;
const LINUX_MAX_ARGS: usize = 128;
const LINUX_MAX_ARG_BYTES: usize = 2048;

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

fn map_stack(root: u64, stack_top: u64, pages: u64) -> Option<u64> {
    let guard = stack_top.checked_sub((pages + 1) * memmap::PAGE_SIZE)?;
    let bottom = guard + memmap::PAGE_SIZE;
    let mut page = bottom;
    while page < stack_top {
        let frame = memmap::alloc_zeroed_frame()?;
        if !paging::map_user_page(root, page, frame, true, false) {
            memmap::free_frames(frame, 1);
            return None;
        }
        page += memmap::PAGE_SIZE;
    }
    Some(bottom)
}

fn build_stack(
    root: u64,
    stack_top: u64,
    linux: bool,
    argv: &[&[u8]],
    envp: &[&[u8]],
) -> Option<u64> {
    if argv.len() > MAX_ARGS || envp.len() > MAX_ARGS {
        return None;
    }
    let bottom = map_stack(root, stack_top, if linux { LINUX_STACK_PAGES } else { STACK_PAGES })?;
    if linux {
        return build_linux_stack(root, stack_top, bottom, argv, envp, None);
    }
    // Build strings and pointer tables at the bottom of the mapped stack, far
    // below the normal main frame. Placing them directly under the bootstrap
    // words lets the child's own stack frame overwrite them.
    let mut arg_lengths = [0usize; MAX_ARGS];
    let mut env_lengths = [0usize; MAX_ARGS];
    for index in 0..argv.len() {
        if argv[index].len() + 1 > MAX_ARG_BYTES {
            return None;
        }
        arg_lengths[index] = argv[index].len();
    }
    for index in 0..envp.len() {
        if envp[index].len() + 1 > MAX_ARG_BYTES {
            return None;
        }
        env_lengths[index] = envp[index].len();
    }
    let layout = crate::pipes::ring3::layout_native_stack(
        bottom,
        stack_top,
        &arg_lengths[..argv.len()],
        &env_lengths[..envp.len()],
    )?;

    for index in 0..argv.len() {
        let string = argv[index];
        let pointer = layout.arg_pointers[index];
        if !write_user(root, pointer, string)
            || !write_user(root, pointer + string.len() as u64, &[0])
        {
            return None;
        }
    }
    for index in 0..envp.len() {
        let string = envp[index];
        let pointer = layout.env_pointers[index];
        if !write_user(root, pointer, string)
            || !write_user(root, pointer + string.len() as u64, &[0])
        {
            return None;
        }
    }
    for index in 0..envp.len() {
        if !write_user(
            root,
            layout.env_array + (index * 8) as u64,
            &layout.env_pointers[index].to_le_bytes(),
        ) {
            return None;
        }
    }
    if !write_user(
        root,
        layout.env_array + (envp.len() * 8) as u64,
        &0u64.to_le_bytes(),
    ) {
        return None;
    }
    for index in 0..argv.len() {
        if !write_user(
            root,
            layout.arg_array + (index * 8) as u64,
            &layout.arg_pointers[index].to_le_bytes(),
        ) {
            return None;
        }
    }
    if !write_user(
        root,
        layout.arg_array + (argv.len() * 8) as u64,
        &0u64.to_le_bytes(),
    ) {
        return None;
    }
    let bootstrap = [
        argv.len() as u64,
        if argv.is_empty() { 0 } else { layout.arg_array },
        if envp.is_empty() { 0 } else { layout.env_array },
    ];
    for (index, word) in bootstrap.iter().enumerate() {
        if !write_user(
            root,
            layout.bootstrap + (index * 8) as u64,
            &word.to_le_bytes(),
        ) {
            return None;
        }
    }
    Some(layout.bootstrap)
}

/// Standard x86-64 Linux initial stack: 16-byte aligned RSP points at argc,
/// followed by argv pointers, NULL, envp pointers, NULL and the auxiliary
/// vector. Interpreter launches also get the ELF metadata and AT_RANDOM.
fn build_linux_stack(
    root: u64,
    stack_top: u64,
    bottom: u64,
    argv: &[&[u8]],
    envp: &[&[u8]],
    image: Option<(&elf::LinuxImage, crate::permissions::Credentials)>,
) -> Option<u64> {
    if argv.len() > LINUX_MAX_ARGS || envp.len() > LINUX_MAX_ARGS {
        return None;
    }
    let mut string_bytes = 0u64;
    for string in argv.iter().chain(envp.iter()) {
        if string.len() + 1 > LINUX_MAX_ARG_BYTES {
            return None;
        }
        string_bytes = string_bytes.checked_add((string.len() + 1) as u64)?;
    }
    let mut random_bytes = [0; 16];
    let mut pairs = [(0u64, 0u64); 14];
    let auxv = if let Some((image, creds)) = image {
        if argv.is_empty()
            || !crate::cpu::info().has(crate::cpu::F_RDRAND)
            || !crate::browser::entropy(&mut random_bytes)
        {
            return None;
        }
        pairs = [
            (3, image.phdr),                 // AT_PHDR
            (4, image.phent),                // AT_PHENT
            (5, image.phnum),                // AT_PHNUM
            (6, memmap::PAGE_SIZE),          // AT_PAGESZ
            (7, image.interpreter_base),     // AT_BASE
            (9, image.entry),                // AT_ENTRY
            (11, creds.uid as u64),          // AT_UID
            (12, creds.uid as u64),          // AT_EUID
            (13, creds.gid as u64),          // AT_GID
            (14, creds.gid as u64),          // AT_EGID
            (23, 0),                         // AT_SECURE (same real/effective IDs)
            (25, stack_top - 16),            // AT_RANDOM
            (31, stack_top - 16 - string_bytes), // AT_EXECFN (argv[0])
            (0, 0),                          // AT_NULL
        ];
        &pairs[..]
    } else {
        &pairs[..1]
    };
    let frame_words = 1 + (argv.len() + 1) + (envp.len() + 1) + 2 * auxv.len();
    let frame_bytes = (frame_words * 8) as u64;
    let frame_span = (frame_bytes.checked_add(15)?) & !15;
    let stack_bytes = stack_top.checked_sub(bottom)?;
    if frame_span
        .checked_add(string_bytes)?
        .checked_add(16)?
        > stack_bytes
    {
        return None;
    }

    // Strings sit at the high end of the mapped stack. The argc/argv/envp
    // frame sits below them, 16-byte aligned, so the program grows its stack
    // downward into the remaining mapped pages.
    let strings_end = stack_top.checked_sub(16)?;
    if image.is_some() && !write_user(root, strings_end, &random_bytes) {
        return None;
    }
    let strings_start = strings_end.checked_sub(string_bytes)?;
    let frame_end = strings_start & !15;
    let frame_start = frame_end.checked_sub(frame_span)?;
    if frame_start < bottom {
        return None;
    }

    let mut arg_pointers = [0u64; LINUX_MAX_ARGS];
    let mut env_pointers = [0u64; LINUX_MAX_ARGS];
    let mut cursor = strings_start;
    for index in 0..argv.len() {
        let string = argv[index];
        arg_pointers[index] = cursor;
        if !write_user(root, cursor, string)
            || !write_user(root, cursor + string.len() as u64, &[0])
        {
            return None;
        }
        cursor = cursor.checked_add((string.len() + 1) as u64)?;
    }
    for index in 0..envp.len() {
        let string = envp[index];
        env_pointers[index] = cursor;
        if !write_user(root, cursor, string)
            || !write_user(root, cursor + string.len() as u64, &[0])
        {
            return None;
        }
        cursor = cursor.checked_add((string.len() + 1) as u64)?;
    }
    if !write_user(root, frame_start, &(argv.len() as u64).to_le_bytes()) {
        return None;
    }
    let mut pointer = frame_start + 8;
    for index in 0..argv.len() {
        if !write_user(root, pointer, &arg_pointers[index].to_le_bytes()) {
            return None;
        }
        pointer += 8;
    }
    if !write_user(root, pointer, &0u64.to_le_bytes()) {
        return None;
    }
    pointer += 8;
    for index in 0..envp.len() {
        if !write_user(root, pointer, &env_pointers[index].to_le_bytes()) {
            return None;
        }
        pointer += 8;
    }
    if !write_user(root, pointer, &0u64.to_le_bytes()) {
        return None;
    }
    pointer += 8;
    for &(key, value) in auxv {
        if !write_user(root, pointer, &key.to_le_bytes())
            || !write_user(root, pointer + 8, &value.to_le_bytes())
        {
            return None;
        }
        pointer += 16;
    }
    Some(frame_start)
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
        bytes, name, parent_pid, cpu, uid, gid, argv, envp, priority, pinned, false, false,
    )
    .ok()
}

/// Spawn an embedded image with inherited credentials, groups and umask.
pub fn spawn_with_credentials(
    name: &str,
    parent_pid: u32,
    cpu: usize,
    creds: crate::permissions::Credentials,
    argv: &[&[u8]],
    envp: &[&[u8]],
) -> Option<u32> {
    let bytes = image(name)?;
    spawn_bytes_credentials_affinity(
        bytes, name, parent_pid, cpu, creds, argv, envp, 0, true, false, false,
    )
    .ok()
}

pub(crate) fn spawn_renderer() -> Option<usize> {
    let pid = spawn_bytes_priority_affinity(
        crate::browser::worker::IMAGE, "browser", 0, smp::current_index(),
        65534, 65534, &[], &[], 1, true, false, false,
    ).ok()?;
    process::index_for_pid(pid)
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
    osabi_none_linux_marker: bool,
    require_linux: bool,
) -> Result<u32, SpawnError> {
    let creds = crate::permissions::Credentials::from_uid_gid(uid, gid)
        .with_umask(crate::users::shell_umask());
    spawn_bytes_credentials_affinity(
        bytes,
        name,
        parent_pid,
        cpu,
        creds,
        argv,
        envp,
        priority,
        pinned,
        osabi_none_linux_marker,
        require_linux,
    )
}

fn spawn_bytes_credentials_affinity(
    bytes: &[u8],
    name: &str,
    parent_pid: u32,
    cpu: usize,
    creds: crate::permissions::Credentials,
    argv: &[&[u8]],
    envp: &[&[u8]],
    priority: u8,
    pinned: bool,
    osabi_none_linux_marker: bool,
    require_linux: bool,
) -> Result<u32, SpawnError> {
    // Validate before allocating the process root so malformed input cannot
    // even create an address space.
    elf::validate(bytes).map_err(SpawnError::Elf)?;
    let abi = elf::abi_from_elf(bytes, osabi_none_linux_marker);
    if require_linux && !abi.is_linux() {
        return Err(SpawnError::NotLinux);
    }
    let root = paging::create_user_root().ok_or(SpawnError::OutOfMemory)?;
    let loaded = match elf::load(root, bytes) {
        Ok(loaded) => loaded,
        Err(error) => {
            paging::destroy_user_root(root);
            return Err(SpawnError::Elf(error));
        }
    };
    let stack_top = if abi.is_linux() { LINUX_STACK_TOP } else { STACK_TOP };
    let user_rsp = match build_stack(root, stack_top, abi.is_linux(), argv, envp) {
        Some(rsp) => rsp,
        None => {
            paging::destroy_user_root(root);
            return Err(SpawnError::Stack);
        }
    };
    let renderer = core::ptr::eq(bytes, crate::browser::worker::IMAGE);
    start_image(
        root, loaded.entry, user_rsp, name, parent_pid, cpu, creds, priority, pinned,
        abi.is_linux(), renderer,
    )
}

fn start_image(
    root: u64,
    entry: u64,
    stack: u64,
    name: &str,
    parent_pid: u32,
    cpu: usize,
    creds: crate::permissions::Credentials,
    priority: u8,
    pinned: bool,
    linux: bool,
    renderer: bool,
) -> Result<u32, SpawnError> {
    let index = match process::allocate_credentials(parent_pid, root, name, creds) {
        Some(index) => index,
        None => {
            paging::destroy_user_root(root);
            return Err(SpawnError::Process);
        }
    };
    // Bind the filter before publishing a runnable thread. Neither a process
    // name nor a user-supplied ELF can request a renderer result channel.
    if renderer && !crate::browser::worker::reserve(index) {
        process::release(index);
        return Err(SpawnError::Process);
    }
    process::set_linux_abi(index, linux);
    let pid = process::pid(index);
    let Some(_sched_id) = sched::spawn_user_affinity(
        cpu,
        priority,
        entry,
        stack,
        root,
        index,
        "user",
        pinned,
    ) else {
        if renderer { crate::browser::worker::release(index); }
        process::release(index);
        return Err(SpawnError::Scheduler);
    };
    // The kernel thread id of the leader is its process id.
    process::set_thread(index, pid as u64);
    Ok(pid)
}

/// Launch the Firefox PIE and its PT_INTERP from the Linux runtime partition.
pub fn run_firefox(args: &[&str]) -> i64 {
    use crate::linux_runtime as runtime;
    let (executable, interpreter) = match (|| {
        let files = runtime::mount()?;
        crate::kprintln!("[firefox] LinuxRuntime mounted at {} ({} files)", runtime::PREFIX, files);
        Ok::<_, i64>((runtime::read_image(runtime::FIREFOX)?, runtime::read_image(runtime::INTERPRETER)?))
    })() {
        Ok(images) => images,
        Err(errno) => {
            crate::kprintln!("[firefox] cannot read Firefox runtime: errno {}", errno);
            return 126;
        }
    };
    let mut argv: [&[u8]; MAX_ARGS] = [&[]; MAX_ARGS];
    if args.len() >= MAX_ARGS {
        crate::kprintln!("[firefox] too many arguments");
        return 2;
    }
    argv[0] = runtime::FIREFOX.as_bytes();
    for (slot, arg) in argv[1..].iter_mut().zip(args) {
        *slot = arg.as_bytes();
    }
    let account = crate::users::shell_account();
    let creds = crate::permissions::Credentials::from_uid_gid(account.uid, account.gid)
        .with_umask(crate::users::shell_umask());
    let child = spawn_firefox(&executable, &interpreter, &argv[..args.len() + 1], creds);
    drop((executable, interpreter));
    match child {
        Ok(pid) => {
            let status = process::wait(0, pid);
            crate::kprintln!("[firefox] pid {} exited with status {}", pid, status);
            i64::from(status)
        }
        Err(error) => {
            crate::kprintln!("[firefox] launch failed: {}", error.as_str());
            126
        }
    }
}

fn spawn_firefox(
    bytes: &[u8],
    interpreter: &[u8],
    argv: &[&[u8]],
    creds: crate::permissions::Credentials,
) -> Result<u32, SpawnError> {
    let root = paging::create_user_root().ok_or(SpawnError::OutOfMemory)?;
    let setup = (|| {
        let (entry, image) = elf::load_linux_pie(root, bytes, interpreter).map_err(SpawnError::Elf)?;
        let bottom = map_stack(root, LINUX_STACK_TOP, LINUX_STACK_PAGES).ok_or(SpawnError::Stack)?;
        let stack = build_linux_stack(
            root, LINUX_STACK_TOP, bottom, argv, crate::linux_runtime::ENVIRONMENT,
            Some((&image, creds)),
        )
            .ok_or(SpawnError::Stack)?;
        Ok((entry, image.entry, stack))
    })();
    let (entry, main_entry, stack) = match setup {
        Ok(setup) => setup,
        Err(error) => {
            paging::destroy_user_root(root);
            return Err(error);
        }
    };
    crate::kprintln!(
        "[firefox] ELF entry {:#x}; entering {} at {:#x}",
        main_entry, elf::LINUX_INTERPRETER_PATH, entry,
    );
    start_image(root, entry, stack, "firefox", 0, smp::current_index(), creds, 0, true, true, false)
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
    let creds = crate::permissions::Credentials::from_uid_gid(uid, gid)
        .with_umask(crate::users::shell_umask());
    let bytes = match crate::vfs::execute_file_as(path, creds) {
        Ok(bytes) => bytes,
        Err(error) => {
            crate::kprintln!(
                "  user        '{}' cannot be loaded from {}: {}",
                name,
                path,
                error.message
            );
            return false;
        }
    };
    let pid = match spawn_bytes_credentials_affinity(
        &bytes,
        name,
        0,
        smp::current_index(),
        creds,
        argv,
        envp,
        0,
        true,
        false,
        false,
    ) {
        Ok(pid) => pid,
        Err(error) => {
            crate::kprintln!("  user        '{}' rejected: {}", name, error.as_str());
            return false;
        }
    };
    let code = process::wait(0, pid);
    if code == 0 {
        true
    } else {
        crate::kprintln!("  user        '{}' exited with status {}", name, code);
        false
    }
}

/// Run a Linux x86-64 ELF from the VFS with the explicit Linux loader policy.
/// OSABI 3 selects Linux by itself; OSABI 0 requires the documented marker.
/// The process receives the separate Linux stack and brk/mmap layout.
pub fn run_linux_file(
    path: &str,
    uid: u32,
    gid: u32,
    argv: &[&[u8]],
    envp: &[&[u8]],
    osabi_none_linux_marker: bool,
) -> bool {
    let bytes = match crate::vfs::read_file(path, uid, gid) {
        Ok(bytes) => bytes,
        Err(_) if path == LINUX_PROBE_PATH => {
            alloc::vec::Vec::from(elf::LINUX_PROBE)
        }
        Err(_) if path == LINUX_PROBE_CHILD_PATH => {
            alloc::vec::Vec::from(elf::LINUX_PROBE_CHILD)
        }
        Err(error) => {
            crate::kprintln!("[linux] cannot load '{}': {}", path, error);
            return false;
        }
    };
    let name = path.rsplit('/').next().unwrap_or("linux-probe");
    let pid = match spawn_bytes_priority_affinity(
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
        osabi_none_linux_marker,
        true,
    ) {
        Ok(pid) => pid,
        Err(error) => {
            crate::kprintln!("[linux] rejected '{}': {}", path, error.as_str());
            return false;
        }
    };
    let code = process::wait(0, pid);
    if code == 0 {
        true
    } else {
        crate::kprintln!("[linux] '{}' exited with status {}", path, code);
        false
    }
}

fn exec_errno(error: elf::Error) -> i64 {
    match error {
        elf::Error::OutOfMemory => crate::linux_syscall::ENOMEM,
        elf::Error::Interpreter
        | elf::Error::Dynamic
        | elf::Error::NotStatic
        | elf::Error::WrongType
        | elf::Error::WrongMachine
        | elf::Error::BadMagic
        | elf::Error::TooShort
        | elf::Error::Not64Bit
        | elf::Error::NotLittleEndian
        | elf::Error::UnsupportedOsabi
        | elf::Error::BadHeaderSize
        | elf::Error::BadProgramHeaders
        | elf::Error::BadSegment
        | elf::Error::BadAlignment
        | elf::Error::BadAddress
        | elf::Error::WriteExecute
        | elf::Error::Overlap
        | elf::Error::NoEntry
        | elf::Error::EntryNotExecutable => crate::linux_syscall::ENOEXEC,
    }
}

fn exec_permitted(entry: &crate::vfs::Entry, uid: u32, gid: u32) -> bool {
    let bits = if uid == entry.uid {
        (entry.mode >> 6) & 0o7
    } else if gid == entry.gid {
        (entry.mode >> 3) & 0o7
    } else {
        entry.mode & 0o7
    };
    if uid == 0 {
        entry.mode & 0o111 != 0
    } else {
        bits & 0o1 != 0
    }
}

/// Replace the current Linux process image from already loaded ELF bytes.
/// Every failure before `linux_replace_root` leaves the old address space and
/// program untouched.
pub fn exec_linux_bytes(
    index: usize,
    bytes: &[u8],
    name: &str,
    argv: &[&[u8]],
    envp: &[&[u8]],
) -> Result<crate::linux_syscall::ExecImage, i64> {
    if argv.len() > LINUX_MAX_ARGS || envp.len() > LINUX_MAX_ARGS {
        return Err(crate::linux_syscall::E2BIG);
    }
    let dynamic = elf::is_pie_executable(bytes);
    if !dynamic {
        elf::validate(bytes).map_err(exec_errno)?;
        if !elf::abi_from_elf(bytes, false).is_linux() {
            return Err(crate::linux_syscall::ENOEXEC);
        }
    }
    let (uid, gid) = process::credentials(index).ok_or(crate::linux_syscall::EINVAL)?;
    let root = paging::create_user_root().ok_or(crate::linux_syscall::ENOMEM)?;
    let built = (|| -> Result<(u64, u64), i64> {
        if dynamic {
            let interpreter = crate::linux_runtime::read_image(crate::linux_runtime::INTERPRETER)
                .map_err(|errno| errno)?;
            let (entry, image) =
                elf::load_linux_pie(root, bytes, &interpreter).map_err(exec_errno)?;
            let bottom = map_stack(root, LINUX_STACK_TOP, LINUX_STACK_PAGES)
                .ok_or(crate::linux_syscall::ENOMEM)?;
            let creds = crate::permissions::Credentials::from_uid_gid(uid, gid);
            let stack = build_linux_stack(
                root,
                LINUX_STACK_TOP,
                bottom,
                argv,
                envp,
                Some((&image, creds)),
            )
                .ok_or(crate::linux_syscall::ENOMEM)?;
            Ok((entry, stack))
        } else {
            let loaded = elf::load(root, bytes).map_err(exec_errno)?;
            let bottom = map_stack(root, LINUX_STACK_TOP, LINUX_STACK_PAGES)
                .ok_or(crate::linux_syscall::ENOMEM)?;
            let stack = build_linux_stack(
                root,
                LINUX_STACK_TOP,
                bottom,
                argv,
                envp,
                None,
            )
                .ok_or(crate::linux_syscall::ENOMEM)?;
            Ok((loaded.entry, stack))
        }
    })();
    let (entry, user_rsp) = match built {
        Ok(result) => result,
        Err(errno) => {
            paging::destroy_user_root(root);
            return Err(errno);
        }
    };
    let old_root = match process::linux_replace_root(index, root, name) {
        Some(old) => old,
        None => {
            paging::destroy_user_root(root);
            return Err(crate::linux_syscall::EINVAL);
        }
    };
    let thread = sched::current_thread();
    if !thread.is_null() {
        // SAFETY: the current thread owns this kernel stack and is running the
        // execve syscall; its saved user frame is updated before sysret.
        unsafe {
            (*thread).address_space = root;
        }
    }
    paging::switch_user_root(root);
    if old_root != 0 && process::root_release(old_root) {
        paging::destroy_user_root(old_root);
    }
    process::finish_vfork(index);
    Ok(crate::linux_syscall::ExecImage {
        entry,
        stack: user_rsp,
    })
}

/// Load a static Linux ELF from AngelFS (or the built-in probe path) and
/// replace the current process image. Missing execute permission, missing
/// files, non-ELF images, dynamic interpreters and unsupported ABIs return a
/// Linux errno before the address space is touched.
pub fn exec_linux_path(
    index: usize,
    path: &str,
    argv: &[&[u8]],
    envp: &[&[u8]],
) -> Result<crate::linux_syscall::ExecImage, i64> {
    let (uid, gid) = process::credentials(index).ok_or(crate::linux_syscall::EINVAL)?;
    let mut builtin = false;
    if crate::linux_runtime::owns_path(path) {
        let entry = crate::linux_runtime::stat(path)?;
        if entry.mode & crate::linux_syscall::S_IFMT != crate::linux_syscall::S_IFREG
            || entry.mode & 0o111 == 0
        {
            return Err(crate::linux_syscall::EACCES);
        }
        let bytes = crate::linux_runtime::read_image(path)?;
        let name = path.rsplit('/').next().unwrap_or("linux");
        return exec_linux_bytes(index, &bytes, name, argv, envp);
    }
    let bytes = match crate::vfs::read_file(path, uid, gid) {
        Ok(bytes) => bytes,
        Err(_) if path == LINUX_PROBE_PATH => {
            builtin = true;
            alloc::vec::Vec::from(elf::LINUX_PROBE)
        }
        Err(_) if path == LINUX_PROBE_CHILD_PATH => {
            builtin = true;
            alloc::vec::Vec::from(elf::LINUX_PROBE_CHILD)
        }
        Err(error) => {
            return Err(match error {
                "file does not exist" | "directory does not exist" => crate::linux_syscall::ENOENT,
                "permission denied" => crate::linux_syscall::EACCES,
                "not a regular file" => crate::linux_syscall::EACCES,
                _ => crate::linux_syscall::EIO,
            });
        }
    };
    if !builtin {
        let entry = crate::vfs::stat(path).ok_or(crate::linux_syscall::ENOENT)?;
        if entry.is_dir || !exec_permitted(&entry, uid, gid) {
            return Err(crate::linux_syscall::EACCES);
        }
    }
    let name = path.rsplit('/').next().unwrap_or("linux");
    exec_linux_bytes(index, &bytes, name, argv, envp)
}

/// Find a Ring-3 ELF on the boot volume (the FAT32 ESP) by 8.3 name. The name
/// may be typed with or without `.ELF`; a leading `/` is ignored because the
/// FAT path walker starts at the root. Returns the resolved 8.3 name and the
/// bytes, or `None` when the file is absent or unreadable.
fn boot_image(name: &str) -> Option<(alloc::string::String, alloc::vec::Vec<u8>)> {
    let trimmed = name.trim_start_matches('/');
    if trimmed.is_empty() || trimmed.len() > 64 {
        return None;
    }
    let mut candidates: [alloc::string::String; 2] =
        [alloc::string::String::new(), alloc::string::String::new()];
    candidates[0].push_str(trimmed);
    let mut count = 1usize;
    if !trimmed.contains('.') {
        candidates[1].push_str(trimmed);
        candidates[1].push_str(".ELF");
        count = 2;
    }
    for candidate in candidates.iter().take(count) {
        if let Some(bytes) = crate::wallpaper::boot::boot_volume_file(candidate.as_str()) {
            return Some((candidate.clone(), bytes));
        }
    }
    None
}

/// Shell `run <name>`: load a Ring-3 ELF from the boot volume, the built-in
/// program set or the VFS, wait for it to finish and always print the exit
/// status. A fault kills only the child: the kernel prints the fault report
/// and this call returns a negative status.
pub fn run_command(name: &str, args: &[&str], uid: u32, gid: u32) -> i64 {
    let creds = crate::permissions::Credentials::from_uid_gid(uid, gid)
        .with_umask(crate::users::shell_umask());
    let mut argv: [&[u8]; MAX_ARGS] = [&[]; MAX_ARGS];
    let mut argc = 1usize;
    argv[0] = name.as_bytes();
    for arg in args {
        if argc == MAX_ARGS {
            break;
        }
        argv[argc] = arg.as_bytes();
        argc += 1;
    }
    let argv = &argv[..argc];
    let envp: [&[u8]; 0] = [];
    let spawn = if let Some((file, bytes)) = boot_image(name) {
        crate::kprintln!(
            "[run] boot       {} | {} bytes from the boot volume",
            file,
            bytes.len()
        );
        spawn_bytes_credentials_affinity(
            &bytes,
            name,
            0,
            smp::current_index(),
            creds,
            &argv,
            &envp,
            0,
            true,
            false,
            false,
        )
    } else if let Some(bytes) = image(name) {
        spawn_bytes_credentials_affinity(
            bytes,
            name,
            0,
            smp::current_index(),
            creds,
            &argv,
            &envp,
            0,
            true,
            false,
            false,
        )
    } else {
        match crate::vfs::execute_file_as(name, creds) {
            Ok(bytes) => spawn_bytes_credentials_affinity(
                &bytes,
                name,
                0,
                smp::current_index(),
                creds,
                &argv,
                &envp,
                0,
                true,
                false,
                false,
            ),
            Err(error) => {
                crate::kprintln!("[run] rejected   {}: {}", name, error.message);
                return 126;
            }
        }
    };
    let pid = match spawn {
        Ok(pid) => pid,
        Err(error) => {
            crate::kprintln!("[run] rejected   {}: {}", name, error.as_str());
            return 126;
        }
    };
    let code = process::wait(0, pid);
    crate::kprintln!("[run] {} pid {} exit status {}", name, pid, code);
    i64::from(code)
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

/// Clone a vfork child process. The child shares the parent's address-space
/// root and descriptor objects until it execs or exits; the parent blocks in
/// this syscall until that happens.
pub fn clone_vfork(
    index: usize,
    frame: *mut crate::syscall::SyscallFrame,
    flags: u64,
    child_stack: u64,
    tls: u64,
) -> Result<u64, i64> {
    use crate::linux_syscall::{
        CLONE_VFORK, CLONE_VM, EAGAIN, EFAULT, EINVAL, ENOMEM, ESRCH,
    };
    let _ = tls;
    let vfork_only = CLONE_VM | CLONE_VFORK | 0xff;
    if flags & (CLONE_VM | CLONE_VFORK) != (CLONE_VM | CLONE_VFORK)
        || flags & !vfork_only != 0
    {
        return Err(EINVAL);
    }
    if process::state(index) != process::RUNNING || process::kill_requested(index) {
        return Err(ESRCH);
    }
    let root = process::root(index);
    if root == 0 {
        return Err(ESRCH);
    }
    if child_stack == 0 || child_stack & 15 != 0 {
        return Err(EINVAL);
    }
    if child_stack < 8 || !paging::user_range_ok(root, child_stack - 8, 8, true, false) {
        return Err(EFAULT);
    }
    if frame.is_null() {
        return Err(EFAULT);
    }
    let (uid, gid) = process::credentials(index).ok_or(ESRCH)?;
    let creds = crate::permissions::Credentials::from_uid_gid(uid, gid);
    if !process::root_share(root) {
        return Err(ENOMEM);
    }
    let parent_pid = process::pid(index);
    let child = match process::allocate_credentials(parent_pid, root, "vfork", creds) {
        Some(child) => child,
        None => {
            // Drop the extra root holder; the parent still owns the root.
            if process::root_release(root) {
                paging::destroy_user_root(root);
            }
            return Err(EAGAIN);
        }
    };
    if !process::setup_vfork_child(index, child) {
        process::release(child);
        return Err(EAGAIN);
    }
    let parent = unsafe { &*frame };
    let context = sched::Context {
        rax: 0,
        rcx: parent.rip,
        rdx: parent.rdx,
        rbx: parent.rbx,
        rbp: parent.rbp,
        rsi: parent.rsi,
        rdi: parent.rdi,
        r8: parent.r8,
        r9: parent.r9,
        r10: parent.r10,
        r11: parent.rflags,
        r12: parent.r12,
        r13: parent.r13,
        r14: parent.r14,
        r15: parent.r15,
        rip: parent.rip,
        cs: crate::arch::USER_CODE as u64,
        rflags: parent.rflags | 0x202,
        user_rsp: child_stack,
        user_ss: crate::arch::USER_DATA as u64,
    };
    let cpu = smp::current_index();
    let priority = sched::current_priority();
    let child_pid = process::pid(child);
    if sched::spawn_user_clone(
        cpu,
        priority,
        &context,
        root,
        child,
        child_pid as u64,
        "user",
        true,
        sched::current_fs_base(),
        0,
    )
    .is_none()
    {
        process::release(child);
        return Err(EAGAIN);
    }
    process::set_thread(child, child_pid as u64);
    // vfork: the parent sleeps until the child execs or terminates.
    while process::vfork_active(child) {
        sched::sleep_ms(1);
    }
    Ok(child_pid as u64)
}

/// Clone a process with a private copy of the parent's address space and
/// descriptor table (fork semantics; no CLONE_VM / CLONE_THREAD).
pub fn clone_fork(
    index: usize,
    frame: *mut crate::syscall::SyscallFrame,
    flags: u64,
    child_stack: u64,
    parent_tid: u64,
    child_tid: u64,
) -> Result<u64, i64> {
    use crate::linux_syscall::{
        CLONE_CHILD_CLEARTID, CLONE_CHILD_SETTID, CLONE_PARENT_SETTID, EAGAIN, EFAULT,
        EINVAL, ENOMEM, ESRCH,
    };
    if process::state(index) != process::RUNNING || process::kill_requested(index) {
        return Err(ESRCH);
    }
    let root = process::root(index);
    if root == 0 {
        return Err(ESRCH);
    }
    if child_stack != 0 && (child_stack < 8 || child_stack & 15 != 0) {
        return Err(EINVAL);
    }
    if frame.is_null() {
        return Err(EFAULT);
    }
    let parent = unsafe { &*frame };
    let user_rsp = if child_stack != 0 {
        if !paging::user_range_ok(root, child_stack - 8, 8, true, false) {
            return Err(EFAULT);
        }
        child_stack
    } else {
        parent.user_rsp
    };
    let (uid, gid) = process::credentials(index).ok_or(ESRCH)?;
    let creds = crate::permissions::Credentials::from_uid_gid(uid, gid);
    let new_root = paging::clone_user_root(root).ok_or(ENOMEM)?;
    if flags & CLONE_PARENT_SETTID != 0
        && parent_tid != 0
        && !paging::user_range_ok(root, parent_tid, 4, true, false)
    {
        paging::destroy_user_root(new_root);
        return Err(EFAULT);
    }
    if flags & (CLONE_CHILD_SETTID | CLONE_CHILD_CLEARTID) != 0
        && child_tid != 0
        && !paging::user_range_ok(new_root, child_tid, 4, true, false)
    {
        paging::destroy_user_root(new_root);
        return Err(EFAULT);
    }
    let parent_pid = process::pid(index);
    let child = match process::allocate_credentials(parent_pid, new_root, "fork", creds) {
        Some(child) => child,
        None => {
            paging::destroy_user_root(new_root);
            return Err(EAGAIN);
        }
    };
    if !process::setup_fork_child(index, child) {
        process::release(child);
        return Err(EAGAIN);
    }
    let child_pid = process::pid(child);
    if flags & CLONE_CHILD_SETTID != 0
        && child_tid != 0
        && !write_user(new_root, child_tid, &(child_pid as u32).to_le_bytes())
    {
        process::release(child);
        return Err(EFAULT);
    }
    if flags & CLONE_PARENT_SETTID != 0
        && parent_tid != 0
        && !write_user(root, parent_tid, &(child_pid as u32).to_le_bytes())
    {
        process::release(child);
        return Err(EFAULT);
    }
    let clear_child_tid = if flags & CLONE_CHILD_CLEARTID != 0 {
        child_tid
    } else {
        0
    };
    let context = sched::Context {
        rax: 0,
        rcx: parent.rip,
        rdx: parent.rdx,
        rbx: parent.rbx,
        rbp: parent.rbp,
        rsi: parent.rsi,
        rdi: parent.rdi,
        r8: parent.r8,
        r9: parent.r9,
        r10: parent.r10,
        r11: parent.rflags,
        r12: parent.r12,
        r13: parent.r13,
        r14: parent.r14,
        r15: parent.r15,
        rip: parent.rip,
        cs: crate::arch::USER_CODE as u64,
        rflags: parent.rflags | 0x202,
        user_rsp,
        user_ss: crate::arch::USER_DATA as u64,
    };
    let cpu = smp::current_index();
    let priority = sched::current_priority();
    if sched::spawn_user_clone(
        cpu,
        priority,
        &context,
        new_root,
        child,
        child_pid as u64,
        "user",
        true,
        sched::current_fs_base(),
        clear_child_tid,
    )
    .is_none()
    {
        process::release(child);
        return Err(EAGAIN);
    }
    process::set_thread(child, child_pid as u64);
    Ok(child_pid as u64)
}

/// Create a shared-memory thread through Linux clone(2). The child's saved
/// register frame is derived from the parent's syscall frame with RAX=0 and
/// the supplied user stack; its kernel stack is private.
pub fn clone_thread(
    index: usize,
    frame: *mut crate::syscall::SyscallFrame,
    flags: u64,
    child_stack: u64,
    parent_tid: u64,
    child_tid: u64,
    tls: u64,
) -> Result<u64, i64> {
    use crate::linux_syscall::{
        CLONE_ALLOWED, CLONE_CHILD_CLEARTID, CLONE_CHILD_SETTID, CLONE_SETTLS,
        CLONE_THREAD_REQUIRED, EAGAIN, EFAULT, EINVAL, ESRCH,
    };
    let _ = parent_tid;
    if flags & CLONE_THREAD_REQUIRED != CLONE_THREAD_REQUIRED
        || flags & !CLONE_ALLOWED != 0
    {
        return Err(EINVAL);
    }
    let fs_base = if flags & CLONE_SETTLS != 0 {
        if tls < paging::USER_BASE || tls >= paging::USER_LIMIT {
            return Err(EINVAL);
        }
        tls
    } else {
        sched::current_fs_base()
    };
    if process::state(index) != process::RUNNING || process::kill_requested(index) {
        return Err(ESRCH);
    }
    let root = process::root(index);
    if root == 0 {
        return Err(ESRCH);
    }
    if child_stack == 0 || child_stack & 15 != 0 {
        return Err(EINVAL);
    }
    if child_stack < 8 || !paging::user_range_ok(root, child_stack - 8, 8, true, false) {
        return Err(EFAULT);
    }
    if frame.is_null() {
        return Err(EFAULT);
    }
    // SAFETY: the syscall stub keeps the frame live on this thread's kernel
    // stack while the dispatcher runs.
    let parent = unsafe { &*frame };
    let context = sched::Context {
        rax: 0,
        rcx: parent.rip,
        rdx: parent.rdx,
        rbx: parent.rbx,
        rbp: parent.rbp,
        rsi: parent.rsi,
        rdi: parent.rdi,
        r8: parent.r8,
        r9: parent.r9,
        r10: parent.r10,
        r11: parent.rflags,
        r12: parent.r12,
        r13: parent.r13,
        r14: parent.r14,
        r15: parent.r15,
        rip: parent.rip,
        cs: crate::arch::USER_CODE as u64,
        rflags: parent.rflags | 0x202,
        user_rsp: child_stack,
        user_ss: crate::arch::USER_DATA as u64,
    };
    if !process::add_thread(index) {
        return Err(EAGAIN);
    }
    let tid = process::allocate_tid();
    if flags & CLONE_CHILD_SETTID != 0 && child_tid != 0 {
        if !write_user(root, child_tid, &(tid as u32).to_le_bytes()) {
            process::cancel_thread(index);
            return Err(EFAULT);
        }
    }
    let clear_child_tid = if flags & CLONE_CHILD_CLEARTID != 0 {
        child_tid
    } else {
        0
    };
    let cpu = smp::current_index();
    let priority = sched::current_priority();
    match sched::spawn_user_clone(
        cpu, priority, &context, root, index, tid, "thread", true, fs_base, clear_child_tid,
    ) {
        Some(tid) => Ok(tid),
        None => {
            process::cancel_thread(index);
            Err(EAGAIN)
        }
    }
}

/// Ring-3 exception path. A fault in any thread terminates the whole process
/// group through the process-wide kill path; the kernel remains alive and the
/// shell continues. Kernel faults still use the fatal stage-2 policy.
pub fn handle_user_fault(vector: u64, error: u64, rip: u64, cr2: u64) -> ! {
    let index = process::current_index();
    let pid = index.map(process::pid).unwrap_or(0);
    crate::wallpaper::runtime::fault(pid);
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
    sched::exit_group(-1)
}
