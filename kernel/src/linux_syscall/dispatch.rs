fn write(
    bounds: UserBounds,
    services: &mut impl Services,
    fd: u64,
    address: u64,
    count: u64,
) -> Outcome {
    match services.fd_kind(fd) {
        FdKind::Closed => return error(EBADF),
        FdKind::ConsoleIn => return error(EBADF),
        FdKind::ConsoleOut => {
            if count > MAX_IO_BYTES {
                return error(EINVAL);
            }
            if count == 0 {
                return Outcome::Return(0);
            }
            if !buffer_ok(bounds, services, address, count, false) {
                return error(EFAULT);
            }
            return match services.console_write(address, count) {
                Ok(bytes) => Outcome::Return(bytes as i64),
                Err(errno) => error(errno),
            };
        }
        FdKind::File => {
            let flags = services.fd_flags(fd);
            if flags & O_WRONLY == 0 {
                return error(EBADF);
            }
            if count > MAX_IO_BYTES {
                return error(EINVAL);
            }
            if count == 0 {
                return Outcome::Return(0);
            }
            if !buffer_ok(bounds, services, address, count, false) {
                return error(EFAULT);
            }
            let offset = if flags & O_APPEND != 0 {
                match services.file_size(fd) {
                    Ok(size) => size,
                    Err(errno) => return error(errno),
                }
            } else {
                services.fd_offset(fd)
            };
            let written = match services.file_write(fd, offset, address, count) {
                Ok(bytes) => bytes,
                Err(errno) => return error(errno),
            };
            let next = offset.saturating_add(written);
            if !services.fd_set_offset(fd, next) {
                return error(EBADF);
            }
            Outcome::Return(written as i64)
        }
        FdKind::Socket => {
            if count > MAX_IO_BYTES {
                return error(EINVAL);
            }
            if count == 0 {
                return Outcome::Return(0);
            }
            if !buffer_ok(bounds, services, address, count, false) {
                return error(EFAULT);
            }
            match services.socket_sendto(fd, address, count, 0, None) {
                Ok(written) => Outcome::Return(written as i64),
                Err(errno) => error(errno),
            }
        }
    }
}

