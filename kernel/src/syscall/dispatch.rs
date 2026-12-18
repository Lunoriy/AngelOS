use super::*;

const SYS_OPEN: u64 = 31;
const SYS_BRK: u64 = 34;
const SYS_READDIR: u64 = 35;

pub(super) fn dispatch_inner(frame: *mut SyscallFrame) -> u64 {
    if frame.is_null() {
        return ERROR;
    }
    if process::kill_requested_current() {
        sched::exit_code(-2);
    }
    // SAFETY: the assembly stub points RCX at its own live kernel-stack frame.
    let number = unsafe { (*frame).number };
    let rdi = unsafe { (*frame).rdi };
    let rsi = unsafe { (*frame).rsi };
    let rdx = unsafe { (*frame).rdx };
    let r10 = unsafe { (*frame).r10 };
    let r8 = unsafe { (*frame).r8 };
    let r9 = unsafe { (*frame).r9 };

    // One-shot renderer ABI. No native or Linux service, including console
    // output, is reachable through the normal dispatch below.
    if let Some(index) = process::current_index().filter(|&i| crate::browser::worker::owns(i)) {
        if number != SYS_EXIT {
            return ERROR;
        }
        if rdi != 0 || !(1..=1024).contains(&rdx) {
            sched::exit_code(1);
        }
        let Some(bytes) = copy_user_bytes(process::root(index), rsi, rdx, false) else {
            sched::exit_code(1);
        };
        paging::user_access_begin();
        let accepted = crate::browser::worker::submit(bytes);
        paging::user_access_end();
        sched::exit_code(if accepted { 0 } else { 1 });
    }

    let abi = match process::current_index() {
        Some(index) if process::uses_linux(index) => linux_syscall::Abi::Linux,
        _ => linux_syscall::Abi::Native,
    };
    let result = linux_syscall::route(
        abi,
        || match number {
        SYS_WRITE => {
            let Some(root) = current_root() else {
                return ERROR;
            };
            let Some(index) = process::current_index() else {
                return ERROR;
            };
            let fd = rdi;
            match pipes::fd_type(index, fd) {
                Some(pipes::FdType::PipeWrite(_)) => {
                    return pipes::pipe_write(root, index, fd, rsi, rdx) as u64;
                }
                Some(pipes::FdType::File) => {
                    return process::native_file_write(root, index, fd, rsi, rdx) as u64;
                }
                Some(pipes::FdType::Stdout) | Some(pipes::FdType::Stderr) => {
                    let Some(bytes) = copy_user_bytes(root, rsi, rdx, false) else {
                        return EFAULT;
                    };
                    paging::user_access_begin();
                    let written = write_serial(bytes);
                    paging::user_access_end();
                    return written;
                }
                _ => return EBADF,
            }
        }
        SYS_READ => {
            let Some(root) = current_root() else {
                return ERROR;
            };
            let Some(index) = process::current_index() else {
                return ERROR;
            };
            let fd = rdi;
            match pipes::fd_type(index, fd) {
                Some(pipes::FdType::PipeRead(_)) => {
                    return pipes::pipe_read(root, index, fd, rsi, rdx) as u64;
                }
                Some(pipes::FdType::File) => {
                    return process::native_file_read(root, index, fd, rsi, rdx) as u64;
                }
                Some(pipes::FdType::Stdin) => {
                    let Some(buffer) = copy_user_bytes_mut(root, rsi, rdx) else {
                        return EFAULT;
                    };
                    if buffer.is_empty() {
                        return 0;
                    }
                    if !crate::jobctl::terminal_read_allowed_for(index) {
                        return ERROR;
                    }
                    let mut count = 0usize;
                    paging::user_access_begin();
                    while count < buffer.len() {
                        match crate::input::try_read() {
                            Some(byte) => {
                                buffer[count] = byte;
                                count += 1;
                            }
                            None => break,
                        }
                    }
                    paging::user_access_end();
                    return if count == 0 {
                        ERROR
                    } else {
                        count as u64
                    };
                }
                _ => return EBADF,
            }
        }
        SYS_EXIT => {
            sched::exit_code(rdi as i32);
        }
        SYS_GETPID => process::current_pid() as u64,
        SYS_GETUID => process::current_credentials().0 as u64,
        SYS_GETGID => process::current_credentials().1 as u64,
        SYS_STAT | SYS_LSTAT => {
            let Some(root) = current_root() else {
                return ERROR;
            };
            let mut path_bytes = [0u8; 256];
            let Some(length) = copy_path(root, rdi, &mut path_bytes) else {
                return EINVAL as u64;
            };
            let Ok(path) = core::str::from_utf8(&path_bytes[..length]) else {
                return EINVAL as u64;
            };
            let creds = process::current_credentials_full();
            match crate::vfs::stat_as(path, creds) {
                Ok(item) => {
                    let encoded = permissions::encode_stat(
                        item.ino,
                        item.is_dir,
                        item.size as u32,
                        item.mode,
                        item.uid,
                        item.gid,
                    );
                    let Some(destination) = copy_user_bytes_mut(root, rsi, STAT_SIZE as u64) else {
                        return EINVAL as u64;
                    };
                    paging::user_access_begin();
                    destination.copy_from_slice(&encoded);
                    paging::user_access_end();
                    0
                }
                Err(error) => error.code as u64,
            }
        }
        SYS_CHMOD => {
            let Some(root) = current_root() else {
                return ERROR;
            };
            let mut path_bytes = [0u8; 256];
            let Some(length) = copy_path(root, rdi, &mut path_bytes) else {
                return EINVAL as u64;
            };
            let Ok(path) = core::str::from_utf8(&path_bytes[..length]) else {
                return EINVAL as u64;
            };
            let creds = process::current_credentials_full();
            let mode = (rsi & 0o777) as u16;
            match crate::vfs::chmod_as(path, creds, mode) {
                Ok(_) => 0,
                Err(error) => error.code as u64,
            }
        }
        SYS_CHOWN => {
            let Some(root) = current_root() else {
                return ERROR;
            };
            let mut path_bytes = [0u8; 256];
            let Some(length) = copy_path(root, rdi, &mut path_bytes) else {
                return EINVAL as u64;
            };
            let Ok(path) = core::str::from_utf8(&path_bytes[..length]) else {
                return EINVAL as u64;
            };
            let creds = process::current_credentials_full();
            let owner = rsi as u32;
            let group = rdx as u32;
            let uid = if owner == u32::MAX { None } else { Some(owner) };
            let gid = if group == u32::MAX { None } else { Some(group) };
            match crate::vfs::chown_as(path, creds, uid, gid) {
                Ok(_) => 0,
                Err(error) => error.code as u64,
            }
        }
        SYS_UMASK => {
            let Some(index) = process::current_index() else {
                return ERROR;
            };
            let previous = process::set_umask(index, (rdi & 0o777) as u16);
            previous as u64
        }
        SYS_FSYNC => match crate::fs_mount::sync() {
            Ok(()) => 0,
            Err(_) => ERROR,
        },
        SYS_PROC_LIST => {
            let Some(root) = current_root() else {
                return ERROR;
            };
            if rdi == 0 || rsi == 0 || rsi > process::MAX_PROCESSES as u64 {
                return ERROR;
            }
            let entry_size = core::mem::size_of::<process::Info>();
            let Some(bytes) = (rsi as usize).checked_mul(entry_size) else {
                return ERROR;
            };
            if bytes > 1 << 20 || !paging::user_range_ok(root, rdi, bytes as u64, true, false) {
                return ERROR;
            }
            let mut infos = [process::Info {
                pid: 0,
                parent: 0,
                state: 0,
                uid: 0,
                gid: 0,
                name: [0; 16],
                threads: 0,
            }; process::MAX_PROCESSES];
            let count = process::snapshot(&mut infos[..rsi as usize]);
            let source = unsafe {
                core::slice::from_raw_parts(infos.as_ptr() as *const u8, count * entry_size)
            };
            let Some(destination) = copy_user_bytes_mut(root, rdi, source.len() as u64) else {
                return ERROR;
            };
            paging::user_access_begin();
            destination.copy_from_slice(source);
            paging::user_access_end();
            count as u64
        }
        SYS_THREAD_LIST => {
            let Some(root) = current_root() else {
                return ERROR;
            };
            if rdi == 0 || rsi == 0 || rsi > 64 {
                return ERROR;
            }
            let entry_size = core::mem::size_of::<process::ThreadInfo>();
            let Some(bytes) = (rsi as usize).checked_mul(entry_size) else {
                return ERROR;
            };
            if bytes > 1 << 20 || !paging::user_range_ok(root, rdi, bytes as u64, true, false) {
                return ERROR;
            }
            let mut rows = [process::ThreadInfo {
                pid: 0,
                tid: 0,
                state: 0,
                cpu: 0,
            }; 64];
            let count = process::thread_snapshot(&mut rows[..rsi as usize]);
            let source = unsafe {
                core::slice::from_raw_parts(rows.as_ptr() as *const u8, count * entry_size)
            };
            let Some(destination) = copy_user_bytes_mut(root, rdi, source.len() as u64) else {
                return ERROR;
            };
            paging::user_access_begin();
            destination.copy_from_slice(source);
            paging::user_access_end();
            count as u64
        }
        SYS_YIELD => {
            sched::yield_now();
            0
        }
        SYS_SLEEP => {
            delay_ms(rdi.min(60_000));
            if process::kill_requested_current() {
                sched::exit_code(-2);
            }
            0
        }
        SYS_MMAP => {
            let Some(index) = process::current_index() else {
                return ERROR;
            };
            match process::mmap(index, rdi, rsi) {
                Some(address) => address,
                None => ERROR,
            }
        }
        SYS_IPC => {
            let Some(root) = current_root() else { return ERROR; };
            let Some(index) = process::current_index() else { return ERROR; };
            if rsi < crate::ipc::HEADER as u64 || rsi > crate::ipc::MAX_MESSAGE as u64
                || r10 < crate::ipc::HEADER as u64 || r10 > crate::ipc::MAX_MESSAGE as u64 {
                return ERROR;
            }
            let mut request = [0u8; crate::ipc::MAX_MESSAGE];
            let mut response = [0u8; crate::ipc::MAX_MESSAGE];
            let Some(source) = copy_user_bytes(root, rdi, rsi, false) else { return ERROR; };
            if !paging::user_range_ok(root, rdx, r10, true, false) { return ERROR; }
            paging::user_access_begin();
            request[..rsi as usize].copy_from_slice(source);
            paging::user_access_end();
            let result = crate::ipc::TABLE.lock().transact(
                process::pid(index), &request[..rsi as usize], &mut response[..r10 as usize], &crate::ipc::KernelServices
            );
            let Ok(length) = result else { return ERROR; };
            let Some(destination) = copy_user_bytes_mut(root, rdx, length as u64) else { return ERROR; };
            paging::user_access_begin();
            destination.copy_from_slice(&response[..length]);
            paging::user_access_end();
            length as u64
        }
        SYS_MUNMAP => {
            let Some(index) = process::current_index() else {
                return ERROR;
            };
            process::munmap(index, rdi, rsi)
        }
        SYS_SPAWN => {
            let Some(root) = current_root() else {
                return ERROR;
            };
            let mut name = [0u8; 32];
            paging::user_access_begin();
            let length = copy_user_string(root, rdi, &mut name);
            paging::user_access_end();
            let Some(length) = length else {
                return ERROR;
            };
            let Ok(name) = core::str::from_utf8(&name[..length]) else {
                return ERROR;
            };
            let parent = process::current_pid();
            let creds = process::current_credentials_full();
            match crate::user::spawn_with_credentials(
                name,
                parent,
                crate::smp::current_index(),
                creds,
                &[],
                &[],
            ) {
                Some(pid) => pid as u64,
                None => ERROR,
            }
        }
        SYS_SPAWN_ARGS => {
            let Some(root) = current_root() else {
                return ERROR;
            };
            let mut name = [0u8; 32];
            let mut arg_bytes = [[0u8; 128]; 8];
            let mut env_bytes = [[0u8; 128]; 8];
            let mut arg_lengths = [0usize; 8];
            let mut env_lengths = [0usize; 8];
            paging::user_access_begin();
            let copied = copy_user_string(root, rdi, &mut name).is_some()
                && copy_user_string_array(root, rsi, r10, &mut arg_bytes, &mut arg_lengths)
                && copy_user_string_array(root, r8, r9, &mut env_bytes, &mut env_lengths);
            paging::user_access_end();
            if !copied {
                crate::kprintln!("[args] copy failed rdi={:#x} rsi={:#x} argc={} r8={:#x} envc={}", rdi, rsi, r10, r8, r9);
                return ERROR;
            }
            let name_length = name.iter().position(|byte| *byte == 0).unwrap_or(0);
            let Ok(name) = core::str::from_utf8(&name[..name_length]) else {
                return ERROR;
            };
            let mut argv: [&[u8]; 8] = [&[]; 8];
            let mut envp: [&[u8]; 8] = [&[]; 8];
            for index in 0..r10 as usize {
                argv[index] = &arg_bytes[index][..arg_lengths[index]];
            }
            for index in 0..r9 as usize {
                envp[index] = &env_bytes[index][..env_lengths[index]];
            }
            let parent = process::current_pid();
            let creds = process::current_credentials_full();
            match crate::user::spawn_with_credentials(
                name,
                parent,
                crate::smp::current_index(),
                creds,
                &argv[..r10 as usize],
                &envp[..r9 as usize],
            ) {
                Some(pid) => pid as u64,
                None => {
                    crate::kprintln!("[args] spawn failed name={} argc={} envc={}", name, r10, r9);
                    ERROR
                }
            }
        }
        SYS_WAIT => {
            let parent = process::current_pid();
            let code = process::wait(parent, rdi as u32);
            code as u64
        }
        SYS_CLOSE => {
            let Some(index) = process::current_index() else {
                return ERROR;
            };
            if pipes::close_fd(index, rdi) {
                if let Ok(fd) = usize::try_from(rdi) {
                    process::native_file_close(index, fd);
                }
                0
            } else {
                EBADF
            }
        }
        SYS_OPEN => {
            let Some(root) = current_root() else {
                return ERROR;
            };
            let Some(index) = process::current_index() else {
                return ERROR;
            };
            let mut path_bytes = [0u8; 256];
            paging::user_access_begin();
            let length = copy_user_string(root, rdi, &mut path_bytes);
            paging::user_access_end();
            let Some(length) = length else {
                return (-14i64) as u64;
            };
            let Ok(path) = core::str::from_utf8(&path_bytes[..length]) else {
                return EINVAL_RET;
            };
            if rsi > u32::MAX as u64 {
                return EINVAL_RET;
            }
            match process::native_open(index, path, rsi as u32, (rdx & 0o777) as u16) {
                Ok(fd) => fd,
                Err(error) => error as u64,
            }
        }
        SYS_BRK => {
            let Some(index) = process::current_index() else {
                return ERROR;
            };
            process::native_brk(index, rdi)
        }
        SYS_READDIR => {
            let Some(root) = current_root() else {
                return ERROR;
            };
            let Some(index) = process::current_index() else {
                return ERROR;
            };
            process::native_file_readdir(root, index, rdi, rsi, rdx) as u64
        }
        SYS_PIPE | LINUX_PIPE => {
            let Some(root) = current_root() else {
                return ERROR;
            };
            let Some(index) = process::current_index() else {
                return ERROR;
            };
            if rdi == 0 || !paging::user_range_ok(root, rdi, 8, true, false) {
                return EFAULT;
            }
            match pipes::create(index) {
                Ok((read_fd, write_fd)) => {
                    let Some(destination) = copy_user_bytes_mut(root, rdi, 8) else {
                        return EFAULT;
                    };
                    paging::user_access_begin();
                    destination[0..4].copy_from_slice(&read_fd.to_le_bytes());
                    destination[4..8].copy_from_slice(&write_fd.to_le_bytes());
                    paging::user_access_end();
                    0
                }
                Err(error) => error as u64,
            }
        }
        SYS_DUP | LINUX_DUP => {
            let Some(index) = process::current_index() else {
                return ERROR;
            };
            pipes::dup(index, rdi) as u64
        }
        SYS_DUP2 | LINUX_DUP2 => {
            let Some(index) = process::current_index() else {
                return ERROR;
            };
            pipes::dup2(index, rdi, rsi) as u64
        }
        SYS_KILL | LINUX_KILL => {
            let (uid, _) = process::current_credentials();
            if rdi == 0 || rdi > u32::MAX as u64 {
                return (-3i64) as u64;
            }
            signals::send_signal(uid, rdi as u32, rsi as i64) as u64
        }
        SYS_WAIT4 | LINUX_WAIT4 => {
            let Some(root) = current_root() else {
                return ERROR;
            };
            let parent_pid = process::current_pid();
            if !crate::jobctl::wait_options_valid(rdx) {
                return EINVAL_RET;
            }
            if rsi != 0 && !paging::user_range_ok(root, rsi, 4, true, false) {
                return EFAULT;
            }
            let (result, status) = process::wait4_call(parent_pid, rdi as i64, rdx);
            if result > 0 && rsi != 0 {
                let Some(destination) = copy_user_bytes_mut(root, rsi, 4) else {
                    return EFAULT;
                };
                paging::user_access_begin();
                destination.copy_from_slice(&status.to_le_bytes());
                paging::user_access_end();
            }
            result as u64
        }
        SYS_READ_FILE => {
            let Some(root) = current_root() else {
                return ERROR;
            };
            let mut path = [0u8; 128];
            paging::user_access_begin();
            let length = copy_user_string(root, rdi, &mut path);
            paging::user_access_end();
            let Some(length) = length else {
                return ERROR;
            };
            let Ok(path) = core::str::from_utf8(&path[..length]) else {
                return ERROR;
            };
            let (uid, gid) = process::current_credentials();
            let data = match crate::vfs::read_file(path, uid, gid) {
                Ok(data) => data,
                Err("file does not exist") => return ERROR - 1,
                Err("permission denied") => return ERROR - 2,
                Err(_) => return ERROR - 4,
            };
            if data.len() as u64 > rdx {
                return ERROR - 3;
            }
            if data.is_empty() {
                return 0;
            }
            let Some(destination) = copy_user_bytes_mut(root, rsi, data.len() as u64) else {
                return ERROR;
            };
            paging::user_access_begin();
            destination.copy_from_slice(&data);
            paging::user_access_end();
            data.len() as u64
        }
        SYS_VIDEO_FRAME => {
            let pid = process::current_pid();
            if !crate::wallpaper::runtime::authorized(pid) { return ERROR; }
            let (width, height) = (rsi as u32, rdx as u32);
            let count = match width.checked_mul(height) {
                Some(value) if width > 0 && height > 0
                    && width <= crate::wallpaper::video::MAX_WIDTH
                    && height <= crate::wallpaper::video::MAX_HEIGHT => value as usize,
                _ => return ERROR,
            };
            let bytes = count * 4;
            if r8 != bytes as u64 || rdi & 3 != 0 { return ERROR; }
            let Some(root) = current_root() else { return ERROR; };
            if !paging::user_range_ok(root, rdi, bytes as u64, false, false) { return ERROR; }
            let mut copy = alloc::vec::Vec::<u32>::new();
            if copy.try_reserve_exact(count).is_err() { return ERROR; }
            copy.resize(count, 0);
            paging::user_access_begin();
            // SAFETY: the full user range was validated above, and the private
            // address space remains mapped for this process's syscall.
            unsafe { core::ptr::copy_nonoverlapping(rdi as *const u32, copy.as_mut_ptr(), count); }
            paging::user_access_end();
            match crate::wallpaper::runtime::submit(pid, width, height, r10, &copy) {
                Ok(()) => 0,
                Err(_) => ERROR,
            }
        }
        SYS_VIDEO_FAIL => {
            let reason = match rdi {
                1 => "unsupported codec",
                2 => "malformed video file",
                3 => "low video memory",
                _ => return ERROR,
            };
            if crate::wallpaper::runtime::fail(process::current_pid(), reason) { 0 } else { ERROR }
        }
        SYS_INIT_CTL => {
            if process::current_credentials().0 != 0 {
                return ERROR;
            }
            match rdi {
                0 => {
                    let Some(root) = current_root() else {
                        return ERROR;
                    };
                    if rsi == 0 || rdx > INIT_STATUS_CAP as u64 {
                        return ERROR;
                    }
                    let Some(bytes) = copy_user_bytes(root, rsi, rdx, false) else {
                        return ERROR;
                    };
                    let mut status = INIT_STATUS.lock();
                    let count = bytes.len().min(INIT_STATUS_CAP);
                    paging::user_access_begin();
                    status.bytes[..count].copy_from_slice(&bytes[..count]);
                    paging::user_access_end();
                    status.len = count;
                    count as u64
                }
                1 => init_shutdown_requested() as u64,
                2 => {
                    INIT_SHUTDOWN_DONE.store(true, Ordering::Release);
                    0
                }
                _ => ERROR,
            }
        }
        SYS_SIGMASK => signals::set_blocked_mask(rdi) as u64,
        SYS_SIGNAL => signals::set_ignore(rdi as i64, rsi != 0) as u64,
        _ => ERROR,
    },
        || dispatch_linux(number, [rdi, rsi, rdx, r10, r8, r9], frame),
    );
    // A signal, exit_group or sibling fault may have marked this thread for
    // termination while the syscall was executing. Do not return to user mode.
    if let Some(code) = sched::current_kill_code() {
        sched::exit_code(code);
    }
    result
}
