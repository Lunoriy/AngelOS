fn read_iovs(
    bounds: UserBounds,
    services: &mut impl Services,
    address: u64,
    count: u64,
    out: &mut [(u64, u64); MAX_IOV],
) -> Result<usize, i64> {
    if count > MAX_IOV as u64 {
        return Err(EINVAL);
    }
    if count == 0 {
        return Ok(0);
    }
    if address == 0 {
        return Err(EFAULT);
    }
    let bytes = count * IOVEC_SIZE as u64;
    if !buffer_ok(bounds, services, address, bytes, false) {
        return Err(EFAULT);
    }
    for index in 0..count as usize {
        let mut raw = [0u8; IOVEC_SIZE];
        if !services.read_user_bytes(address + (index * IOVEC_SIZE) as u64, &mut raw) {
            return Err(EFAULT);
        }
        let base = u64::from_le_bytes([
            raw[0], raw[1], raw[2], raw[3], raw[4], raw[5], raw[6], raw[7],
        ]);
        let length = u64::from_le_bytes([
            raw[8], raw[9], raw[10], raw[11], raw[12], raw[13], raw[14], raw[15],
        ]);
        out[index] = (base, length);
    }
    Ok(count as usize)
}

fn gather_iov_data(
    bounds: UserBounds,
    services: &mut impl Services,
    iovs: &[(u64, u64); MAX_IOV],
    count: usize,
) -> Result<Vec<u8>, i64> {
    let mut total = 0u64;
    for &(_, length) in &iovs[..count] {
        total = total.checked_add(length).ok_or(EINVAL)?;
        if total > MAX_IO_BYTES {
            return Err(EINVAL);
        }
    }
    let mut data = alloc::vec![0u8; total as usize];
    let mut position = 0usize;
    for &(base, length) in &iovs[..count] {
        if length == 0 {
            continue;
        }
        if !buffer_ok(bounds, services, base, length, false) {
            return Err(EFAULT);
        }
        let length = length as usize;
        if !services.read_user_bytes(base, &mut data[position..position + length]) {
            return Err(EFAULT);
        }
        position += length;
    }
    Ok(data)
}

fn scatter_iov_data(
    bounds: UserBounds,
    services: &mut impl Services,
    iovs: &[(u64, u64); MAX_IOV],
    count: usize,
    data: &[u8],
) -> Result<(), i64> {
    let mut position = 0usize;
    for &(base, length) in &iovs[..count] {
        if position >= data.len() {
            break;
        }
        let length = length as usize;
        if length == 0 {
            continue;
        }
        let amount = length.min(data.len() - position);
        if !buffer_ok(bounds, services, base, amount as u64, true) {
            return Err(EFAULT);
        }
        if !services.write_user_bytes(base, &data[position..position + amount]) {
            return Err(EFAULT);
        }
        position += amount;
    }
    Ok(())
}

fn socket_ready_mask(services: &mut impl Services, fd: i64, events: i16) -> i16 {
    if fd < 0 {
        return 0;
    }
    match services.fd_kind(fd as u64) {
        FdKind::Closed => POLLNVAL,
        FdKind::Socket => {
            let ready = services.socket_poll(fd as u64, events);
            ready & (events | POLLERR | POLLHUP | POLLNVAL)
        }
        FdKind::File => {
            let mut ready = 0;
            if events & POLLIN != 0 {
                ready |= POLLIN;
            }
            if events & POLLOUT != 0 {
                ready |= POLLOUT;
            }
            ready
        }
        FdKind::ConsoleOut => {
            if events & POLLOUT != 0 {
                POLLOUT
            } else {
                0
            }
        }
        FdKind::ConsoleIn => 0,
    }
}

fn fdset_get(set: &[u8; SELECT_MAX_NFDS / 8], fd: usize) -> bool {
    set[fd / 8] & (1 << (fd % 8)) != 0
}

fn fdset_set(set: &mut [u8; SELECT_MAX_NFDS / 8], fd: usize) {
    set[fd / 8] |= 1 << (fd % 8);
}