/// Dispatch one Linux x86-64 system call. `args` is in register order:
/// `[rdi, rsi, rdx, r10, r8, r9]`.
pub fn dispatch(
    number: u64,
    args: [u64; 6],
    bounds: UserBounds,
    services: &mut impl Services,
) -> Outcome {
    match number {
        SYS_READ => {
            let fd = args[0];
            let address = args[1];
            let count = args[2];
            match services.fd_kind(fd) {
                FdKind::Closed => return error(EBADF),
                FdKind::ConsoleOut => return error(EBADF),
                FdKind::ConsoleIn => {
                    if count > MAX_IO_BYTES {
                        return error(EINVAL);
                    }
                    if count == 0 {
                        return Outcome::Return(0);
                    }
                    if !buffer_ok(bounds, services, address, count, true) {
                        return error(EFAULT);
                    }
                    return match services.console_read(address, count) {
                        Ok(bytes) => Outcome::Return(bytes as i64),
                        Err(errno) => error(errno),
                    };
                }
                FdKind::File => {
                    if services.fd_flags(fd) & O_WRONLY != 0 {
                        return error(EBADF);
                    }
                    if count > MAX_IO_BYTES {
                        return error(EINVAL);
                    }
                    if count == 0 {
                        return Outcome::Return(0);
                    }
                    if !buffer_ok(bounds, services, address, count, true) {
                        return error(EFAULT);
                    }
                    let offset = services.fd_offset(fd);
                    match services.file_read(fd, offset, address, count) {
                        Ok(bytes) => {
                            let next = offset.saturating_add(bytes);
                            if !services.fd_set_offset(fd, next) {
                                return error(EBADF);
                            }
                            Outcome::Return(bytes as i64)
                        }
                        Err(errno) => error(errno),
                    }
                }
                FdKind::Socket => {
                    if count > MAX_IO_BYTES {
                        return error(EINVAL);
                    }
                    if count == 0 {
                        return Outcome::Return(0);
                    }
                    if !buffer_ok(bounds, services, address, count, true) {
                        return error(EFAULT);
                    }
                    match services.socket_recvfrom(fd, address, count, 0) {
                        Ok((bytes, _)) => Outcome::Return(bytes as i64),
                        Err(errno) => error(errno),
                    }
                }
            }
        }
        SYS_WRITE => write(bounds, services, args[0], args[1], args[2]),
        SYS_WRITEV => {
            let [fd, vector, iovcnt, ..] = args;
            if iovcnt > 1024 {
                return error(EINVAL);
            }
            let mut result = write(bounds, services, fd, 0, 0);
            if result != Outcome::Return(0) || iovcnt == 0 {
                return result;
            }
            if !buffer_ok(bounds, services, vector, iovcnt * 16, false) {
                return error(EFAULT);
            }
            let mut written = 0;
            for index in 0..iovcnt {
                let mut iov = [0; 16];
                if !services.read_user_bytes(vector + index * 16, &mut iov) {
                    result = error(EFAULT);
                    break;
                }
                let address = u64::from_le_bytes(iov[..8].try_into().unwrap());
                let count = u64::from_le_bytes(iov[8..].try_into().unwrap());
                let count = count.min(MAX_IO_BYTES - written);
                result = write(bounds, services, fd, address, count);
                let amount = result.value();
                if amount < 0 {
                    break;
                }
                written += amount as u64;
                if amount as u64 != count || written == MAX_IO_BYTES {
                    break;
                }
            }
            if written != 0 { Outcome::Return(written as i64) } else { result }
        }
        SYS_OPEN | SYS_OPENAT => {
            let (dirfd, address, flags, mode) = if number == SYS_OPENAT {
                // dirfd is a signed int, so the high register bits are ignored.
                (args[0] as i32 as i64 as u64, args[1], args[2], args[3])
            } else {
                (AT_FDCWD, args[0], args[1], args[2])
            };
            let Some(flags) = open_flags_allowed(flags) else {
                return error(EINVAL);
            };
            let mut path_buffer = [0u8; PATH_MAX + 1];
            let length = match copy_user_path(bounds, services, address, &mut path_buffer) {
                Ok(length) => length,
                Err(errno) => return error(errno),
            };
            let Ok(path) = core::str::from_utf8(&path_buffer[..length]) else {
                return error(EINVAL);
            };
            let mode = (mode as u32) & 0o777;
            let result = if number == SYS_OPEN {
                services.open_file(path, flags, mode)
            } else {
                services.open_at(dirfd, path, flags, mode)
            };
            match result {
                Ok(fd) => Outcome::Return(fd as i64),
                Err(errno) => error(errno),
            }
        }
        SYS_CLOSE => {
            if services.close_fd(args[0]) {
                Outcome::Return(0)
            } else {
                error(EBADF)
            }
        }
        SYS_FSTAT => {
            let fd = args[0];
            if services.fd_kind(fd) == FdKind::Closed {
                return error(EBADF);
            }
            match services.fstat(fd) {
                Ok(stat) => write_stat(bounds, services, args[1], &stat),
                Err(errno) => error(errno),
            }
        }
        SYS_NEWFSTATAT => {
            let dirfd = args[0] as i32 as i64 as u64;
            let flags = args[3];
            if flags > u32::MAX as u64 || (flags as u32) & !(AT_SYMLINK_NOFOLLOW | AT_EMPTY_PATH) != 0 {
                return error(EINVAL);
            }
            let mut path_buffer = [0u8; PATH_MAX + 1];
            let length = match copy_user_path(bounds, services, args[1], &mut path_buffer) {
                Ok(length) => length,
                Err(errno) => return error(errno),
            };
            let Ok(path) = core::str::from_utf8(&path_buffer[..length]) else {
                return error(EINVAL);
            };
            match services.stat_at(dirfd, path, flags as u32) {
                Ok(stat) => write_stat(bounds, services, args[2], &stat),
                Err(errno) => error(errno),
            }
        }
        SYS_LSEEK => {
            let fd = args[0];
            let offset = args[1] as i64;
            let whence = args[2];
            let base = match services.fd_kind(fd) {
                FdKind::Closed => return error(EBADF),
                FdKind::ConsoleIn | FdKind::ConsoleOut | FdKind::Socket => {
                    return error(ESPIPE)
                }
                FdKind::File => match whence {
                    w if w == SEEK_SET as u64 => 0i128,
                    w if w == SEEK_CUR as u64 => services.fd_offset(fd) as i128,
                    w if w == SEEK_END as u64 => match services.file_size(fd) {
                        Ok(size) => size as i128,
                        Err(errno) => return error(errno),
                    },
                    _ => return error(EINVAL),
                },
            };
            let target = base + offset as i128;
            if target < 0 || target > i64::MAX as i128 {
                return error(EINVAL);
            }
            let target = target as u64;
            if !services.fd_set_offset(fd, target) {
                return error(EBADF);
            }
            Outcome::Return(target as i64)
        }
        SYS_PREAD64 | SYS_PWRITE64 => {
            let fd = args[0];
            let address = args[1];
            let count = args[2];
            let offset = args[3] as i64;
            if services.fd_kind(fd) != FdKind::File {
                return error(EBADF);
            }
            let writing = number == SYS_PWRITE64;
            let flags = services.fd_flags(fd);
            if writing {
                if flags & O_WRONLY == 0 {
                    return error(EBADF);
                }
            } else if flags & O_WRONLY != 0 {
                return error(EBADF);
            }
            if offset < 0 {
                return error(EINVAL);
            }
            if count > MAX_IO_BYTES {
                return error(EINVAL);
            }
            if count == 0 {
                return Outcome::Return(0);
            }
            if !buffer_ok(bounds, services, address, count, !writing) {
                return error(EFAULT);
            }
            let result = if writing {
                services.file_write(fd, offset as u64, address, count)
            } else {
                services.file_read(fd, offset as u64, address, count)
            };
            match result {
                Ok(bytes) => Outcome::Return(bytes as i64),
                Err(errno) => error(errno),
            }
        }
        SYS_MKDIR => {
            let mut path_buffer = [0u8; PATH_MAX + 1];
            let length = match copy_user_path(bounds, services, args[0], &mut path_buffer) {
                Ok(length) => length,
                Err(errno) => return error(errno),
            };
            let Ok(path) = core::str::from_utf8(&path_buffer[..length]) else {
                return error(EINVAL);
            };
            let mode = (args[1] as u32) & 0o777;
            match services.mkdir_path(path, mode) {
                Ok(()) => Outcome::Return(0),
                Err(errno) => error(errno),
            }
        }
        SYS_UNLINK => {
            let mut path_buffer = [0u8; PATH_MAX + 1];
            let length = match copy_user_path(bounds, services, args[0], &mut path_buffer) {
                Ok(length) => length,
                Err(errno) => return error(errno),
            };
            let Ok(path) = core::str::from_utf8(&path_buffer[..length]) else {
                return error(EINVAL);
            };
            match services.unlink_path(path) {
                Ok(()) => Outcome::Return(0),
                Err(errno) => error(errno),
            }
        }
        SYS_GETDENTS64 => {
            let fd = args[0];
            let address = args[1];
            let count = args[2];
            match services.fd_kind(fd) {
                FdKind::Closed => return error(EBADF),
                FdKind::ConsoleIn | FdKind::ConsoleOut | FdKind::Socket => {
                    return error(ENOTDIR)
                }
                FdKind::File => {}
            }
            if count == 0 {
                return error(EINVAL);
            }
            if count > MAX_IO_BYTES {
                return error(EINVAL);
            }
            if !buffer_ok(bounds, services, address, count, true) {
                return error(EFAULT);
            }
            match services.getdents64(fd, address, count) {
                Ok(bytes) => Outcome::Return(bytes as i64),
                Err(errno) => error(errno),
            }
        }
        SYS_MMAP => {
            let address = args[0];
            let length = args[1];
            let prot = args[2];
            let flags = args[3];
            let offset = args[5];
            if prot & !(PROT_READ | PROT_WRITE | PROT_EXEC) != 0
                || (prot & PROT_WRITE != 0 && prot & PROT_EXEC != 0)
            {
                return error(EINVAL);
            }
            if length == 0 {
                return error(EINVAL);
            }
            if offset % PAGE_SIZE != 0 {
                return error(EINVAL);
            }
            const IGNORED: u64 = MAP_GROWSDOWN
                | MAP_DENYWRITE
                | MAP_NORESERVE
                | MAP_POPULATE
                | MAP_STACK;
            let fixed = flags & (MAP_FIXED | MAP_FIXED_NOREPLACE) != 0;
            if fixed && (address == 0 || address % PAGE_SIZE != 0) {
                return error(EINVAL);
            }
            if flags & MAP_ANONYMOUS != 0 {
                if flags & MAP_PRIVATE == 0 {
                    return error(EINVAL);
                }
                if flags & !(MAP_PRIVATE | MAP_ANONYMOUS | MAP_FIXED | MAP_FIXED_NOREPLACE | IGNORED)
                    != 0
                {
                    return error(EINVAL);
                }
                let result = if fixed || address != 0 {
                    services.mmap_at(address, length, prot, fixed)
                } else {
                    services.mmap(length, prot)
                };
                match result {
                    Ok(value) => Outcome::Return(value as i64),
                    Err(errno) => error(errno),
                }
            } else {
                let private = flags & MAP_PRIVATE != 0;
                let shared = flags & MAP_SHARED != 0;
                if private == shared
                    || flags
                        & !(MAP_PRIVATE | MAP_SHARED | MAP_FIXED | MAP_FIXED_NOREPLACE | IGNORED)
                        != 0
                {
                    return error(EINVAL);
                }
                let fd = args[4];
                match services.fd_kind(fd) {
                    FdKind::File => {}
                    FdKind::Closed if fd < MAX_FDS as u64 => return error(EBADF),
                    _ => return error(EINVAL),
                }
                let result = if fixed || address != 0 {
                    services.mmap_file_at(fd, address, length, prot, shared, offset, fixed)
                } else {
                    services.mmap_file(fd, length, prot, shared, offset)
                };
                match result {
                    Ok(value) => Outcome::Return(value as i64),
                    Err(errno) => error(errno),
                }
            }
        }
        SYS_MUNMAP => {
            let address = args[0];
            let length = args[1];
            if address % PAGE_SIZE != 0 || length == 0 {
                return error(EINVAL);
            }
            let Some(size) = length
                .checked_add(PAGE_SIZE - 1)
                .map(|value| value & !(PAGE_SIZE - 1))
            else {
                return error(EINVAL);
            };
            if address.checked_add(size).is_none() {
                return error(EINVAL);
            }
            match services.munmap(address, length) {
                Ok(()) => Outcome::Return(0),
                Err(errno) => error(errno),
            }
        }
        SYS_MPROTECT => {
            let address = args[0];
            let length = args[1];
            let prot = args[2];
            if address % PAGE_SIZE != 0
                || prot & !(PROT_READ | PROT_WRITE | PROT_EXEC) != 0
                || (prot & PROT_WRITE != 0 && prot & PROT_EXEC != 0)
            {
                return error(EINVAL);
            }
            match services.mprotect(address, length, prot) {
                Ok(()) => Outcome::Return(0),
                Err(errno) => error(errno),
            }
        }
        SYS_MSYNC => Outcome::Return(0),
        SYS_MADVISE => Outcome::Return(0),
        SYS_RT_SIGACTION => {
            let signal = args[0];
            if signal == 0 || signal > 64 {
                return error(EINVAL);
            }
            let oldact = args[2];
            if oldact != 0 {
                if !buffer_ok(bounds, services, oldact, 32, true) {
                    return error(EFAULT);
                }
                if !services.write_user_bytes(oldact, &[0u8; 32]) {
                    return error(EFAULT);
                }
            }
            Outcome::Return(0)
        }
        SYS_RT_SIGPROCMASK => {
            let oldset = args[2];
            if oldset != 0 {
                if !buffer_ok(bounds, services, oldset, 8, true) {
                    return error(EFAULT);
                }
                if !services.write_user_bytes(oldset, &[0u8; 8]) {
                    return error(EFAULT);
                }
            }
            Outcome::Return(0)
        }
        SYS_SIGALTSTACK => {
            let old = args[1];
            if old != 0 {
                if !buffer_ok(bounds, services, old, 24, true) {
                    return error(EFAULT);
                }
                let mut buffer = [0u8; 24];
                buffer[8..12].copy_from_slice(&2u32.to_le_bytes()); // SS_DISABLE
                if !services.write_user_bytes(old, &buffer) {
                    return error(EFAULT);
                }
            }
            Outcome::Return(0)
        }
        SYS_ARCH_PRCTL => match services.arch_prctl(args[0], args[1]) {
            Ok(value) => Outcome::Return(value as i64),
            Err(errno) => error(errno),
        },
        SYS_NANOSLEEP => {
            let request = match copy_user_timespec(bounds, services, args[0]) {
                Ok(timespec) => timespec,
                Err(errno) => return error(errno),
            };
            if request.seconds < 0
                || request.nanoseconds < 0
                || request.nanoseconds >= 1_000_000_000
            {
                return error(EINVAL);
            }
            // args[1] (remaining time) is only written after an interruption;
            // this sleep completes, so it is not touched.
            match services.nanosleep(request.seconds as u64, request.nanoseconds as u64) {
                Ok(()) => Outcome::Return(0),
                Err(errno) => error(errno),
            }
        }
        SYS_CLOCK_GETTIME => {
            let clock = args[0];
            // REALTIME/MONOTONIC plus the coarse, raw and boottime variants;
            // the kernel maps them onto its two clocks.
            if !matches!(clock, 0 | 1 | 4 | 5 | 6 | 7) {
                return error(EINVAL);
            }
            if !buffer_ok(bounds, services, args[1], TIMESPEC_SIZE as u64, true) {
                return error(EFAULT);
            }
            match services.clock_gettime(clock as u8) {
                Ok(timespec) => {
                    if timespec.nanoseconds < 0 || timespec.nanoseconds >= 1_000_000_000 {
                        return error(EIO);
                    }
                    let bytes = timespec.to_bytes();
                    if !services.write_user_bytes(args[1], &bytes) {
                        return error(EFAULT);
                    }
                    Outcome::Return(0)
                }
                Err(errno) => error(errno),
            }
        }
        SYS_IOCTL => {
            let fd = args[0];
            let request = args[1];
            let argument = args[2];
            match services.fd_kind(fd) {
                FdKind::Closed => return error(EBADF),
                FdKind::Socket => return error(ENOTTY),
                FdKind::File => return error(ENOTTY),
                FdKind::ConsoleIn | FdKind::ConsoleOut => {}
            }
            match request {
                TCGETS => {
                    let termios = match services.termios() {
                        Ok(termios) => termios,
                        Err(errno) => return error(errno),
                    };
                    if !buffer_ok(bounds, services, argument, TERMIOS_SIZE as u64, true) {
                        return error(EFAULT);
                    }
                    let bytes = termios.encode();
                    if !services.write_user_bytes(argument, &bytes) {
                        return error(EFAULT);
                    }
                    Outcome::Return(0)
                }
                TCSETS | TCSETSW | TCSETSF => {
                    if !buffer_ok(bounds, services, argument, TERMIOS_SIZE as u64, false) {
                        return error(EFAULT);
                    }
                    let mut bytes = [0u8; TERMIOS_SIZE];
                    if !services.read_user_bytes(argument, &mut bytes) {
                        return error(EFAULT);
                    }
                    match services.set_termios(Termios::decode(&bytes)) {
                        Ok(()) => Outcome::Return(0),
                        Err(errno) => error(errno),
                    }
                }
                _ => error(ENOTTY),
            }
        }
        SYS_EXECVE => {
            let mut path_buffer = [0u8; PATH_MAX + 1];
            let length = match copy_user_path(bounds, services, args[0], &mut path_buffer) {
                Ok(length) => length,
                Err(errno) => return error(errno),
            };
            let Ok(path) = core::str::from_utf8(&path_buffer[..length]) else {
                return error(EINVAL);
            };
            let mut arg_buffers = [[0u8; MAX_EXEC_ARG_BYTES]; MAX_EXEC_ARGS];
            let mut arg_lengths = [0usize; MAX_EXEC_ARGS];
            let mut env_buffers = [[0u8; MAX_EXEC_ARG_BYTES]; MAX_EXEC_ARGS];
            let mut env_lengths = [0usize; MAX_EXEC_ARGS];
            let argc = match copy_user_string_table(
                bounds,
                services,
                args[1],
                &mut arg_buffers,
                &mut arg_lengths,
            ) {
                Ok(count) => count,
                Err(errno) => return error(errno),
            };
            let envc = match copy_user_string_table(
                bounds,
                services,
                args[2],
                &mut env_buffers,
                &mut env_lengths,
            ) {
                Ok(count) => count,
                Err(errno) => return error(errno),
            };
            let mut argv: [&[u8]; MAX_EXEC_ARGS] = [&[]; MAX_EXEC_ARGS];
            let mut envp: [&[u8]; MAX_EXEC_ARGS] = [&[]; MAX_EXEC_ARGS];
            for index in 0..argc {
                argv[index] = &arg_buffers[index][..arg_lengths[index]];
            }
            for index in 0..envc {
                envp[index] = &env_buffers[index][..env_lengths[index]];
            }
            match services.execve(path, &argv[..argc], &envp[..envc]) {
                Ok(image) => {
                    let _ = services.close_cloexec_fds();
                    Outcome::Exec(image)
                }
                Err(errno) => error(errno),
            }
        }
        SYS_SOCKET => {
            let domain = args[0];
            let kind = args[1];
            let protocol = args[2];
            if domain != AF_INET as u64 || kind > u32::MAX as u64 {
                return error(EAFNOSUPPORT);
            }
            let kind = kind as u32;
            // AF_UNIX, AF_INET6 and SOCK_DGRAM are explicitly unsupported.
            if kind & 0xFF != SOCK_STREAM {
                return error(EAFNOSUPPORT);
            }
            if kind & !(SOCK_STREAM | SOCK_NONBLOCK | SOCK_CLOEXEC) != 0 {
                return error(EINVAL);
            }
            if protocol != 0 && protocol != IPPROTO_TCP as u64 {
                return error(EPROTONOSUPPORT);
            }
            let nonblocking = kind & SOCK_NONBLOCK != 0;
            let cloexec = kind & SOCK_CLOEXEC != 0;
            match services.socket(nonblocking, cloexec) {
                Ok(fd) => Outcome::Return(fd as i64),
                Err(errno) => error(errno),
            }
        }
        SYS_BIND => {
            let fd = args[0];
            if services.fd_kind(fd) != FdKind::Socket {
                return error(if services.fd_kind(fd) == FdKind::Closed { EBADF } else { ENOTSOCK });
            }
            let address = match copy_user_sockaddr(bounds, services, args[1], args[2]) {
                Ok(address) => address,
                Err(errno) => return error(errno),
            };
            match services.socket_bind(fd, address.address, address.port) {
                Ok(()) => Outcome::Return(0),
                Err(errno) => error(errno),
            }
        }
        SYS_LISTEN => {
            let fd = args[0];
            if services.fd_kind(fd) != FdKind::Socket {
                return error(if services.fd_kind(fd) == FdKind::Closed { EBADF } else { ENOTSOCK });
            }
            match services.socket_listen(fd, args[1] as u32) {
                Ok(()) => Outcome::Return(0),
                Err(errno) => error(errno),
            }
        }
        SYS_CONNECT => {
            let fd = args[0];
            if services.fd_kind(fd) != FdKind::Socket {
                return error(if services.fd_kind(fd) == FdKind::Closed { EBADF } else { ENOTSOCK });
            }
            let address = match copy_user_sockaddr(bounds, services, args[1], args[2]) {
                Ok(address) => address,
                Err(errno) => return error(errno),
            };
            match services.socket_connect(fd, address.address, address.port) {
                Ok(()) => Outcome::Return(0),
                Err(errno) => error(errno),
            }
        }
        SYS_ACCEPT => {
            let fd = args[0];
            if services.fd_kind(fd) != FdKind::Socket {
                return error(if services.fd_kind(fd) == FdKind::Closed { EBADF } else { ENOTSOCK });
            }
            let result = match services.socket_accept(fd) {
                Ok(result) => result,
                Err(errno) => return error(errno),
            };
            let (new_fd, peer) = result;
            if args[1] != 0 {
                if let Some(peer) = peer {
                    let raw = peer.encode();
                    if !buffer_ok(bounds, services, args[1], SOCKADDR_IN_SIZE as u64, true) {
                        return error(EFAULT);
                    }
                    if !services.write_user_bytes(args[1], &raw) {
                        return error(EFAULT);
                    }
                }
            }
            if args[2] != 0 {
                if !buffer_ok(bounds, services, args[2], 4, true) {
                    return error(EFAULT);
                }
                if !services.write_user_bytes(args[2], &(SOCKADDR_IN_SIZE as u32).to_le_bytes()) {
                    return error(EFAULT);
                }
            }
            Outcome::Return(new_fd as i64)
        }
        SYS_SENDTO => {
            let fd = args[0];
            let address = args[1];
            let count = args[2];
            let flags = args[3];
            if services.fd_kind(fd) != FdKind::Socket {
                return error(if services.fd_kind(fd) == FdKind::Closed { EBADF } else { ENOTSOCK });
            }
            if flags != 0 {
                return error(EINVAL);
            }
            if count > MAX_IO_BYTES {
                return error(EINVAL);
            }
            if count > 0 && !buffer_ok(bounds, services, address, count, false) {
                return error(EFAULT);
            }
            let destination = if args[4] != 0 {
                match copy_user_sockaddr(bounds, services, args[4], args[5]) {
                    Ok(address) => Some(address),
                    Err(errno) => return error(errno),
                }
            } else {
                None
            };
            match services.socket_sendto(fd, address, count, flags as u32, destination) {
                Ok(bytes) => Outcome::Return(bytes as i64),
                Err(errno) => error(errno),
            }
        }
        SYS_RECVFROM => {
            let fd = args[0];
            let address = args[1];
            let count = args[2];
            let flags = args[3];
            if services.fd_kind(fd) != FdKind::Socket {
                return error(if services.fd_kind(fd) == FdKind::Closed { EBADF } else { ENOTSOCK });
            }
            if flags != 0 {
                return error(EINVAL);
            }
            if count > MAX_IO_BYTES {
                return error(EINVAL);
            }
            if count > 0 && !buffer_ok(bounds, services, address, count, true) {
                return error(EFAULT);
            }
            let (bytes, source) = match services.socket_recvfrom(fd, address, count, flags as u32) {
                Ok(result) => result,
                Err(errno) => return error(errno),
            };
            if args[4] != 0 {
                if let Some(source) = source {
                    let raw = source.encode();
                    if !buffer_ok(bounds, services, args[4], SOCKADDR_IN_SIZE as u64, true) {
                        return error(EFAULT);
                    }
                    if !services.write_user_bytes(args[4], &raw) {
                        return error(EFAULT);
                    }
                }
            }
            if args[5] != 0 {
                if !buffer_ok(bounds, services, args[5], 4, true) {
                    return error(EFAULT);
                }
                if !services.write_user_bytes(args[5], &(SOCKADDR_IN_SIZE as u32).to_le_bytes()) {
                    return error(EFAULT);
                }
            }
            Outcome::Return(bytes as i64)
        }
        SYS_BRK => Outcome::Return(services.brk(args[0]) as i64),
        SYS_GETPID => Outcome::Return(services.getpid() as i64),
        SYS_GETTID => Outcome::Return(services.gettid() as i64),
        SYS_SCHED_YIELD => match services.yield_thread() {
            Ok(()) => Outcome::Return(0),
            Err(errno) => error(errno),
        },
        SYS_CLONE => {
            let flags = args[0];
            let child_stack = args[1];
            let parent_tid = args[2];
            let child_tid = args[3];
            if flags & CLONE_THREAD_REQUIRED != CLONE_THREAD_REQUIRED
                || flags & !CLONE_ALLOWED != 0
            {
                return error(EINVAL);
            }
            if child_stack == 0 || child_stack & 15 != 0 {
                return error(EINVAL);
            }
            if flags & CLONE_PARENT_SETTID != 0
                && !buffer_ok(bounds, services, parent_tid, 4, true)
            {
                return error(EFAULT);
            }
            if flags & (CLONE_CHILD_SETTID | CLONE_CHILD_CLEARTID) != 0
                && child_tid != 0
                && !buffer_ok(bounds, services, child_tid, 4, true)
            {
                return error(EFAULT);
            }
            let tid = match services.clone_thread(flags, child_stack, parent_tid, child_tid, args[4]) {
                Ok(tid) => tid,
                Err(errno) => return error(errno),
            };
            if flags & CLONE_PARENT_SETTID != 0 {
                let bytes = (tid as u32).to_le_bytes();
                if !services.write_user_bytes(parent_tid, &bytes) {
                    return error(EFAULT);
                }
            }
            Outcome::Return(tid as i64)
        }
        SYS_CLONE3 => error(ENOSYS),
        SYS_TGKILL => {
            let signal = args[2];
            if signal > 64 {
                return error(EINVAL);
            }
            match services.tgkill(args[0], args[1], signal) {
                Ok(()) => Outcome::Return(0),
                Err(errno) => error(errno),
            }
        }
        SYS_FUTEX => {
            let address = args[0];
            let operation = args[1];
            let value = args[2];
            if address % 4 != 0 {
                return error(EINVAL);
            }
            let op = operation & !(FUTEX_PRIVATE_FLAG | FUTEX_CLOCK_REALTIME);
            if op == FUTEX_WAIT || op == FUTEX_WAIT_BITSET {
                if !buffer_ok(bounds, services, address, 4, false) {
                    return error(EFAULT);
                }
                match services.futex_wait(address, value, args[3]) {
                    Ok(()) => Outcome::Return(0),
                    Err(errno) => error(errno),
                }
            } else if op == FUTEX_WAKE || op == FUTEX_WAKE_BITSET {
                match services.futex_wake(address, value) {
                    Ok(count) => Outcome::Return(count as i64),
                    Err(errno) => error(errno),
                }
            } else {
                error(ENOSYS)
            }
        }
        SYS_ACCESS => {
            let mut path_buffer = [0u8; PATH_MAX + 1];
            let length = match copy_user_path(bounds, services, args[0], &mut path_buffer) {
                Ok(length) => length,
                Err(errno) => return error(errno),
            };
            let Ok(path) = core::str::from_utf8(&path_buffer[..length]) else {
                return error(EINVAL);
            };
            if args[1] & 2 != 0 {
                return error(EACCES);
            }
            match services.stat_at(AT_FDCWD, path, 0) {
                Ok(_) => Outcome::Return(0),
                Err(errno) => error(errno),
            }
        }
        SYS_READAHEAD => Outcome::Return(0),
        SYS_SET_TID_ADDRESS => Outcome::Return(services.gettid() as i64),
        SYS_SET_ROBUST_LIST => Outcome::Return(0),
        SYS_RSEQ => error(ENOSYS),
        SYS_READLINK => {
            let mut path_buffer = [0u8; PATH_MAX + 1];
            let length = match copy_user_path(bounds, services, args[0], &mut path_buffer) {
                Ok(length) => length,
                Err(errno) => return error(errno),
            };
            let Ok(path) = core::str::from_utf8(&path_buffer[..length]) else {
                return error(EINVAL);
            };
            let count = args[2].min(PATH_MAX as u64);
            if count == 0 || !buffer_ok(bounds, services, args[1], count, true) {
                return error(EFAULT);
            }
            let mut buffer = [0u8; PATH_MAX + 1];
            match services.read_link(path, &mut buffer[..count as usize]) {
                Ok(amount) => {
                    if amount > count as usize
                        || !services.write_user_bytes(args[1], &buffer[..amount])
                    {
                        return error(EFAULT);
                    }
                    Outcome::Return(amount as i64)
                }
                Err(errno) => error(errno),
            }
        }
        SYS_GETRANDOM => {
            let address = args[0];
            let count = args[1];
            if args[2] & !3 != 0 {
                return error(EINVAL);
            }
            if count == 0 {
                return Outcome::Return(0);
            }
            if !buffer_ok(bounds, services, address, count, true) {
                return error(EFAULT);
            }
            let mut written = 0u64;
            while written < count {
                let chunk = (count - written).min(PATH_MAX as u64) as usize;
                let mut buffer = [0u8; PATH_MAX];
                match services.get_random(&mut buffer[..chunk]) {
                    Ok(()) => {
                        if !services.write_user_bytes(address + written, &buffer[..chunk]) {
                            return error(EFAULT);
                        }
                    }
                    Err(errno) => return error(errno),
                }
                written += chunk as u64;
            }
            Outcome::Return(count as i64)
        }
        SYS_PRCTL => {
            match args[0] {
                16 => {
                    let mut name = [0u8; 17];
                    name[..8].copy_from_slice(b"firefox\0");
                    if args[1] != 0 && !services.write_user_bytes(args[1], &name[..16]) {
                        return error(EFAULT);
                    }
                }
                _ => {}
            }
            Outcome::Return(0)
        }
        SYS_PRLIMIT64 => {
            let old_limit = args[3];
            if old_limit != 0 {
                if !buffer_ok(bounds, services, old_limit, 16, true) {
                    return error(EFAULT);
                }
                let limit = match args[1] {
                    3 => 8 * 1024 * 1024u64, // RLIMIT_STACK
                    7 => 1024,               // RLIMIT_NOFILE
                    _ => u64::MAX,
                };
                let mut bytes = [0u8; 16];
                bytes[..8].copy_from_slice(&limit.to_le_bytes());
                bytes[8..16].copy_from_slice(&limit.to_le_bytes());
                if !services.write_user_bytes(old_limit, &bytes) {
                    return error(EFAULT);
                }
            }
            Outcome::Return(0)
        }
        SYS_EXIT | SYS_EXIT_GROUP => Outcome::Exit(args[0] as i32),
        _ => {
            services.unknown_syscall(number);
            error(ENOSYS)
        }
    }
}
