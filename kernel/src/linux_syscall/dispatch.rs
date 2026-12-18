/// Serialize a `Stat` into the 256-byte Linux x86-64 `struct statx` layout.
fn write_statx(
    bounds: UserBounds,
    services: &mut impl Services,
    address: u64,
    stat: &Stat,
) -> Outcome {
    if !buffer_ok(bounds, services, address, STATX_SIZE as u64, true) {
        return error(EFAULT);
    }
    let mut out = [0u8; STATX_SIZE];
    let put_u16 = |out: &mut [u8; STATX_SIZE], offset: usize, value: u16| {
        out[offset..offset + 2].copy_from_slice(&value.to_le_bytes());
    };
    let put_u32 = |out: &mut [u8; STATX_SIZE], offset: usize, value: u32| {
        out[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
    };
    let put_i64 = |out: &mut [u8; STATX_SIZE], offset: usize, value: i64| {
        out[offset..offset + 8].copy_from_slice(&value.to_le_bytes());
    };
    put_u32(&mut out, 0, STATX_BASIC_STATS);
    put_u32(&mut out, 4, stat.blksize as u32);
    put_u32(&mut out, 16, stat.nlink as u32);
    put_u32(&mut out, 20, stat.uid);
    put_u32(&mut out, 24, stat.gid);
    put_u16(&mut out, 28, stat.mode as u16);
    put_i64(&mut out, 32, stat.ino as i64);
    put_i64(&mut out, 40, stat.size);
    put_i64(&mut out, 48, stat.blocks);
    put_i64(&mut out, 64, stat.atime_sec);
    put_u32(&mut out, 72, stat.atime_nsec as u32);
    put_i64(&mut out, 96, stat.ctime_sec);
    put_u32(&mut out, 104, stat.ctime_nsec as u32);
    put_i64(&mut out, 112, stat.mtime_sec);
    put_u32(&mut out, 120, stat.mtime_nsec as u32);
    put_u32(&mut out, 128, (stat.rdev >> 8) as u32);
    put_u32(&mut out, 132, (stat.rdev & 0xff) as u32);
    put_u32(&mut out, 136, (stat.dev >> 8) as u32);
    put_u32(&mut out, 140, (stat.dev & 0xff) as u32);
    put_i64(&mut out, 144, 1);
    if !services.write_user_bytes(address, &out) {
        return error(EFAULT);
    }
    Outcome::Return(0)
}

fn write_i32_pair(
    bounds: UserBounds,
    services: &mut impl Services,
    address: u64,
    first: i32,
    second: i32,
) -> bool {
    if !buffer_ok(bounds, services, address, 8, true) {
        return false;
    }
    let mut raw = [0u8; 8];
    raw[0..4].copy_from_slice(&first.to_le_bytes());
    raw[4..8].copy_from_slice(&second.to_le_bytes());
    services.write_user_bytes(address, &raw)
}

const MSGHDR_SIZE: u64 = 56;
const MSG_TRUNC: i32 = 0x20;
const MSG_CTRUNC: i32 = 8;
const MSG_DONTWAIT: u64 = 0x40;
const MSG_NOSIGNAL: u64 = 0x4000;
const MSG_CMSG_CLOEXEC: u64 = 0x4000_0000;
const SCM_RIGHTS_VALUE: i32 = 1;
const SOL_SOCKET_VALUE: i32 = 1;

fn read_u64_at(bytes: &[u8], offset: usize) -> u64 {
    u64::from_le_bytes(bytes[offset..offset + 8].try_into().unwrap())
}

fn read_i32_at(bytes: &[u8], offset: usize) -> i32 {
    i32::from_le_bytes(bytes[offset..offset + 4].try_into().unwrap())
}

/// Read the iovec array from a msghdr and collect (address, length) pairs.
fn read_msg_iovs(
    bounds: UserBounds,
    services: &mut impl Services,
    pointer: u64,
    count: u64,
) -> Result<alloc::vec::Vec<(u64, u64)>, i64> {
    if count > 1024 {
        return Err(EINVAL);
    }
    let mut iovecs = alloc::vec::Vec::with_capacity(count as usize);
    if count == 0 {
        return Ok(iovecs);
    }
    if pointer == 0 || !buffer_ok(bounds, services, pointer, count * 16, false) {
        return Err(EFAULT);
    }
    for index in 0..count {
        let mut raw = [0u8; 16];
        if !services.read_user_bytes(pointer + index * 16, &mut raw) {
            return Err(EFAULT);
        }
        iovecs.push((read_u64_at(&raw, 0), read_u64_at(&raw, 8)));
    }
    Ok(iovecs)
}

/// One poll pass over the user pollfd array. Writes revents back for every
/// entry and returns how many descriptors are ready.
fn poll_scan(
    bounds: UserBounds,
    services: &mut impl Services,
    fds: u64,
    nfds: u64,
) -> Result<u64, i64> {
    let mut ready = 0u64;
    for index in 0..nfds {
        let entry = fds + index * POLLFD_SIZE as u64;
        let mut raw = [0u8; POLLFD_SIZE];
        if !services.read_user_bytes(entry, &mut raw) {
            return Err(EFAULT);
        }
        let fd = i32::from_le_bytes([raw[0], raw[1], raw[2], raw[3]]);
        let events = i16::from_le_bytes([raw[4], raw[5]]);
        let revents = if fd < 0 {
            0
        } else {
            let available = services.poll_ready(fd, events) as i16;
            available & (events | POLLERR | POLLHUP | POLLNVAL | POLLRDHUP)
        };
        raw[6..8].copy_from_slice(&revents.to_le_bytes());
        if !services.write_user_bytes(entry, &raw[6..8]) {
            return Err(EFAULT);
        }
        if revents != 0 {
            ready += 1;
        }
    }
    Ok(ready)
}

fn poll_wait(
    bounds: UserBounds,
    services: &mut impl Services,
    fds: u64,
    nfds: u64,
    timeout_ms: i64,
) -> Outcome {
    if nfds > 1024 {
        return error(EINVAL);
    }
    if nfds > 0 && !buffer_ok(bounds, services, fds, nfds * POLLFD_SIZE as u64, true) {
        return error(EFAULT);
    }
    let mut remaining = timeout_ms;
    loop {
        match poll_scan(bounds, services, fds, nfds) {
            Ok(ready) if ready > 0 => return Outcome::Return(ready as i64),
            Ok(_) => {}
            Err(errno) => return error(errno),
        }
        if timeout_ms == 0 {
            return Outcome::Return(0);
        }
        if remaining > 0 && remaining <= 1 {
            return Outcome::Return(0);
        }
        if let Err(errno) = services.nanosleep(0, 1_000_000) {
            return error(errno);
        }
        if remaining > 0 {
            remaining -= 1;
        }
    }
}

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
            if !writable_flags(flags) {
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
        FdKind::Null => {
            if count > MAX_IO_BYTES {
                return error(EINVAL);
            }
            if count > 0 && !buffer_ok(bounds, services, address, count, false) {
                return error(EFAULT);
            }
            Outcome::Return(count as i64)
        }
        FdKind::UnixSocket => {
            if count > crate::linux_ipc::SOCKET_CAPACITY as u64 {
                return error(EINVAL);
            }
            if count == 0 {
                return Outcome::Return(0);
            }
            if !buffer_ok(bounds, services, address, count, false) {
                return error(EFAULT);
            }
            match services.unix_write(fd, address, count) {
                Ok(bytes) => Outcome::Return(bytes as i64),
                Err(errno) => error(errno),
            }
        }
        FdKind::PipeWrite => {
            if count > MAX_IO_BYTES {
                return error(EINVAL);
            }
            if count == 0 {
                return Outcome::Return(0);
            }
            if !buffer_ok(bounds, services, address, count, false) {
                return error(EFAULT);
            }
            match services.pipe_write(fd, address, count) {
                Ok(bytes) => Outcome::Return(bytes as i64),
                Err(errno) => error(errno),
            }
        }
        FdKind::EventFd => {
            if count != 8 {
                return error(EINVAL);
            }
            if !buffer_ok(bounds, services, address, 8, false) {
                return error(EFAULT);
            }
            let mut raw = [0u8; 8];
            if !services.read_user_bytes(address, &mut raw) {
                return error(EFAULT);
            }
            let value = u64::from_le_bytes(raw);
            match services.eventfd_write(fd, value) {
                Ok(bytes) => Outcome::Return(bytes as i64),
                Err(errno) => error(errno),
            }
        }
        FdKind::Random | FdKind::PipeRead | FdKind::Epoll | FdKind::TimerFd
        | FdKind::SignalFd | FdKind::MemFd | FdKind::UnixSocket => error(EBADF),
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
                FdKind::Null => return Outcome::Return(0),
                FdKind::Random => {
                    if count > MAX_IO_BYTES {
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
                        if services.get_random(&mut buffer[..chunk]).is_err()
                            || !services.write_user_bytes(address + written, &buffer[..chunk])
                        {
                            return error(EFAULT);
                        }
                        written += chunk as u64;
                    }
                    return Outcome::Return(count as i64);
                }
                FdKind::PipeRead => {
                    if count > MAX_IO_BYTES {
                        return error(EINVAL);
                    }
                    if count == 0 {
                        return Outcome::Return(0);
                    }
                    if !buffer_ok(bounds, services, address, count, true) {
                        return error(EFAULT);
                    }
                    return match services.pipe_read(fd, address, count) {
                        Ok(bytes) => Outcome::Return(bytes as i64),
                        Err(errno) => error(errno),
                    };
                }
                FdKind::EventFd => {
                    if count < 8 {
                        return error(EINVAL);
                    }
                    if !buffer_ok(bounds, services, address, 8, true) {
                        return error(EFAULT);
                    }
                    return match services.eventfd_read(fd, address, count) {
                        Ok(bytes) => Outcome::Return(bytes as i64),
                        Err(errno) => error(errno),
                    };
                }
                FdKind::Epoll | FdKind::TimerFd | FdKind::SignalFd | FdKind::MemFd
                | FdKind::PipeWrite => return error(EINVAL),
                FdKind::UnixSocket => {
                    if count > crate::linux_ipc::SOCKET_CAPACITY as u64 {
                        return error(EINVAL);
                    }
                    if count == 0 {
                        return Outcome::Return(0);
                    }
                    if !buffer_ok(bounds, services, address, count, true) {
                        return error(EFAULT);
                    }
                    match services.unix_read(fd, address, count) {
                        Ok(bytes) => Outcome::Return(bytes as i64),
                        Err(errno) => error(errno),
                    }
                }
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
                    if !readable_flags(services.fd_flags(fd)) {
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
                FdKind::File => match whence {
                    w if w == SEEK_SET as u64 => 0i128,
                    w if w == SEEK_CUR as u64 => services.fd_offset(fd) as i128,
                    w if w == SEEK_END as u64 => match services.file_size(fd) {
                        Ok(size) => size as i128,
                        Err(errno) => return error(errno),
                    },
                    _ => return error(EINVAL),
                },
                _ => return error(ESPIPE),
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
        SYS_CHMOD | SYS_CHOWN => {
            let mut path_buffer = [0u8; PATH_MAX + 1];
            if copy_user_path(bounds, services, args[0], &mut path_buffer).is_err() {
                return error(EFAULT);
            }
            Outcome::Return(0)
        }
        SYS_FCHMOD | SYS_FCHOWN => {
            if services.fd_kind(args[0]) == FdKind::Closed {
                return error(EBADF);
            }
            Outcome::Return(0)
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
                if !writable_flags(flags) {
                    return error(EBADF);
                }
            } else if !readable_flags(flags) {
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
        SYS_LINK => {
            let mut path_buffer = [0u8; PATH_MAX + 1];
            if copy_user_path(bounds, services, args[0], &mut path_buffer).is_err()
                || copy_user_path(bounds, services, args[1], &mut path_buffer).is_err()
            {
                return error(EFAULT);
            }
            error(EPERM)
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
                FdKind::File => {}
                _ => return error(ENOTDIR),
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
            if prot & !(PROT_READ | PROT_WRITE | PROT_EXEC) != 0 {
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
                FdKind::ConsoleIn | FdKind::ConsoleOut => {}
                _ => return error(ENOTTY),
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
        SYS_WAIT4 => {
            let status_ptr = args[1];
            if status_ptr != 0 && !buffer_ok(bounds, services, status_ptr, 4, true) {
                return error(EFAULT);
            }
            let child = args[0] as i64;
            match services.wait_child(child, args[2]) {
                Ok((pid, status)) => {
                    if status_ptr != 0
                        && !services.write_user_bytes(status_ptr, &status.to_le_bytes())
                    {
                        return error(EFAULT);
                    }
                    Outcome::Return(pid as i64)
                }
                Err(errno) => error(errno),
            }
        }
        SYS_WAITID => {
            let idtype = args[0];
            let id = args[1];
            let infop = args[2];
            let options = args[3];
            if infop != 0 && !buffer_ok(bounds, services, infop, 128, true) {
                return error(EFAULT);
            }
            match services.waitid_child(idtype, id, options) {
                Ok((pid, status)) => {
                    if infop != 0 {
                        let mut info = [0u8; 128];
                        if pid != 0 {
                            let signal = status & 0x7f;
                            let exited = signal == 0;
                            let si_code: i32 = if exited { 1 } else { 2 };
                            let si_status: i32 = if exited {
                                ((status >> 8) & 0xff) as i32
                            } else {
                                signal as i32
                            };
                            info[0..4].copy_from_slice(&17i32.to_le_bytes());
                            info[8..12].copy_from_slice(&si_code.to_le_bytes());
                            info[16..20].copy_from_slice(&(pid as i32).to_le_bytes());
                            info[24..28].copy_from_slice(&si_status.to_le_bytes());
                        }
                        if !services.write_user_bytes(infop, &info) {
                            return error(EFAULT);
                        }
                    }
                    Outcome::Return(0)
                }
                Err(errno) => error(errno),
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
            let mut arg_buffers: alloc::vec::Vec<alloc::vec::Vec<u8>> = alloc::vec::Vec::new();
            let mut env_buffers: alloc::vec::Vec<alloc::vec::Vec<u8>> = alloc::vec::Vec::new();
            let argc = match copy_user_string_table(
                bounds,
                services,
                args[1],
                &mut arg_buffers,
            ) {
                Ok(count) => count,
                Err(errno) => return error(errno),
            };
            let envc = match copy_user_string_table(
                bounds,
                services,
                args[2],
                &mut env_buffers,
            ) {
                Ok(count) => count,
                Err(errno) => return error(errno),
            };
            let mut argv: alloc::vec::Vec<&[u8]> = alloc::vec::Vec::new();
            for buffer in arg_buffers.iter().take(argc) {
                argv.push(buffer.as_slice());
            }
            let mut envp: alloc::vec::Vec<&[u8]> = alloc::vec::Vec::new();
            for buffer in env_buffers.iter().take(envc) {
                envp.push(buffer.as_slice());
            }
            match services.execve(path, &argv, &envp) {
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
        SYS_SENDMSG => {
            let fd = args[0];
            let msg = args[1];
            let flags = args[2];
            let kind = services.fd_kind(fd);
            if kind == FdKind::Closed {
                return error(EBADF);
            }
            if kind != FdKind::UnixSocket {
                return error(ENOTSOCK);
            }
            if flags & !(MSG_DONTWAIT | MSG_NOSIGNAL) != 0 {
                return error(EINVAL);
            }
            if msg == 0 || !buffer_ok(bounds, services, msg, MSGHDR_SIZE, false) {
                return error(EFAULT);
            }
            let mut header = [0u8; 56];
            if !services.read_user_bytes(msg, &mut header) {
                return error(EFAULT);
            }
            let iov_pointer = read_u64_at(&header, 16);
            let iov_count = read_u64_at(&header, 24);
            let control_pointer = read_u64_at(&header, 32);
            let control_length = read_u64_at(&header, 40);
            let iovecs = match read_msg_iovs(bounds, services, iov_pointer, iov_count) {
                Ok(iovecs) => iovecs,
                Err(errno) => return error(errno),
            };
            let mut total = 0u64;
            for &(_address, length) in &iovecs {
                total = match total.checked_add(length) {
                    Some(value) => value,
                    None => return error(EINVAL),
                };
            }
            if total > crate::linux_ipc::SOCKET_CAPACITY as u64 {
                return error(EMSGSIZE);
            }
            let mut data = alloc::vec![0u8; total as usize];
            let mut copied = 0usize;
            for &(address, length) in &iovecs {
                let count = length as usize;
                if count == 0 {
                    continue;
                }
                if !buffer_ok(bounds, services, address, length, false) {
                    return error(EFAULT);
                }
                if !services.read_user_bytes(address, &mut data[copied..copied + count]) {
                    return error(EFAULT);
                }
                copied += count;
            }
            let mut fds: alloc::vec::Vec<u64> = alloc::vec::Vec::new();
            if control_pointer != 0 && control_length != 0 {
                if control_length > MAX_IO_BYTES {
                    return error(EINVAL);
                }
                if !buffer_ok(bounds, services, control_pointer, control_length, false) {
                    return error(EFAULT);
                }
                let mut control = alloc::vec![0u8; control_length as usize];
                if !services.read_user_bytes(control_pointer, &mut control) {
                    return error(EFAULT);
                }
                let mut offset = 0usize;
                while offset + 16 <= control.len() {
                    let length = read_u64_at(&control, offset);
                    if length < 16 || length as usize > control.len() - offset {
                        return error(EINVAL);
                    }
                    let level = read_i32_at(&control, offset + 8);
                    let kind = read_i32_at(&control, offset + 12);
                    if level == SOL_SOCKET_VALUE && kind == SCM_RIGHTS_VALUE {
                        let payload = length as usize - 16;
                        if payload % 4 != 0 {
                            return error(EINVAL);
                        }
                        let mut inner = 0usize;
                        while inner < payload {
                            let value = read_i32_at(&control, offset + 16 + inner);
                            if value < 0 {
                                return error(EBADF);
                            }
                            fds.push(value as u64);
                            inner += 4;
                        }
                    }
                    let aligned = ((length as usize) + 7) & !7usize;
                    if aligned == 0 {
                        break;
                    }
                    offset += aligned;
                }
            }
            let nonblock = flags & MSG_DONTWAIT != 0;
            match services.unix_sendmsg(fd, &data, &fds, nonblock) {
                Ok(amount) => Outcome::Return(amount as i64),
                Err(errno) => error(errno),
            }
        }
        SYS_RECVMSG => {
            let fd = args[0];
            let msg = args[1];
            let flags = args[2];
            let kind = services.fd_kind(fd);
            if kind == FdKind::Closed {
                return error(EBADF);
            }
            if kind != FdKind::UnixSocket {
                return error(ENOTSOCK);
            }
            if flags & !(MSG_DONTWAIT | MSG_NOSIGNAL | MSG_CMSG_CLOEXEC) != 0 {
                return error(EINVAL);
            }
            if msg == 0 || !buffer_ok(bounds, services, msg, MSGHDR_SIZE, true) {
                return error(EFAULT);
            }
            let mut header = [0u8; 56];
            if !services.read_user_bytes(msg, &mut header) {
                return error(EFAULT);
            }
            let iov_pointer = read_u64_at(&header, 16);
            let iov_count = read_u64_at(&header, 24);
            let control_pointer = read_u64_at(&header, 32);
            let control_length = read_u64_at(&header, 40);
            let iovecs = match read_msg_iovs(bounds, services, iov_pointer, iov_count) {
                Ok(iovecs) => iovecs,
                Err(errno) => return error(errno),
            };
            let mut total = 0u64;
            for &(address, length) in &iovecs {
                if length == 0 {
                    continue;
                }
                if !buffer_ok(bounds, services, address, length, true) {
                    return error(EFAULT);
                }
                total = total.saturating_add(length);
                if total > crate::linux_ipc::SOCKET_CAPACITY as u64 {
                    total = crate::linux_ipc::SOCKET_CAPACITY as u64;
                    break;
                }
            }
            let mut max_fds = 0usize;
            if control_pointer != 0 && control_length != 0 {
                if control_length > MAX_IO_BYTES {
                    return error(EINVAL);
                }
                if !buffer_ok(bounds, services, control_pointer, control_length, true) {
                    return error(EFAULT);
                }
                if control_length >= 16 {
                    max_fds = (((control_length - 16) / 4).min((MAX_FDS - 3) as u64)) as usize;
                }
            }
            let nonblock = flags & MSG_DONTWAIT != 0;
            let cloexec = flags & MSG_CMSG_CLOEXEC != 0;
            let result = match services.unix_recvmsg(fd, total, max_fds, nonblock, cloexec) {
                Ok(result) => result,
                Err(errno) => return error(errno),
            };
            let mut written = 0usize;
            for &(address, length) in &iovecs {
                if written >= result.data.len() {
                    break;
                }
                let chunk = ((length as usize).min(result.data.len() - written)) as usize;
                if chunk == 0 {
                    continue;
                }
                if !services.write_user_bytes(address, &result.data[written..written + chunk]) {
                    for new_fd in &result.fds {
                        services.close_fd(*new_fd);
                    }
                    return error(EFAULT);
                }
                written += chunk;
            }
            let mut out_flags = 0i32;
            let mut out_controllen = 0u64;
            let _ = MSG_TRUNC;
            if !result.fds.is_empty() {
                let payload = result.fds.len() * 4;
                let cmsg_len = 16 + payload;
                let aligned = (cmsg_len + 7) & !7usize;
                if control_pointer != 0 && control_length as usize >= aligned {
                    let mut raw = alloc::vec![0u8; aligned];
                    raw[0..8].copy_from_slice(&(cmsg_len as u64).to_le_bytes());
                    raw[8..12].copy_from_slice(&SOL_SOCKET_VALUE.to_le_bytes());
                    raw[12..16].copy_from_slice(&SCM_RIGHTS_VALUE.to_le_bytes());
                    for (index, new_fd) in result.fds.iter().enumerate() {
                        raw[16 + index * 4..20 + index * 4]
                            .copy_from_slice(&(*new_fd as i32).to_le_bytes());
                    }
                    if !services.write_user_bytes(control_pointer, &raw) {
                        for new_fd in &result.fds {
                            services.close_fd(*new_fd);
                        }
                        return error(EFAULT);
                    }
                    out_controllen = aligned as u64;
                } else {
                    for new_fd in &result.fds {
                        services.close_fd(*new_fd);
                    }
                    out_flags |= MSG_CTRUNC;
                }
            }
            if result.truncated {
                out_flags |= MSG_CTRUNC;
            }
            let mut tail = [0u8; 16];
            tail[0..8].copy_from_slice(&out_controllen.to_le_bytes());
            tail[8..12].copy_from_slice(&out_flags.to_le_bytes());
            if !services.write_user_bytes(msg + 40, &tail) {
                for new_fd in &result.fds {
                    services.close_fd(*new_fd);
                }
                return error(EFAULT);
            }
            Outcome::Return(written as i64)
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
            let vfork_only = CLONE_VM | CLONE_VFORK | 0xff;
            if flags & (CLONE_VM | CLONE_VFORK) == (CLONE_VM | CLONE_VFORK)
                && flags & !vfork_only == 0
            {
                if child_stack == 0 || child_stack & 15 != 0 {
                    return error(EINVAL);
                }
                return match services.clone_vfork(flags, child_stack, args[4]) {
                    Ok(pid) => Outcome::Return(pid as i64),
                    Err(errno) => error(errno),
                };
            }
            let fork_allowed = crate::linux_syscall::CLONE_PARENT_SETTID
                | crate::linux_syscall::CLONE_CHILD_SETTID
                | crate::linux_syscall::CLONE_CHILD_CLEARTID
                | 0xff;
            if flags & (CLONE_VM | CLONE_THREAD) == 0 && flags & !fork_allowed == 0 {
                if child_stack != 0 && child_stack & 15 != 0 {
                    return error(EINVAL);
                }
                if flags & crate::linux_syscall::CLONE_PARENT_SETTID != 0
                    && parent_tid != 0
                    && !buffer_ok(bounds, services, parent_tid, 4, true)
                {
                    return error(EFAULT);
                }
                if flags & (crate::linux_syscall::CLONE_CHILD_SETTID
                    | crate::linux_syscall::CLONE_CHILD_CLEARTID)
                    != 0
                    && child_tid != 0
                    && !buffer_ok(bounds, services, child_tid, 4, true)
                {
                    return error(EFAULT);
                }
                return match services.clone_fork(flags, child_stack, parent_tid, child_tid) {
                    Ok(pid) => Outcome::Return(pid as i64),
                    Err(errno) => error(errno),
                };
            }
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
        SYS_FORK => {
            match services.clone_fork(17u64, 0, 0, 0) {
                Ok(pid) => Outcome::Return(pid as i64),
                Err(errno) => error(errno),
            }
        }
        SYS_VFORK => match services.clone_fork(17u64, 0, 0, 0) {
            Ok(pid) => Outcome::Return(pid as i64),
            Err(errno) => error(errno),
        },
        SYS_GETPRIORITY => Outcome::Return(20),
        SYS_SETPRIORITY => Outcome::Return(0),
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
                let timeout_ms = if args[3] == 0 {
                    u64::MAX
                } else {
                    if !buffer_ok(bounds, services, args[3], 16, false) {
                        return error(EFAULT);
                    }
                    let mut raw = [0u8; 16];
                    if !services.read_user_bytes(args[3], &mut raw) {
                        return error(EFAULT);
                    }
                    let seconds = i64::from_le_bytes(raw[0..8].try_into().unwrap());
                    let nanos = i64::from_le_bytes(raw[8..16].try_into().unwrap());
                    if seconds < 0 || nanos < 0 || nanos >= 1_000_000_000 {
                        return error(EINVAL);
                    }
                    let millis = (seconds as i128) * 1000 + ((nanos as i128) + 999_999) / 1_000_000;
                    let mut relative = millis;
                    if op == FUTEX_WAIT_BITSET {
                        let (now_sec, now_nsec) = if operation & FUTEX_CLOCK_REALTIME != 0 {
                            crate::clock::realtime_timespec()
                        } else {
                            crate::clock::monotonic_timespec()
                        };
                        let now_ms = (now_sec as i128) * 1000 + (now_nsec as i128) / 1_000_000;
                        relative = millis - now_ms;
                    }
                    if relative <= 0 { 0 } else { relative.min(u64::MAX as i128) as u64 }
                };
                match services.futex_wait(address, value, timeout_ms) {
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
        SYS_READLINKAT => {
            let dirfd = args[0] as i32 as i64 as u64;
            let mut path_buffer = [0u8; PATH_MAX + 1];
            let length = match copy_user_path(bounds, services, args[1], &mut path_buffer) {
                Ok(length) => length,
                Err(errno) => return error(errno),
            };
            let Ok(path) = core::str::from_utf8(&path_buffer[..length]) else {
                return error(EINVAL);
            };
            let count = args[3].min(PATH_MAX as u64);
            if count == 0 || !buffer_ok(bounds, services, args[2], count, true) {
                return error(EFAULT);
            }
            let mut buffer = [0u8; PATH_MAX + 1];
            match services.read_link_at(dirfd, path, &mut buffer[..count as usize]) {
                Ok(amount) => {
                    if amount > count as usize
                        || !services.write_user_bytes(args[2], &buffer[..amount])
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
        SYS_DUP => match services.fd_duplicate(args[0], None, 0, false) {
            Ok(fd) => Outcome::Return(fd as i64),
            Err(errno) => error(errno),
        },
        SYS_DUP2 | SYS_DUP3 => {
            let old = args[0];
            let new = args[1];
            if number == SYS_DUP3 {
                if old == new || args[2] & !(O_CLOEXEC as u64) != 0 {
                    return error(EINVAL);
                }
            }
            if services.fd_kind(old) == FdKind::Closed {
                return error(EBADF);
            }
            if old == new {
                return Outcome::Return(new as i64);
            }
            let cloexec = number == SYS_DUP3 && args[2] & O_CLOEXEC as u64 != 0;
            match services.fd_duplicate(old, Some(new), 0, cloexec) {
                Ok(fd) => Outcome::Return(fd as i64),
                Err(errno) => error(errno),
            }
        }
        SYS_PIPE | SYS_PIPE2 => {
            let (pair_address, flags) = if number == SYS_PIPE {
                (args[0], 0u32)
            } else {
                if args[1] > u32::MAX as u64
                    || args[1] as u32 & !(O_CLOEXEC | O_NONBLOCK) != 0
                {
                    return error(EINVAL);
                }
                (args[0], args[1] as u32)
            };
            if !buffer_ok(bounds, services, pair_address, 8, true) {
                return error(EFAULT);
            }
            match services.pipe_create(flags) {
                Ok((read_fd, write_fd)) => {
                    if !write_i32_pair(bounds, services, pair_address, read_fd as i32, write_fd as i32) {
                        services.close_fd(read_fd);
                        services.close_fd(write_fd);
                        return error(EFAULT);
                    }
                    Outcome::Return(0)
                }
                Err(errno) => error(errno),
            }
        }
        SYS_FCNTL => {
            let fd = args[0];
            let command = args[1];
            let argument = args[2];
            if services.fd_kind(fd) == FdKind::Closed {
                return error(EBADF);
            }
            match command {
                F_DUPFD | F_DUPFD_CLOEXEC => {
                    if argument >= MAX_FDS as u64 {
                        return error(EINVAL);
                    }
                    match services.fd_duplicate(fd, None, argument, command == F_DUPFD_CLOEXEC) {
                        Ok(new_fd) => Outcome::Return(new_fd as i64),
                        Err(errno) => error(errno),
                    }
                }
                F_GETFD => {
                    let cloexec = services.fd_flags(fd) & O_CLOEXEC != 0;
                    Outcome::Return(if cloexec { FD_CLOEXEC as i64 } else { 0 })
                }
                F_SETFD => {
                    let mut flags = services.fd_flags(fd) & !O_CLOEXEC;
                    if argument & FD_CLOEXEC as u64 != 0 {
                        flags |= O_CLOEXEC;
                    }
                    if services.fd_set_flags(fd, flags) {
                        Outcome::Return(0)
                    } else {
                        error(EBADF)
                    }
                }
                F_GETFL => {
                    let flags = services.fd_flags(fd);
                    let status = flags & !(O_CLOEXEC | O_CREAT | O_EXCL | O_TRUNC);
                    Outcome::Return(status as i64)
                }
                F_SETFL => {
                    let keep = services.fd_flags(fd) & !(O_NONBLOCK | O_APPEND);
                    let update = (argument as u32) & (O_NONBLOCK | O_APPEND);
                    if services.fd_set_flags(fd, keep | update) {
                        Outcome::Return(0)
                    } else {
                        error(EBADF)
                    }
                }
                F_GETLK => {
                    if !buffer_ok(bounds, services, argument, 32, true) {
                        return error(EFAULT);
                    }
                    let mut lock = [0u8; 32];
                    lock[0..2].copy_from_slice(&2i16.to_le_bytes()); // F_UNLCK
                    if !services.write_user_bytes(argument, &lock) {
                        return error(EFAULT);
                    }
                    Outcome::Return(0)
                }
                F_SETLK | F_SETLKW => Outcome::Return(0),
                F_GETPIPE_SZ => Outcome::Return(crate::linux_ipc::PIPE_CAPACITY as i64),
                F_SETPIPE_SZ => Outcome::Return(crate::linux_ipc::PIPE_CAPACITY as i64),
                _ => error(EINVAL),
            }
        }
        SYS_CLOCK_NANOSLEEP => {
            let clock = args[0];
            let flags = args[1];
            let request = args[2];
            let remaining = args[3];
            if clock != 0 && clock != 1 && clock != 7 {
                return error(EINVAL);
            }
            if flags & !1 != 0 {
                return error(EINVAL);
            }
            if !buffer_ok(bounds, services, request, 16, false) {
                return error(EFAULT);
            }
            let mut raw = [0u8; 16];
            if !services.read_user_bytes(request, &mut raw) {
                return error(EFAULT);
            }
            let seconds = u64::from_le_bytes(raw[0..8].try_into().unwrap());
            let nanos = i64::from_le_bytes(raw[8..16].try_into().unwrap());
            if nanos < 0 || nanos >= 1_000_000_000 {
                return error(EINVAL);
            }
            let mut millis = seconds.saturating_mul(1000).saturating_add((nanos / 1_000_000) as u64);
            if millis > 2000 {
                millis = 2000;
            }
            if remaining != 0 && buffer_ok(bounds, services, remaining, 16, true) {
                let _ = services.write_user_bytes(remaining, &[0u8; 16]);
            }
            if millis > 0 {
                crate::sched::sleep_ms(millis);
            }
            Outcome::Return(0)
        }
        SYS_SYMLINK => {
            let mut target_buffer = [0u8; PATH_MAX + 1];
            let target_len = match copy_user_path(bounds, services, args[0], &mut target_buffer) {
                Ok(length) => length,
                Err(errno) => return error(errno),
            };
            let Ok(target) = core::str::from_utf8(&target_buffer[..target_len]) else {
                return error(EINVAL);
            };
            let mut link_buffer = [0u8; PATH_MAX + 1];
            let link_len = match copy_user_path(bounds, services, args[1], &mut link_buffer) {
                Ok(length) => length,
                Err(errno) => return error(errno),
            };
            let Ok(link) = core::str::from_utf8(&link_buffer[..link_len]) else {
                return error(EINVAL);
            };
            match services.symlink_path(target, link) {
                Ok(()) => Outcome::Return(0),
                Err(errno) => error(errno),
            }
        }
        SYS_GETRESUID | SYS_GETRESGID => {
            let (uid, gid) = services.credentials();
            let value = if number == SYS_GETRESUID { uid } else { gid };
            for index in 0..3 {
                let address = args[index];
                if address == 0 {
                    continue;
                }
                if !buffer_ok(bounds, services, address, 4, true) {
                    return error(EFAULT);
                }
                if !services.write_user_bytes(address, &value.to_le_bytes()) {
                    return error(EFAULT);
                }
            }
            Outcome::Return(0)
        }
        SYS_SETRESUID | SYS_SETRESGID => Outcome::Return(0),
        SYS_SCHED_SETATTR => {
            let pid = args[0] as i32 as i64;
            let attr = args[1];
            let size = args[2];
            if size < 48 || !buffer_ok(bounds, services, attr, size.min(56), false) {
                return error(EINVAL);
            }
            if pid != 0 && pid != services.getpid() as i64 {
                return error(ESRCH);
            }
            Outcome::Return(0)
        }
        SYS_SCHED_GETATTR => {
            let pid = args[0] as i32 as i64;
            let attr = args[1];
            let size = args[2];
            let flags = args[3];
            if flags != 0 || size < 48 {
                return error(EINVAL);
            }
            if pid != 0 && pid != services.getpid() as i64 {
                return error(EFAULT);
            }
            let length = size.min(56);
            if !buffer_ok(bounds, services, attr, length, true) {
                return error(EFAULT);
            }
            let mut raw = [0u8; 56];
            raw[0..4].copy_from_slice(&(length as u32).to_le_bytes());
            if !services.write_user_bytes(attr, &raw[..length as usize]) {
                return error(EFAULT);
            }
            Outcome::Return(0)
        }
        SYS_GETUID | SYS_GETEUID => Outcome::Return(services.credentials().0 as i64),
        SYS_GETGID | SYS_GETEGID => Outcome::Return(services.credentials().1 as i64),
        SYS_SETUID | SYS_SETGID => Outcome::Return(0),
        SYS_GETPPID => Outcome::Return(services.parent_pid() as i64),
        SYS_GETPGRP | SYS_GETPGID | SYS_GETSID | SYS_SETSID => Outcome::Return(services.getpid() as i64),
        SYS_UNAME => {
            if !buffer_ok(bounds, services, args[0], 390, true) {
                return error(EFAULT);
            }
            let info = services.uname_info();
            if !services.write_user_bytes(args[0], &info) {
                return error(EFAULT);
            }
            Outcome::Return(0)
        }
        SYS_TIME => {
            let time = match services.clock_gettime(0) {
                Ok(time) => time,
                Err(errno) => return error(errno),
            };
            if args[0] != 0 {
                if !buffer_ok(bounds, services, args[0], 8, true) {
                    return error(EFAULT);
                }
                let _ = services.write_user_bytes(args[0], &time.seconds.to_le_bytes());
            }
            Outcome::Return(time.seconds as i64)
        }
        SYS_GETTIMEOFDAY => {
            if !buffer_ok(bounds, services, args[0], TIMESPEC_SIZE as u64, true) {
                return error(EFAULT);
            }
            let time = match services.clock_gettime(0) {
                Ok(time) => time,
                Err(errno) => return error(errno),
            };
            let bytes = time.to_bytes();
            if !services.write_user_bytes(args[0], &bytes) {
                return error(EFAULT);
            }
            if args[1] != 0 {
                if !buffer_ok(bounds, services, args[1], 8, true) {
                    return error(EFAULT);
                }
                let _ = services.write_user_bytes(args[1], &[0u8; 8]);
            }
            Outcome::Return(0)
        }
        SYS_CLOCK_GETRES => {
            let clock = args[0];
            if !matches!(clock, 0 | 1 | 4 | 5 | 6 | 7) {
                return error(EINVAL);
            }
            if !buffer_ok(bounds, services, args[1], TIMESPEC_SIZE as u64, true) {
                return error(EFAULT);
            }
            match services.clock_getres(clock as u8) {
                Ok(time) => {
                    let bytes = time.to_bytes();
                    if !services.write_user_bytes(args[1], &bytes) {
                        return error(EFAULT);
                    }
                    Outcome::Return(0)
                }
                Err(errno) => error(errno),
            }
        }
        SYS_STATFS | SYS_FSTATFS => {
            if !buffer_ok(bounds, services, args[1], STATFS_SIZE as u64, true) {
                return error(EFAULT);
            }
            let mut out = [0u8; STATFS_SIZE];
            let result = if number == SYS_STATFS {
                let mut path_buffer = [0u8; PATH_MAX + 1];
                let length = match copy_user_path(bounds, services, args[0], &mut path_buffer) {
                    Ok(length) => length,
                    Err(errno) => return error(errno),
                };
                let Ok(path) = core::str::from_utf8(&path_buffer[..length]) else {
                    return error(EINVAL);
                };
                services.statfs_path(path, &mut out)
            } else {
                if services.fd_kind(args[0]) == FdKind::Closed {
                    return error(EBADF);
                }
                services.fstatfs_fd(args[0], &mut out)
            };
            match result {
                Ok(()) => {
                    if !services.write_user_bytes(args[1], &out) {
                        return error(EFAULT);
                    }
                    Outcome::Return(0)
                }
                Err(errno) => error(errno),
            }
        }
        SYS_STATX => {
            let dirfd = args[0] as i32 as i64 as u64;
            let flags = args[2];
            if flags > u32::MAX as u64
                || (flags as u32) & !(AT_SYMLINK_NOFOLLOW | AT_EMPTY_PATH | 0x4000) != 0
            {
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
            let stat_flags = (flags as u32) & (AT_SYMLINK_NOFOLLOW | AT_EMPTY_PATH);
            match services.stat_at(dirfd, path, stat_flags) {
                Ok(stat) => write_statx(bounds, services, args[4], &stat),
                Err(errno) => error(errno),
            }
        }
        SYS_TRUNCATE => {
            let mut path_buffer = [0u8; PATH_MAX + 1];
            let length = match copy_user_path(bounds, services, args[0], &mut path_buffer) {
                Ok(length) => length,
                Err(errno) => return error(errno),
            };
            let Ok(path) = core::str::from_utf8(&path_buffer[..length]) else {
                return error(EINVAL);
            };
            if (args[1] as i64) < 0 {
                return error(EINVAL);
            }
            match services.truncate_path(path, args[1]) {
                Ok(()) => Outcome::Return(0),
                Err(errno) => error(errno),
            }
        }
        SYS_FALLOCATE => {
            if services.fd_kind(args[0]) == FdKind::Closed {
                return error(EBADF);
            }
            if args[1] != 0 {
                return error(EOPNOTSUPP);
            }
            Outcome::Return(0)
        }
        SYS_FTRUNCATE => {
            if (args[1] as i64) < 0 {
                return error(EINVAL);
            }
            match services.ftruncate_fd(args[0], args[1]) {
                Ok(()) => Outcome::Return(0),
                Err(errno) => error(errno),
            }
        }
        SYS_FSYNC | SYS_FDATASYNC | SYS_FADVISE64 => {
            if services.fd_kind(args[0]) == FdKind::Closed {
                return error(EBADF);
            }
            Outcome::Return(0)
        }
        SYS_GETCWD => {
            if args[1] == 0 {
                return error(EINVAL);
            }
            if !buffer_ok(bounds, services, args[0], args[1], true) {
                return error(EFAULT);
            }
            let mut cwd = [0u8; 256];
            let length = match services.cwd(&mut cwd) {
                Ok(length) => length,
                Err(errno) => return error(errno),
            };
            if args[1] < length as u64 + 1 {
                return error(ERANGE);
            }
            if !services.write_user_bytes(args[0], &cwd[..length]) {
                return error(EFAULT);
            }
            if !services.write_user_bytes(args[0] + length as u64, &[0]) {
                return error(EFAULT);
            }
            Outcome::Return(args[0] as i64)
        }
        SYS_CHDIR => {
            let mut path_buffer = [0u8; PATH_MAX + 1];
            let length = match copy_user_path(bounds, services, args[0], &mut path_buffer) {
                Ok(length) => length,
                Err(errno) => return error(errno),
            };
            let Ok(path) = core::str::from_utf8(&path_buffer[..length]) else {
                return error(EINVAL);
            };
            match services.chdir_path(path) {
                Ok(()) => Outcome::Return(0),
                Err(errno) => error(errno),
            }
        }
        SYS_RENAME | SYS_RENAMEAT | SYS_RENAMEAT2 => {
            let (from_ptr, to_ptr) = if number == SYS_RENAME {
                (args[0], args[1])
            } else {
                (args[1], args[3])
            };
            let mut from_buffer = [0u8; PATH_MAX + 1];
            let from_len = match copy_user_path(bounds, services, from_ptr, &mut from_buffer) {
                Ok(length) => length,
                Err(errno) => return error(errno),
            };
            let Ok(from) = core::str::from_utf8(&from_buffer[..from_len]) else {
                return error(EINVAL);
            };
            let mut to_buffer = [0u8; PATH_MAX + 1];
            let to_len = match copy_user_path(bounds, services, to_ptr, &mut to_buffer) {
                Ok(length) => length,
                Err(errno) => return error(errno),
            };
            let Ok(to) = core::str::from_utf8(&to_buffer[..to_len]) else {
                return error(EINVAL);
            };
            match services.rename_path(from, to) {
                Ok(()) => Outcome::Return(0),
                Err(errno) => error(errno),
            }
        }
        SYS_RMDIR => {
            let mut path_buffer = [0u8; PATH_MAX + 1];
            let length = match copy_user_path(bounds, services, args[0], &mut path_buffer) {
                Ok(length) => length,
                Err(errno) => return error(errno),
            };
            let Ok(path) = core::str::from_utf8(&path_buffer[..length]) else {
                return error(EINVAL);
            };
            match services.rmdir_path(path) {
                Ok(()) => Outcome::Return(0),
                Err(errno) => error(errno),
            }
        }
        SYS_UMASK => {
            let old = services.umask_value(Some((args[0] as u32) & 0o777));
            Outcome::Return(old as i64)
        }
        SYS_GETRLIMIT | SYS_SETRLIMIT => {
            if args[0] >= 16 {
                return error(EINVAL);
            }
            if number == SYS_GETRLIMIT {
                if !buffer_ok(bounds, services, args[1], 16, true) {
                    return error(EFAULT);
                }
                let (soft, hard) = services.rlimit(args[0]);
                let mut raw = [0u8; 16];
                raw[0..8].copy_from_slice(&soft.to_le_bytes());
                raw[8..16].copy_from_slice(&hard.to_le_bytes());
                if !services.write_user_bytes(args[1], &raw) {
                    return error(EFAULT);
                }
                Outcome::Return(0)
            } else {
                if !buffer_ok(bounds, services, args[1], 16, false) {
                    return error(EFAULT);
                }
                let mut raw = [0u8; 16];
                if !services.read_user_bytes(args[1], &mut raw) {
                    return error(EFAULT);
                }
                let soft = u64::from_le_bytes(raw[0..8].try_into().unwrap());
                let hard = u64::from_le_bytes(raw[8..16].try_into().unwrap());
                match services.set_rlimit(args[0], soft, hard) {
                    Ok(()) => Outcome::Return(0),
                    Err(errno) => error(errno),
                }
            }
        }
        SYS_GETRUSAGE => {
            if args[0] > 2 {
                return error(EINVAL);
            }
            if !buffer_ok(bounds, services, args[1], 144, true) {
                return error(EFAULT);
            }
            if !services.write_user_bytes(args[1], &[0u8; 144]) {
                return error(EFAULT);
            }
            Outcome::Return(0)
        }
        SYS_SYSINFO => {
            if !buffer_ok(bounds, services, args[0], 88, true) {
                return error(EFAULT);
            }
            let mut out = [0u8; 88];
            services.sysinfo(&mut out);
            if !services.write_user_bytes(args[0], &out) {
                return error(EFAULT);
            }
            Outcome::Return(0)
        }
        SYS_SCHED_GETAFFINITY => {
            if args[1] == 0 || args[1] > 65536 {
                return error(EINVAL);
            }
            if !buffer_ok(bounds, services, args[2], args[1], true) {
                return error(EFAULT);
            }
            match services.get_affinity(args[0]) {
                Ok(mask) => {
                    let raw = mask.to_le_bytes();
                    let size = args[1] as usize;
                    let mut offset = 0usize;
                    while offset < size {
                        let take = (size - offset).min(256);
                        let mut chunk = [0u8; 256];
                        if offset == 0 {
                            let copy = take.min(8);
                            chunk[..copy].copy_from_slice(&raw[..copy]);
                        }
                        if !services.write_user_bytes(args[2] + offset as u64, &chunk[..take]) {
                            return error(EFAULT);
                        }
                        offset += take;
                    }
                    Outcome::Return(0)
                }
                Err(errno) => error(errno),
            }
        }
        SYS_SCHED_SETAFFINITY => {
            if args[1] == 0 {
                return error(EINVAL);
            }
            if !buffer_ok(bounds, services, args[2], 8.min(args[1]), false) {
                return error(EFAULT);
            }
            let mut raw = [0u8; 8];
            if !services.read_user_bytes(args[2], &mut raw[..8.min(args[1]) as usize]) {
                return error(EFAULT);
            }
            match services.set_affinity(args[0], u64::from_le_bytes(raw)) {
                Ok(()) => Outcome::Return(0),
                Err(errno) => error(errno),
            }
        }
        SYS_CAPGET => {
            if !buffer_ok(bounds, services, args[1], 24, true) {
                return error(EFAULT);
            }
            let mut header = [0u8; 8];
            if !services.read_user_bytes(args[1], &mut header) {
                return error(EFAULT);
            }
            let version = u32::from_le_bytes(header[0..4].try_into().unwrap());
            if !matches!(version, 0x1998_0330 | 0x2007_1026 | 0x2008_0522) {
                return error(EINVAL);
            }
            if args[0] != 0 {
                if !buffer_ok(bounds, services, args[0], 24, true) {
                    return error(EFAULT);
                }
                let mut data = [0u8; 24];
                data[0..4].copy_from_slice(&0x2008_0522u32.to_le_bytes());
                if !services.write_user_bytes(args[0], &data) {
                    return error(EFAULT);
                }
            }
            Outcome::Return(0)
        }
        SYS_CAPSET => Outcome::Return(0),
        SYS_RT_SIGPENDING => {
            if !buffer_ok(bounds, services, args[0], 8, true) {
                return error(EFAULT);
            }
            let mut out = [0u8; 8];
            services.sigpending(&mut out);
            if !services.write_user_bytes(args[0], &out) {
                return error(EFAULT);
            }
            Outcome::Return(0)
        }
        SYS_POLL => {
            let timeout = args[2] as i32 as i64;
            poll_wait(bounds, services, args[0], args[1], timeout)
        }
        SYS_PPOLL => {
            let timeout = if args[2] == 0 {
                -1
            } else {
                match copy_user_timespec(bounds, services, args[2]) {
                    Ok(time) => {
                        if time.seconds < 0 || time.nanoseconds < 0 || time.nanoseconds >= 1_000_000_000 {
                            return error(EINVAL);
                        }
                        time.seconds.saturating_mul(1000).saturating_add((time.nanoseconds + 999_999) / 1_000_000)
                    }
                    Err(errno) => return error(errno),
                }
            };
            poll_wait(bounds, services, args[0], args[1], timeout)
        }
        SYS_EVENTFD | SYS_EVENTFD2 => {
            let flags = args[1];
            if flags > u32::MAX as u64 {
                return error(EINVAL);
            }
            let flags = flags as u32;
            if flags & !(EFD_SEMAPHORE | EFD_NONBLOCK | EFD_CLOEXEC) != 0 {
                return error(EINVAL);
            }
            match services.eventfd_create(args[0] as u32, flags) {
                Ok(fd) => Outcome::Return(fd as i64),
                Err(errno) => error(errno),
            }
        }
        SYS_EPOLL_CREATE1 => {
            let flags = args[0];
            if flags > u32::MAX as u64 || flags as u32 & !EPOLL_CLOEXEC != 0 {
                return error(EINVAL);
            }
            match services.epoll_create(flags as u32) {
                Ok(fd) => Outcome::Return(fd as i64),
                Err(errno) => error(errno),
            }
        }
        SYS_EPOLL_CTL => {
            let epfd = args[0];
            let op = args[1];
            let fd = args[2];
            if services.fd_kind(epfd) != FdKind::Epoll {
                return error(EBADF);
            }
            if services.fd_kind(fd) == FdKind::Closed {
                return error(EBADF);
            }
            let (events, data) = if op == EPOLL_CTL_DEL {
                (0u32, 0u64)
            } else {
                if !buffer_ok(bounds, services, args[3], EPOLL_EVENT_SIZE as u64, false) {
                    return error(EFAULT);
                }
                let mut raw = [0u8; EPOLL_EVENT_SIZE];
                if !services.read_user_bytes(args[3], &mut raw) {
                    return error(EFAULT);
                }
                let events = u32::from_le_bytes(raw[0..4].try_into().unwrap());
                let data = u64::from_le_bytes(raw[4..12].try_into().unwrap());
                (events, data)
            };
            match services.epoll_ctl(epfd, op, fd, events, data) {
                Ok(()) => Outcome::Return(0),
                Err(errno) => error(errno),
            }
        }
        SYS_EPOLL_WAIT | SYS_EPOLL_PWAIT => {
            let epfd = args[0];
            let address = args[1];
            let maxevents = args[2];
            if services.fd_kind(epfd) != FdKind::Epoll {
                return error(EBADF);
            }
            if maxevents == 0 || maxevents > 1024 {
                return error(EINVAL);
            }
            if !buffer_ok(bounds, services, address, maxevents * EPOLL_EVENT_SIZE as u64, true) {
                return error(EFAULT);
            }
            let timeout = args[3] as i32 as i64;
            match services.epoll_wait(epfd, address, maxevents, timeout) {
                Ok(count) => Outcome::Return(count as i64),
                Err(errno) => error(errno),
            }
        }
        SYS_KILL => {
            let pid = args[0] as i32 as i64;
            let signal = args[1];
            if signal > 64 {
                return error(EINVAL);
            }
            match services.kill_signal(pid as u64, signal) {
                Ok(()) => Outcome::Return(0),
                Err(errno) => error(errno),
            }
        }
        SYS_MREMAP => error(ENOSYS),
        SYS_MEMFD_CREATE => {
            let flags = args[1];
            if flags & !3 != 0 {
                return error(EINVAL);
            }
            let mut name = [0u8; PATH_MAX + 1];
            if let Err(errno) = copy_user_path(bounds, services, args[0], &mut name) {
                return error(errno);
            }
            static NEXT_MEMFD: core::sync::atomic::AtomicU64 =
                core::sync::atomic::AtomicU64::new(1);
            let id = NEXT_MEMFD.fetch_add(1, core::sync::atomic::Ordering::Relaxed);
            let path = alloc::format!(
                "/dev/shm/.memfd-{}-{}",
                crate::process::current_pid(),
                id
            );
            match services.open_file(
                &path,
                crate::linux_syscall::O_RDWR | crate::linux_syscall::O_CLOEXEC,
                0o600,
            ) {
                Ok(fd) => Outcome::Return(fd as i64),
                Err(errno) => error(errno),
            }
        }
        SYS_SOCKETPAIR => {
            let domain = args[0];
            let kind = args[1];
            let protocol = args[2];
            let pair_address = args[3];
            if domain != AF_UNIX as u64 {
                return error(EAFNOSUPPORT);
            }
            if protocol != 0 {
                return error(EPROTONOSUPPORT);
            }
            let base_kind = (kind & 0xFF) as u32;
            if !matches!(base_kind, SOCK_STREAM | SOCK_DGRAM | 5) {
                return error(EINVAL);
            }
            let allowed = (SOCK_NONBLOCK | SOCK_CLOEXEC) as u64 | 0xFF;
            if kind & !allowed != 0 {
                return error(EINVAL);
            }
            if !buffer_ok(bounds, services, pair_address, 8, true) {
                return error(EFAULT);
            }
            let mut flags = 0u32;
            if kind & SOCK_NONBLOCK as u64 != 0 {
                flags |= O_NONBLOCK;
            }
            if kind & SOCK_CLOEXEC as u64 != 0 {
                flags |= O_CLOEXEC;
            }
            match services.socketpair(flags) {
                Ok((first, second)) => {
                    let mut raw = [0u8; 8];
                    raw[0..4].copy_from_slice(&(first as i32).to_le_bytes());
                    raw[4..8].copy_from_slice(&(second as i32).to_le_bytes());
                    if !services.write_user_bytes(pair_address, &raw) {
                        return error(EFAULT);
                    }
                    Outcome::Return(0)
                }
                Err(errno) => error(errno),
            }
        }
        SYS_SETSOCKOPT => {
            let fd = args[0];
            match services.fd_kind(fd) {
                FdKind::Closed => return error(EBADF),
                FdKind::Socket | FdKind::UnixSocket => {}
                _ => return error(ENOTSOCK),
            }
            if args[4] > 0 && !buffer_ok(bounds, services, args[3], args[4], false) {
                return error(EFAULT);
            }
            Outcome::Return(0)
        }
        SYS_GETSOCKOPT => {
            let fd = args[0];
            let kind = services.fd_kind(fd);
            match kind {
                FdKind::Closed => return error(EBADF),
                FdKind::Socket | FdKind::UnixSocket => {}
                _ => return error(ENOTSOCK),
            }
            let optname = args[2];
            let optval = args[3];
            let optlen = args[4];
            if !buffer_ok(bounds, services, optlen, 4, true) {
                return error(EFAULT);
            }
            let mut length_raw = [0u8; 4];
            if !services.read_user_bytes(optlen, &mut length_raw) {
                return error(EFAULT);
            }
            let length = u32::from_le_bytes(length_raw) as usize;
            let mut value = [0u8; 16];
            let full: usize = match optname {
                3 => {
                    // SO_TYPE
                    value[..4].copy_from_slice(&(SOCK_STREAM as i32).to_le_bytes());
                    4
                }
                4 => 4, // SO_ERROR
                7 | 8 => {
                    // SO_SNDBUF / SO_RCVBUF
                    value[..4].copy_from_slice(&(crate::linux_ipc::SOCKET_CAPACITY as i32).to_le_bytes());
                    4
                }
                17 => {
                    // SO_PEERCRED: pid, uid, gid
                    value[..4].copy_from_slice(&(services.getpid() as i32).to_le_bytes());
                    12
                }
                _ => 4,
            };
            let amount = length.min(full);
            if amount > 0 {
                if !buffer_ok(bounds, services, optval, amount as u64, true) {
                    return error(EFAULT);
                }
                if !services.write_user_bytes(optval, &value[..amount]) {
                    return error(EFAULT);
                }
            }
            let _ = services.write_user_bytes(optlen, &(amount as u32).to_le_bytes());
            Outcome::Return(0)
        }
        SYS_EXIT | SYS_EXIT_GROUP => {
            Outcome::Exit(args[0] as i32)
        }
        _ => {
            services.unknown_syscall(number);
            error(ENOSYS)
        }
    }
}