fn write_stat(
    bounds: UserBounds,
    services: &mut impl Services,
    address: u64,
    stat: &Stat,
) -> Outcome {
    if !buffer_ok(bounds, services, address, STAT_SIZE as u64, true) {
        return error(EFAULT);
    }
    let bytes = stat.encode();
    if !services.write_user_bytes(address, &bytes) {
        return error(EFAULT);
    }
    Outcome::Return(0)
}

fn open_flags_allowed(flags: u64) -> Option<u32> {
    if flags > u32::MAX as u64 {
        return None;
    }
    let flags = flags as u32;
    // O_RDONLY is zero, O_WRONLY is one. O_RDWR (2) and every flag outside
    // O_ALLOWED are refused with -EINVAL.
    if flags & !O_ALLOWED != 0 {
        return None;
    }
    Some(flags)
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
        SYS_POLL => {
            let fds_address = args[0];
            let nfds = args[1];
            let timeout_arg = args[2] as i64;
            if nfds > MAX_POLL_FDS as u64 {
                return error(EINVAL);
            }
            let count = nfds as usize;
            let table_bytes = (count * POLLFD_SIZE) as u64;
            if count > 0 && !buffer_ok(bounds, services, fds_address, table_bytes, true) {
                return error(EFAULT);
            }
            let mut entries = [(0i32, 0i16, 0i16); MAX_POLL_FDS];
            for index in 0..count {
                let mut raw = [0u8; POLLFD_SIZE];
                if !services.read_user_bytes(
                    fds_address + (index * POLLFD_SIZE) as u64,
                    &mut raw,
                ) {
                    return error(EFAULT);
                }
                entries[index] = (
                    i32::from_le_bytes([raw[0], raw[1], raw[2], raw[3]]),
                    i16::from_le_bytes([raw[4], raw[5]]),
                    0,
                );
            }
            let timeout_ms = if timeout_arg < 0 {
                None
            } else {
                Some(timeout_arg as u64)
            };
            let start = services.monotonic_ms();
            let deadline = timeout_ms.map(|millis| start.saturating_add(millis));
            loop {
                services.poll_once();
                let mut ready = 0usize;
                for index in 0..count {
                    let (fd, events, _) = entries[index];
                    let revents = socket_ready_mask(services, fd as i64, events);
                    entries[index].2 = revents;
                    if revents != 0 {
                        ready += 1;
                    }
                }
                let timed_out = match timeout_ms {
                    Some(0) => true,
                    Some(_) => deadline
                        .map(|limit| services.monotonic_ms() >= limit)
                        .unwrap_or(false),
                    None => false,
                };
                if ready > 0 || timed_out {
                    for index in 0..count {
                        let revents = entries[index].2.to_le_bytes();
                        if !services.write_user_bytes(
                            fds_address + (index * POLLFD_SIZE) as u64 + 6,
                            &revents,
                        ) {
                            return error(EFAULT);
                        }
                    }
                    return Outcome::Return(ready as i64);
                }
                if let Err(errno) = services.wait_tick() {
                    return error(errno);
                }
            }
        }
        SYS_SELECT => {
            let nfds = args[0];
            let read_address = args[1];
            let write_address = args[2];
            let except_address = args[3];
            let timeout_address = args[4];
            if nfds > SELECT_MAX_NFDS as u64 {
                return error(EINVAL);
            }
            let count = nfds as usize;
            let bytes = ((count + 63) / 64) * 8;
            let mut read_in = [0u8; SELECT_MAX_NFDS / 8];
            let mut write_in = [0u8; SELECT_MAX_NFDS / 8];
            let mut except_in = [0u8; SELECT_MAX_NFDS / 8];
            for (address, set) in [
                (read_address, &mut read_in),
                (write_address, &mut write_in),
                (except_address, &mut except_in),
            ] {
                if address != 0 && bytes > 0 {
                    if !buffer_ok(bounds, services, address, bytes as u64, true) {
                        return error(EFAULT);
                    }
                    if !services.read_user_bytes(address, &mut set[..bytes]) {
                        return error(EFAULT);
                    }
                }
            }
            let timeout_ms = if timeout_address == 0 {
                None
            } else {
                if !buffer_ok(bounds, services, timeout_address, TIMEVAL_SIZE as u64, false) {
                    return error(EFAULT);
                }
                let mut raw = [0u8; TIMEVAL_SIZE];
                if !services.read_user_bytes(timeout_address, &mut raw) {
                    return error(EFAULT);
                }
                let seconds = i64::from_le_bytes([
                    raw[0], raw[1], raw[2], raw[3], raw[4], raw[5], raw[6], raw[7],
                ]);
                let micros = i64::from_le_bytes([
                    raw[8], raw[9], raw[10], raw[11], raw[12], raw[13], raw[14], raw[15],
                ]);
                if seconds < 0 || micros < 0 || micros >= 1_000_000 {
                    return error(EINVAL);
                }
                let millis = (seconds as u64)
                    .saturating_mul(1000)
                    .saturating_add(((micros as u64) + 999) / 1000);
                Some(millis)
            };
            for fd in 0..count {
                if fdset_get(&read_in, fd)
                    || fdset_get(&write_in, fd)
                    || fdset_get(&except_in, fd)
                {
                    if fd >= MAX_FDS || services.fd_kind(fd as u64) == FdKind::Closed {
                        return error(EBADF);
                    }
                }
            }
            let start = services.monotonic_ms();
            let deadline = timeout_ms.map(|millis| start.saturating_add(millis));
            loop {
                services.poll_once();
                let mut read_out = [0u8; SELECT_MAX_NFDS / 8];
                let mut write_out = [0u8; SELECT_MAX_NFDS / 8];
                let except_out = [0u8; SELECT_MAX_NFDS / 8];
                let mut total = 0i64;
                for fd in 0..count {
                    let want_read = fdset_get(&read_in, fd);
                    let want_write = fdset_get(&write_in, fd);
                    if !want_read && !want_write {
                        continue;
                    }
                    let mut events = 0i16;
                    if want_read {
                        events |= POLLIN;
                    }
                    if want_write {
                        events |= POLLOUT;
                    }
                    let revents = socket_ready_mask(services, fd as i64, events);
                    if want_read && revents & (POLLIN | POLLHUP | POLLERR) != 0 {
                        fdset_set(&mut read_out, fd);
                        total += 1;
                    }
                    if want_write && revents & (POLLOUT | POLLHUP | POLLERR) != 0 {
                        fdset_set(&mut write_out, fd);
                        total += 1;
                    }
                }
                let timed_out = match timeout_ms {
                    Some(0) => true,
                    Some(_) => deadline
                        .map(|limit| services.monotonic_ms() >= limit)
                        .unwrap_or(false),
                    None => false,
                };
                if total > 0 || timed_out {
                    for (address, set) in [
                        (read_address, &read_out),
                        (write_address, &write_out),
                        (except_address, &except_out),
                    ] {
                        if address != 0 && bytes > 0 {
                            if !services.write_user_bytes(address, &set[..bytes]) {
                                return error(EFAULT);
                            }
                        }
                    }
                    return Outcome::Return(total);
                }
                if let Err(errno) = services.wait_tick() {
                    return error(errno);
                }
            }
        }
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
                    let mut buffer = alloc::vec![0u8; count as usize];
                    match services.socket_recv(fd, &mut buffer) {
                        Ok((bytes, _)) => {
                            if bytes > 0
                                && !services.write_user_bytes(address, &buffer[..bytes])
                            {
                                return error(EFAULT);
                            }
                            Outcome::Return(bytes as i64)
                        }
                        Err(errno) => error(errno),
                    }
                }
            }
        }
        SYS_WRITE => {
            let fd = args[0];
            let address = args[1];
            let count = args[2];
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
                    let data = match copy_user_data(bounds, services, address, count) {
                        Ok(data) => data,
                        Err(errno) => return error(errno),
                    };
                    match services.socket_send(fd, &data, None) {
                        Ok(written) => Outcome::Return(written as i64),
                        Err(errno) => error(errno),
                    }
                }
            }
        }
        SYS_OPEN => {
            let Some(flags) = open_flags_allowed(args[1]) else {
                return error(EINVAL);
            };
            let mut path_buffer = [0u8; PATH_MAX + 1];
            let length = match copy_user_path(bounds, services, args[0], &mut path_buffer) {
                Ok(length) => length,
                Err(errno) => return error(errno),
            };
            let Ok(path) = core::str::from_utf8(&path_buffer[..length]) else {
                return error(EINVAL);
            };
            let mode = (args[2] as u32) & 0o777;
            match services.open_file(path, flags, mode) {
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
        SYS_FSYNC => {
            let fd = args[0];
            match services.fd_kind(fd) {
                FdKind::Closed => error(EBADF),
                FdKind::ConsoleIn | FdKind::ConsoleOut | FdKind::Socket => error(EINVAL),
                FdKind::File => match services.fsync(fd) {
                    Ok(()) => Outcome::Return(0),
                    Err(errno) => error(errno),
                },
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
            let dirfd = args[0];
            let flags = args[3];
            if flags > u32::MAX as u64 || (flags as u32) & !AT_SYMLINK_NOFOLLOW != 0 {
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
            if flags & MAP_ANONYMOUS != 0 {
                if flags & MAP_PRIVATE == 0 {
                    return error(EINVAL);
                }
                if flags & !(MAP_PRIVATE | MAP_ANONYMOUS) != 0 {
                    return error(EINVAL);
                }
                match services.mmap(length, prot) {
                    Ok(address) => Outcome::Return(address as i64),
                    Err(errno) => error(errno),
                }
            } else {
                let private = flags & MAP_PRIVATE != 0;
                let shared = flags & MAP_SHARED != 0;
                if private == shared || flags & !(MAP_PRIVATE | MAP_SHARED) != 0 {
                    return error(EINVAL);
                }
                let fd = args[4];
                match services.fd_kind(fd) {
                    FdKind::File => {}
                    FdKind::Closed if fd < MAX_FDS as u64 => return error(EBADF),
                    _ => return error(EINVAL),
                }
                match services.mmap_file(fd, length, prot, shared, offset) {
                    Ok(address) => Outcome::Return(address as i64),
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
        SYS_ARCH_PRCTL => {
            // arch_prctl needs an FS base store that AngelOS does not have.
            error(ENOSYS)
        }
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
            if clock != CLOCK_REALTIME as u64 && clock != CLOCK_MONOTONIC as u64 {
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
            let protocol = args[2];
            if domain != AF_INET as u64 {
                return error(EAFNOSUPPORT);
            }
            if args[1] > u32::MAX as u64 {
                return error(EINVAL);
            }
            let raw_type = args[1] as u32;
            if raw_type & !(0x0F | SOCK_NONBLOCK | SOCK_CLOEXEC) != 0 {
                return error(EINVAL);
            }
            let datagram = match raw_type & 0x0F {
                SOCK_STREAM => false,
                SOCK_DGRAM => true,
                _ => return error(ESOCKTNOSUPPORT),
            };
            if protocol != 0 {
                let expected = if datagram {
                    IPPROTO_UDP as u64
                } else {
                    IPPROTO_TCP as u64
                };
                if protocol != expected {
                    return error(EPROTONOSUPPORT);
                }
            }
            let nonblocking = raw_type & SOCK_NONBLOCK != 0;
            let cloexec = raw_type & SOCK_CLOEXEC != 0;
            match services.socket(datagram, nonblocking, cloexec) {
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
            if args[1] != 0 || args[2] != 0 {
                if let Err(errno) = write_sockaddr_output(bounds, services, args[1], args[2], peer) {
                    services.close_fd(new_fd);
                    return error(errno);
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
            if flags != 0 && flags != MSG_NOSIGNAL {
                return error(EINVAL);
            }
            let data = match copy_user_data(bounds, services, address, count) {
                Ok(data) => data,
                Err(errno) => return error(errno),
            };
            let destination = if args[4] != 0 {
                match copy_user_sockaddr(bounds, services, args[4], args[5]) {
                    Ok(address) => Some(address),
                    Err(errno) => return error(errno),
                }
            } else {
                None
            };
            match services.socket_send(fd, &data, destination) {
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
            if count == 0 {
                return Outcome::Return(0);
            }
            if !buffer_ok(bounds, services, address, count, true) {
                return error(EFAULT);
            }
            let mut buffer = alloc::vec![0u8; count as usize];
            let (bytes, source) = match services.socket_recv(fd, &mut buffer) {
                Ok(result) => result,
                Err(errno) => return error(errno),
            };
            if bytes > 0 && !services.write_user_bytes(address, &buffer[..bytes]) {
                return error(EFAULT);
            }
            if args[4] != 0 || args[5] != 0 {
                if let Err(errno) = write_sockaddr_output(bounds, services, args[4], args[5], source) {
                    return error(errno);
                }
            }
            Outcome::Return(bytes as i64)
        }
        SYS_SENDMSG => {
            let fd = args[0];
            let message = args[1];
            let flags = args[2];
            if services.fd_kind(fd) != FdKind::Socket {
                return error(if services.fd_kind(fd) == FdKind::Closed { EBADF } else { ENOTSOCK });
            }
            if flags != 0 && flags != MSG_NOSIGNAL {
                return error(EINVAL);
            }
            let header = match copy_user_msghdr(bounds, services, message, false) {
                Ok(header) => header,
                Err(errno) => return error(errno),
            };
            if header.control != 0 && header.controllen != 0 {
                return error(EOPNOTSUPP);
            }
            let destination = if header.name != 0 {
                match copy_user_sockaddr(bounds, services, header.name, header.namelen as u64) {
                    Ok(address) => Some(address),
                    Err(errno) => return error(errno),
                }
            } else {
                None
            };
            let mut iovs = [(0u64, 0u64); MAX_IOV];
            let iov_count = match read_iovs(bounds, services, header.iov, header.iovlen, &mut iovs) {
                Ok(count) => count,
                Err(errno) => return error(errno),
            };
            let data = match gather_iov_data(bounds, services, &iovs, iov_count) {
                Ok(data) => data,
                Err(errno) => return error(errno),
            };
            match services.socket_send(fd, &data, destination) {
                Ok(bytes) => Outcome::Return(bytes as i64),
                Err(errno) => error(errno),
            }
        }
        SYS_RECVMSG => {
            let fd = args[0];
            let message = args[1];
            let flags = args[2];
            if services.fd_kind(fd) != FdKind::Socket {
                return error(if services.fd_kind(fd) == FdKind::Closed { EBADF } else { ENOTSOCK });
            }
            if flags != 0 {
                return error(EINVAL);
            }
            let header = match copy_user_msghdr(bounds, services, message, true) {
                Ok(header) => header,
                Err(errno) => return error(errno),
            };
            let mut iovs = [(0u64, 0u64); MAX_IOV];
            let iov_count = match read_iovs(bounds, services, header.iov, header.iovlen, &mut iovs) {
                Ok(count) => count,
                Err(errno) => return error(errno),
            };
            let mut total = 0u64;
            for &(base, length) in &iovs[..iov_count] {
                total = match total.checked_add(length) {
                    Some(value) if value <= MAX_IO_BYTES => value,
                    _ => return error(EINVAL),
                };
                if length > 0 && !buffer_ok(bounds, services, base, length, true) {
                    return error(EFAULT);
                }
            }
            let mut data = alloc::vec![0u8; total as usize];
            let (amount, source) = match services.socket_recv(fd, &mut data) {
                Ok(result) => result,
                Err(errno) => return error(errno),
            };
            if let Err(errno) = scatter_iov_data(bounds, services, &iovs, iov_count, &data[..amount]) {
                return error(errno);
            }
            if header.name != 0 && header.namelen > 0 {
                if let Some(source) = source {
                    let raw = source.encode();
                    let capacity = (header.namelen as usize).min(SOCKADDR_IN_SIZE);
                    if !buffer_ok(bounds, services, header.name, capacity as u64, true) {
                        return error(EFAULT);
                    }
                    if !services.write_user_bytes(header.name, &raw[..capacity]) {
                        return error(EFAULT);
                    }
                }
            }
            let namelen = if source.is_some() {
                SOCKADDR_IN_SIZE as u32
            } else {
                0u32
            };
            if !services.write_user_bytes(message + 8, &namelen.to_le_bytes())
                || !services.write_user_bytes(message + 40, &0u64.to_le_bytes())
                || !services.write_user_bytes(message + 48, &0i32.to_le_bytes())
            {
                return error(EFAULT);
            }
            Outcome::Return(amount as i64)
        }
        SYS_SHUTDOWN => {
            let fd = args[0];
            if services.fd_kind(fd) != FdKind::Socket {
                return error(if services.fd_kind(fd) == FdKind::Closed { EBADF } else { ENOTSOCK });
            }
            let how = args[1] as u32 as i32;
            match services.socket_shutdown(fd, how) {
                Ok(()) => Outcome::Return(0),
                Err(errno) => error(errno),
            }
        }
        SYS_GETSOCKNAME => {
            let fd = args[0];
            if services.fd_kind(fd) != FdKind::Socket {
                return error(if services.fd_kind(fd) == FdKind::Closed { EBADF } else { ENOTSOCK });
            }
            let address = match services.socket_getsockname(fd) {
                Ok(address) => address,
                Err(errno) => return error(errno),
            };
            match write_sockaddr_output(bounds, services, args[1], args[2], Some(address)) {
                Ok(()) => Outcome::Return(0),
                Err(errno) => error(errno),
            }
        }
        SYS_GETPEERNAME => {
            let fd = args[0];
            if services.fd_kind(fd) != FdKind::Socket {
                return error(if services.fd_kind(fd) == FdKind::Closed { EBADF } else { ENOTSOCK });
            }
            let address = match services.socket_getpeername(fd) {
                Ok(address) => address,
                Err(errno) => return error(errno),
            };
            match write_sockaddr_output(bounds, services, args[1], args[2], Some(address)) {
                Ok(()) => Outcome::Return(0),
                Err(errno) => error(errno),
            }
        }
        SYS_SOCKETPAIR => {
            let domain = args[0];
            let protocol = args[2];
            let pair_address = args[3];
            if domain != AF_UNIX as u64 {
                return error(EAFNOSUPPORT);
            }
            if args[1] > u32::MAX as u64 {
                return error(EINVAL);
            }
            let raw_type = args[1] as u32;
            if raw_type & !(0x0F | SOCK_NONBLOCK | SOCK_CLOEXEC) != 0 {
                return error(EINVAL);
            }
            let datagram = match raw_type & 0x0F {
                SOCK_STREAM => false,
                SOCK_DGRAM => true,
                _ => return error(ESOCKTNOSUPPORT),
            };
            if protocol != 0 {
                return error(EPROTONOSUPPORT);
            }
            if pair_address == 0
                || !buffer_ok(bounds, services, pair_address, 8, true)
            {
                return error(EFAULT);
            }
            let (first, second) = match services.socketpair(
                datagram,
                raw_type & SOCK_NONBLOCK != 0,
                raw_type & SOCK_CLOEXEC != 0,
            ) {
                Ok(pair) => pair,
                Err(errno) => return error(errno),
            };
            let mut raw = [0u8; 8];
            raw[0..4].copy_from_slice(&(first as i32).to_le_bytes());
            raw[4..8].copy_from_slice(&(second as i32).to_le_bytes());
            if !services.write_user_bytes(pair_address, &raw) {
                services.close_fd(first);
                services.close_fd(second);
                return error(EFAULT);
            }
            Outcome::Return(0)
        }
        SYS_SETSOCKOPT => {
            let fd = args[0];
            if services.fd_kind(fd) != FdKind::Socket {
                return error(if services.fd_kind(fd) == FdKind::Closed { EBADF } else { ENOTSOCK });
            }
            let level = args[1] as u32 as i32;
            let name = args[2] as u32 as i32;
            let value_address = args[3];
            let length = args[4];
            if length < 4 {
                return error(EINVAL);
            }
            if !buffer_ok(bounds, services, value_address, 4, false) {
                return error(EFAULT);
            }
            let mut raw = [0u8; 4];
            if !services.read_user_bytes(value_address, &mut raw) {
                return error(EFAULT);
            }
            let value = i32::from_le_bytes(raw);
            match services.socket_setsockopt(fd, level, name, value) {
                Ok(()) => Outcome::Return(0),
                Err(errno) => error(errno),
            }
        }
        SYS_GETSOCKOPT => {
            let fd = args[0];
            if services.fd_kind(fd) != FdKind::Socket {
                return error(if services.fd_kind(fd) == FdKind::Closed { EBADF } else { ENOTSOCK });
            }
            let level = args[1] as u32 as i32;
            let name = args[2] as u32 as i32;
            let value_address = args[3];
            let length_address = args[4];
            if length_address == 0 || !buffer_ok(bounds, services, length_address, 4, true) {
                return error(EFAULT);
            }
            let mut length_raw = [0u8; 4];
            if !services.read_user_bytes(length_address, &mut length_raw) {
                return error(EFAULT);
            }
            let capacity = u32::from_le_bytes(length_raw);
            if capacity < 4 {
                return error(EINVAL);
            }
            if !buffer_ok(bounds, services, value_address, 4, true) {
                return error(EFAULT);
            }
            let value = match services.socket_getsockopt(fd, level, name) {
                Ok(value) => value,
                Err(errno) => return error(errno),
            };
            if !services.write_user_bytes(value_address, &value.to_le_bytes())
                || !services.write_user_bytes(length_address, &4u32.to_le_bytes())
            {
                return error(EFAULT);
            }
            Outcome::Return(0)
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
            if flags & CLONE_SETTLS != 0
                || flags & CLONE_THREAD_REQUIRED != CLONE_THREAD_REQUIRED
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
            let tid = match services.clone_thread(flags, child_stack, parent_tid, args[3], args[4]) {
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
            if operation & !FUTEX_PRIVATE_FLAG == FUTEX_WAIT {
                if !buffer_ok(bounds, services, address, 4, false) {
                    return error(EFAULT);
                }
                match services.futex_wait(address, value, args[3]) {
                    Ok(()) => Outcome::Return(0),
                    Err(errno) => error(errno),
                }
            } else if operation & !FUTEX_PRIVATE_FLAG == FUTEX_WAKE {
                match services.futex_wake(address, value) {
                    Ok(count) => Outcome::Return(count as i64),
                    Err(errno) => error(errno),
                }
            } else {
                error(ENOSYS)
            }
        }
        SYS_ANGEL_HTTPS_GET => {
            let url_address = args[0];
            let address = args[1];
            let count = args[2];
            if count > MAX_IO_BYTES {
                return error(EINVAL);
            }
            if count > 0 && !buffer_ok(bounds, services, address, count, true) {
                return error(EFAULT);
            }
            let mut url_buffer = [0u8; PATH_MAX + 1];
            let length = match copy_user_path(bounds, services, url_address, &mut url_buffer) {
                Ok(length) => length,
                Err(errno) => return error(errno),
            };
            let Ok(url) = core::str::from_utf8(&url_buffer[..length]) else {
                return error(EINVAL);
            };
            match services.https_get(url, address, count) {
                Ok(bytes) => Outcome::Return(bytes as i64),
                Err(errno) => error(errno),
            }
        }
        SYS_EXIT | SYS_EXIT_GROUP => Outcome::Exit(args[0] as i32),
        _ => error(ENOSYS),
    }
}
