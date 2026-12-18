// Part 4 host checks: execve argument copying and close-on-exec, console
// termios/ioctl and fstat isatty behavior, AF_INET SOCK_STREAM dispatch and
// non-blocking EAGAIN, and the pure TCP state machine transitions.

#![allow(dead_code)]

#[path = "../kernel/src/linux_syscall.rs"]
mod linux_syscall;

#[path = "../kernel/src/net/tcp_core.rs"]
mod tcp_core;

use linux_syscall::{
    ExecImage, FdKind, FdTable, Outcome, Services, SockAddrIn, Stat, Termios, UserBounds,
    AF_INET, AF_INET6, AF_UNIX, E2BIG, EACCES, EAFNOSUPPORT, EAGAIN, EBADF, EFAULT,
    EINVAL, EMFILE, ENOENT, ENOEXEC, ENOSYS, ENOTTY, ENOTSOCK, EPROTONOSUPPORT,
    ESOCKTNOSUPPORT, EINPROGRESS, IPPROTO_TCP, MAX_EXEC_ARGS, MAX_EXEC_ARG_BYTES, O_CLOEXEC,
    O_NONBLOCK, OPOST, ONLCR, SOCK_CLOEXEC, SOCK_DGRAM, SOCK_NONBLOCK, SOCK_STREAM, SYS_ACCEPT,
    SYS_BIND, SYS_CONNECT, SYS_EXECVE, SYS_FSTAT, SYS_IOCTL, SYS_LISTEN, SYS_RECVFROM,
    SYS_SENDTO, SYS_SOCKET, TCGETS, TCSETS, TCSETSW, TERMIOS_SIZE,
};
use tcp_core::{
    State, FLAG_ACK, FLAG_FIN, FLAG_PSH, FLAG_RST, FLAG_SYN, MAX_PAYLOAD,
};

const USER_BASE: u64 = 0x0000_0080_0000_0000;
const USER_LIMIT: u64 = USER_BASE + 0x0010_0000;
const MEMORY_SIZE: usize = 0x10000;
const S_IFMT: u32 = 0o170000;
const S_IFCHR: u32 = 0o020000;
const S_IFSOCK: u32 = 0o140000;

const PATH_OFFSET: usize = 0x40;
const DATA_OFFSET: usize = 0x400;
const TABLE_ONE: usize = 0x800;
const TABLE_TWO: usize = 0xa00;
const ADDR_ONE: usize = 0xc00;
const ADDR_TWO: usize = 0xc40;

#[derive(Clone)]
struct FakeSocket {
    datagram: bool,
    nonblocking: bool,
    cloexec: bool,
    listening: bool,
    backlog: u32,
    bound: Option<([u8; 4], u16)>,
    connected: Option<([u8; 4], u16)>,
    sent: Vec<u8>,
    incoming: Vec<u8>,
    peer: Option<SockAddrIn>,
}

struct Fake {
    bounds: UserBounds,
    memory: Vec<u8>,
    fds: FdTable,
    termios: Termios,
    sockets: Vec<FakeSocket>,
    exec_error: Option<i64>,
    exec_image: ExecImage,
    exec_calls: usize,
    exec_path: String,
    exec_argv: Vec<Vec<u8>>,
    exec_envp: Vec<Vec<u8>>,
    close_cloexec_calls: usize,
    close_cloexec_mask: u32,
}

impl Fake {
    fn new() -> Self {
        Self {
            bounds: UserBounds {
                base: USER_BASE,
                limit: USER_LIMIT,
            },
            memory: vec![0u8; MEMORY_SIZE],
            fds: FdTable::console(),
            termios: Termios::console(),
            sockets: Vec::new(),
            exec_error: None,
            exec_image: ExecImage {
                entry: 0x401000,
                stack: USER_BASE + 0x7000,
            },
            exec_calls: 0,
            exec_path: String::new(),
            exec_argv: Vec::new(),
            exec_envp: Vec::new(),
            close_cloexec_calls: 0,
            close_cloexec_mask: 0,
        }
    }

    fn address(&self, offset: usize) -> u64 {
        USER_BASE + offset as u64
    }

    fn put_bytes(&mut self, offset: usize, bytes: &[u8]) {
        self.memory[offset..offset + bytes.len()].copy_from_slice(bytes);
    }

    fn put_u64(&mut self, offset: usize, value: u64) {
        self.put_bytes(offset, &value.to_le_bytes());
    }

    fn put_u32(&mut self, offset: usize, value: u32) {
        self.put_bytes(offset, &value.to_le_bytes());
    }

    fn put_cstr(&mut self, offset: usize, text: &str) -> u64 {
        self.put_bytes(offset, text.as_bytes());
        self.put_bytes(offset + text.len(), &[0]);
        self.address(offset)
    }

    fn put_sockaddr(&mut self, offset: usize, family: u16, port: u16, ip: [u8; 4]) -> u64 {
        let mut raw = [0u8; 16];
        raw[0..2].copy_from_slice(&family.to_le_bytes());
        raw[2..4].copy_from_slice(&port.to_be_bytes());
        raw[4..8].copy_from_slice(&ip);
        self.put_bytes(offset, &raw);
        self.address(offset)
    }

    fn call(&mut self, number: u64, args: [u64; 6]) -> Outcome {
        linux_syscall::dispatch(number, args, self.bounds, self)
    }

    fn exec_path(&mut self) -> u64 {
        self.put_cstr(PATH_OFFSET, "/system/bin/linux-probe-child")
    }
}

impl Services for Fake {
    fn mapped_user_range(&mut self, address: u64, length: u64, _writable: bool) -> bool {
        let Some(end) = address.checked_add(length) else {
            return false;
        };
        address >= USER_BASE && end <= USER_BASE + self.memory.len() as u64
    }

    fn read_user_bytes(&mut self, address: u64, out: &mut [u8]) -> bool {
        let Some(start) = address.checked_sub(USER_BASE) else {
            return false;
        };
        let Ok(start) = usize::try_from(start) else {
            return false;
        };
        let Some(end) = start.checked_add(out.len()) else {
            return false;
        };
        let Some(source) = self.memory.get(start..end) else {
            return false;
        };
        out.copy_from_slice(source);
        true
    }

    fn write_user_bytes(&mut self, address: u64, input: &[u8]) -> bool {
        let Some(start) = address.checked_sub(USER_BASE) else {
            return false;
        };
        let Ok(start) = usize::try_from(start) else {
            return false;
        };
        let Some(end) = start.checked_add(input.len()) else {
            return false;
        };
        let Some(target) = self.memory.get_mut(start..end) else {
            return false;
        };
        target.copy_from_slice(input);
        true
    }

    fn console_write(&mut self, _address: u64, length: u64) -> Result<u64, i64> {
        Ok(length)
    }

    fn console_read(&mut self, _address: u64, _length: u64) -> Result<u64, i64> {
        Err(EAGAIN)
    }

    fn fd_kind(&mut self, fd: u64) -> FdKind {
        self.fds.kind(fd)
    }

    fn fd_flags(&mut self, fd: u64) -> u32 {
        self.fds.flags(fd)
    }

    fn fd_offset(&mut self, fd: u64) -> u64 {
        self.fds.offset(fd)
    }

    fn fd_set_offset(&mut self, fd: u64, offset: u64) -> bool {
        self.fds.set_offset(fd, offset)
    }

    fn open_file(&mut self, _path: &str, _flags: u32, _mode: u32) -> Result<u64, i64> {
        Err(ENOSYS)
    }

    fn close_fd(&mut self, fd: u64) -> bool {
        self.fds.close(fd)
    }

    fn file_read(
        &mut self,
        _fd: u64,
        _offset: u64,
        _address: u64,
        _count: u64,
    ) -> Result<u64, i64> {
        Err(EBADF)
    }

    fn file_write(
        &mut self,
        _fd: u64,
        _offset: u64,
        _address: u64,
        _count: u64,
    ) -> Result<u64, i64> {
        Err(EBADF)
    }

    fn file_size(&mut self, _fd: u64) -> Result<u64, i64> {
        Err(EBADF)
    }

    fn fstat(&mut self, fd: u64) -> Result<Stat, i64> {
        match self.fds.kind(fd) {
            FdKind::Closed => Err(EBADF),
            FdKind::ConsoleIn | FdKind::ConsoleOut => Ok(Stat {
                mode: S_IFCHR | 0o600,
                nlink: 1,
                ..Stat::default()
            }),
            FdKind::Socket => Ok(Stat {
                mode: S_IFSOCK | 0o600,
                nlink: 1,
                ..Stat::default()
            }),
            FdKind::File => Err(EBADF),
        }
    }

    fn stat_at(&mut self, _dirfd: u64, _path: &str, _flags: u32) -> Result<Stat, i64> {
        Err(ENOSYS)
    }

    fn unlink_path(&mut self, _path: &str) -> Result<(), i64> {
        Err(ENOSYS)
    }

    fn mkdir_path(&mut self, _path: &str, _mode: u32) -> Result<(), i64> {
        Err(ENOSYS)
    }

    fn getdents64(&mut self, _fd: u64, _address: u64, _count: u64) -> Result<u64, i64> {
        Err(EINVAL)
    }

    fn mmap(&mut self, _length: u64, _prot: u64) -> Result<u64, i64> {
        Err(ENOSYS)
    }

    fn munmap(&mut self, _address: u64, _length: u64) -> Result<(), i64> {
        Err(EINVAL)
    }

    fn clock_gettime(&mut self, _clock: u8) -> Result<linux_syscall::TimeSpec, i64> {
        Ok(linux_syscall::TimeSpec::default())
    }

    fn nanosleep(&mut self, _seconds: u64, _nanoseconds: u64) -> Result<(), i64> {
        Ok(())
    }

    fn getpid(&mut self) -> u64 {
        7
    }

    fn brk(&mut self, requested: u64) -> u64 {
        requested
    }

    fn termios(&mut self) -> Result<Termios, i64> {
        Ok(self.termios)
    }

    fn set_termios(&mut self, termios: Termios) -> Result<(), i64> {
        self.termios = termios;
        Ok(())
    }

    fn close_cloexec_fds(&mut self) -> usize {
        self.close_cloexec_calls += 1;
        let mask = self.fds.close_cloexec();
        self.close_cloexec_mask = mask;
        mask.count_ones() as usize
    }

    fn execve(
        &mut self,
        path: &str,
        argv: &[&[u8]],
        envp: &[&[u8]],
    ) -> Result<ExecImage, i64> {
        self.exec_calls += 1;
        self.exec_path = String::from(path);
        self.exec_argv = argv.iter().map(|item| item.to_vec()).collect();
        self.exec_envp = envp.iter().map(|item| item.to_vec()).collect();
        if let Some(errno) = self.exec_error {
            return Err(errno);
        }
        Ok(self.exec_image)
    }

    fn socket(
        &mut self,
        datagram: bool,
        nonblocking: bool,
        cloexec: bool,
    ) -> Result<u64, i64> {
        let id = self.sockets.len();
        self.sockets.push(FakeSocket {
            datagram,
            nonblocking,
            cloexec,
            listening: false,
            backlog: 0,
            bound: None,
            connected: None,
            sent: Vec::new(),
            incoming: Vec::new(),
            peer: None,
        });
        let flags = (if nonblocking { O_NONBLOCK } else { 0 })
            | (if cloexec { O_CLOEXEC } else { 0 });
        self.fds.allocate_socket(flags, id).ok_or(EMFILE)
    }

    fn socket_bind(&mut self, fd: u64, address: [u8; 4], port: u16) -> Result<(), i64> {
        let id = self.fds.socket_id(fd).ok_or(EBADF)?;
        let socket = self.sockets.get_mut(id).ok_or(EBADF)?;
        if socket.bound.is_some() {
            return Err(EINVAL);
        }
        socket.bound = Some((address, port));
        Ok(())
    }

    fn socket_listen(&mut self, fd: u64, backlog: u32) -> Result<(), i64> {
        let id = self.fds.socket_id(fd).ok_or(EBADF)?;
        let socket = self.sockets.get_mut(id).ok_or(EBADF)?;
        socket.listening = true;
        socket.backlog = backlog;
        Ok(())
    }

    fn socket_connect(&mut self, fd: u64, address: [u8; 4], port: u16) -> Result<(), i64> {
        let id = self.fds.socket_id(fd).ok_or(EBADF)?;
        let socket = self.sockets.get_mut(id).ok_or(EBADF)?;
        if socket.nonblocking && socket.connected.is_none() {
            return Err(EINPROGRESS);
        }
        socket.connected = Some((address, port));
        Ok(())
    }

    fn socket_accept(&mut self, fd: u64) -> Result<(u64, Option<SockAddrIn>), i64> {
        let id = self.fds.socket_id(fd).ok_or(EBADF)?;
        let nonblocking = self.sockets.get(id).map(|s| s.nonblocking).unwrap_or(false);
        if nonblocking {
            return Err(EAGAIN);
        }
        let peer = SockAddrIn {
            port: 8080,
            address: [127, 0, 0, 1],
        };
        let child_id = self.sockets.len();
        self.sockets.push(FakeSocket {
            datagram: false,
            nonblocking: false,
            cloexec: false,
            listening: false,
            backlog: 0,
            bound: None,
            connected: Some((peer.address, peer.port)),
            sent: Vec::new(),
            incoming: Vec::new(),
            peer: Some(peer),
        });
        let new_fd = self.fds.allocate_socket(0, child_id).ok_or(EMFILE)?;
        Ok((new_fd, Some(peer)))
    }

    fn socket_send(
        &mut self,
        fd: u64,
        data: &[u8],
        _destination: Option<SockAddrIn>,
    ) -> Result<usize, i64> {
        let id = self.fds.socket_id(fd).ok_or(EBADF)?;
        let socket = self.sockets.get_mut(id).ok_or(EBADF)?;
        socket.sent.extend_from_slice(data);
        Ok(data.len())
    }

    fn socket_recv(
        &mut self,
        fd: u64,
        out: &mut [u8],
    ) -> Result<(usize, Option<SockAddrIn>), i64> {
        let id = self.fds.socket_id(fd).ok_or(EBADF)?;
        let (chunk, peer, nonblocking) = {
            let socket = self.sockets.get_mut(id).ok_or(EBADF)?;
            let amount = out.len().min(socket.incoming.len());
            let chunk: Vec<u8> = socket.incoming.drain(..amount).collect();
            (chunk, socket.peer, socket.nonblocking)
        };
        if chunk.is_empty() {
            if nonblocking {
                return Err(EAGAIN);
            }
            return Ok((0, peer));
        }
        out[..chunk.len()].copy_from_slice(&chunk);
        Ok((chunk.len(), peer))
    }
}

fn setup_exec_tables(fake: &mut Fake) -> (u64, u64, u64) {
    let path = fake.exec_path();
    let arg0 = fake.put_cstr(DATA_OFFSET, "linux-probe-child");
    let arg1 = fake.put_cstr(DATA_OFFSET + 0x40, "--exec-child");
    fake.put_u64(TABLE_ONE, arg0);
    fake.put_u64(TABLE_ONE + 8, arg1);
    fake.put_u64(TABLE_ONE + 16, 0);
    let env0 = fake.put_cstr(DATA_OFFSET + 0x80, "HOME=/");
    let env1 = fake.put_cstr(DATA_OFFSET + 0xc0, "TERM=serial");
    fake.put_u64(TABLE_TWO, env0);
    fake.put_u64(TABLE_TWO + 8, env1);
    fake.put_u64(TABLE_TWO + 16, 0);
    (
        path,
        fake.address(TABLE_ONE),
        fake.address(TABLE_TWO),
    )
}

#[test]
fn execve_copies_argv_envp_and_returns_exec_outcome() {
    let mut fake = Fake::new();
    let (path, argv, envp) = setup_exec_tables(&mut fake);
    let expected_entry = fake.exec_image.entry;
    let expected_stack = fake.exec_image.stack;
    let result = fake.call(SYS_EXECVE, [path, argv, envp, 0, 0, 0]);
    assert_eq!(
        result,
        Outcome::Exec(ExecImage {
            entry: expected_entry,
            stack: expected_stack,
        })
    );
    assert_eq!(result.value(), 0);
    assert_eq!(fake.exec_calls, 1);
    assert_eq!(fake.exec_path, "/system/bin/linux-probe-child");
    assert_eq!(
        fake.exec_argv,
        vec![
            b"linux-probe-child".to_vec(),
            b"--exec-child".to_vec()
        ]
    );
    assert_eq!(
        fake.exec_envp,
        vec![b"HOME=/".to_vec(), b"TERM=serial".to_vec()]
    );
    assert_eq!(fake.close_cloexec_calls, 1);

    // NULL argv/envp tables become empty lists, not errors.
    let mut second = Fake::new();
    let path = second.exec_path();
    let result = fake.call(SYS_EXECVE, [path, 0, 0, 0, 0, 0]);
    assert!(matches!(result, Outcome::Exec(_)));
    assert!(second.exec_argv.is_empty());
    assert!(second.exec_envp.is_empty());
}

#[test]
fn execve_rejects_bad_pointers_and_oversized_tables() {
    let mut fake = Fake::new();
    let path = fake.exec_path();
    let valid_string = fake.put_cstr(DATA_OFFSET, "ok");

    // Path pointer outside the user window or unmapped.
    assert_eq!(
        fake.call(SYS_EXECVE, [0xFFFF_8000_0000_0000, 0, 0, 0, 0, 0]),
        Outcome::Return(-EFAULT)
    );
    assert_eq!(
        fake.call(SYS_EXECVE, [USER_LIMIT, 0, 0, 0, 0, 0]),
        Outcome::Return(-EFAULT)
    );
    // Non-UTF-8 path.
    fake.put_bytes(DATA_OFFSET + 0x200, &[0xff, 0]);
    assert_eq!(
        fake.call(
            SYS_EXECVE,
            [fake.address(DATA_OFFSET + 0x200), 0, 0, 0, 0, 0]
        ),
        Outcome::Return(-EINVAL)
    );

    // Bad argv table pointer.
    let kernel_table = 0xFFFF_8000_0000_0000u64;
    assert_eq!(
        fake.call(SYS_EXECVE, [path, kernel_table, 0, 0, 0, 0]),
        Outcome::Return(-EFAULT)
    );
    // Bad pointer inside the argv table.
    fake.put_u64(TABLE_ONE, USER_LIMIT + 8);
    fake.put_u64(TABLE_ONE + 8, 0);
    assert_eq!(
        fake.call(
            SYS_EXECVE,
            [path, fake.address(TABLE_ONE), 0, 0, 0, 0]
        ),
        Outcome::Return(-EFAULT)
    );
    // Bad envp string pointer.
    fake.put_u64(TABLE_ONE, valid_string);
    fake.put_u64(TABLE_ONE + 8, 0);
    fake.put_u64(TABLE_TWO, 0xFFFF_8000_0000_0000);
    assert_eq!(
        fake.call(
            SYS_EXECVE,
            [path, fake.address(TABLE_ONE), fake.address(TABLE_TWO), 0, 0, 0]
        ),
        Outcome::Return(-EFAULT)
    );

    // No NULL terminator inside the argument limit.
    for index in 0..MAX_EXEC_ARGS {
        fake.put_u64(TABLE_TWO + index * 8, valid_string);
    }
    assert_eq!(
        fake.call(
            SYS_EXECVE,
            [path, fake.address(TABLE_ONE), fake.address(TABLE_TWO), 0, 0, 0]
        ),
        Outcome::Return(-E2BIG)
    );

    // A single string longer than MAX_EXEC_ARG_BYTES without a NUL.
    fake.put_bytes(DATA_OFFSET + 0x300, &[b'a'; MAX_EXEC_ARG_BYTES]);
    fake.put_u64(TABLE_TWO, fake.address(DATA_OFFSET + 0x300));
    fake.put_u64(TABLE_TWO + 8, 0);
    assert_eq!(
        fake.call(
            SYS_EXECVE,
            [path, fake.address(TABLE_ONE), fake.address(TABLE_TWO), 0, 0, 0]
        ),
        Outcome::Return(-E2BIG)
    );
    assert_eq!(fake.exec_calls, 0);
    assert_eq!(fake.close_cloexec_calls, 0);
}

#[test]
fn execve_errors_leave_fds_and_close_on_exec_untouched() {
    let mut fake = Fake::new();
    let path = fake.exec_path();
    assert_eq!(fake.fds.allocate(O_CLOEXEC), Some(3));
    assert_eq!(fake.fds.allocate(0), Some(4));

    for errno in [ENOENT, ENOEXEC, EACCES, E2BIG] {
        fake.exec_error = Some(errno);
        let result = fake.call(SYS_EXECVE, [path, 0, 0, 0, 0, 0]);
        assert_eq!(result, Outcome::Return(-errno));
        assert_eq!(fake.close_cloexec_calls, 0);
        assert_eq!(fake.fds.kind(3), FdKind::File);
        assert_eq!(fake.fds.flags(3) & O_CLOEXEC, O_CLOEXEC);
        assert_eq!(fake.fds.kind(4), FdKind::File);
    }
}

#[test]
fn close_on_exec_closes_marked_files_and_sockets_only() {
    let table = FdTable::console();
    assert_eq!(table.allocate(O_CLOEXEC), Some(3));
    assert_eq!(table.allocate(0), Some(4));
    let mask = table.close_cloexec();
    assert_eq!(mask, 1 << 3);
    assert_eq!(table.kind(3), FdKind::Closed);
    assert_eq!(table.kind(4), FdKind::File);
    assert_eq!(table.flags(4), 0);

    let mut fake = Fake::new();
    let path = fake.exec_path();
    assert_eq!(fake.fds.allocate(0), Some(3));
    assert_eq!(fake.fds.allocate(O_CLOEXEC), Some(4));
    assert_eq!(fake.fds.allocate(O_CLOEXEC), Some(5));
    assert_eq!(fake.fds.allocate_socket(SOCK_CLOEXEC, 0), Some(6));
    assert_eq!(fake.fds.allocate_socket(0, 1), Some(7));

    let result = fake.call(SYS_EXECVE, [path, 0, 0, 0, 0, 0]);
    assert!(matches!(result, Outcome::Exec(_)));
    assert_eq!(fake.close_cloexec_calls, 1);
    assert_eq!(fake.close_cloexec_mask, (1 << 4) | (1 << 5) | (1 << 6));
    for fd in [0, 1, 2] {
        assert_ne!(fake.fds.kind(fd), FdKind::Closed);
    }
    assert_eq!(fake.fds.kind(3), FdKind::File);
    assert_eq!(fake.fds.kind(4), FdKind::Closed);
    assert_eq!(fake.fds.kind(5), FdKind::Closed);
    assert_eq!(fake.fds.kind(6), FdKind::Closed);
    assert_eq!(fake.fds.kind(7), FdKind::Socket);
    assert_eq!(fake.fds.socket_id(7), Some(1));
}

#[test]
fn ioctl_termios_roundtrip_toggles_onlcr_and_rejects_bad_fds() {
    let mut fake = Fake::new();
    let buffer = fake.address(ADDR_ONE);
    assert_eq!(
        fake.call(SYS_IOCTL, [1, TCGETS, buffer, 0, 0, 0]),
        Outcome::Return(0)
    );
    let mut bytes = [0u8; TERMIOS_SIZE];
    bytes.copy_from_slice(&fake.memory[ADDR_ONE..ADDR_ONE + TERMIOS_SIZE]);
    let decoded = Termios::decode(&bytes);
    assert_eq!(decoded.oflag, OPOST | ONLCR);
    assert!(decoded.onlcr());

    // Clear ONLCR through TCSETS (keeping OPOST) and read it back.
    let cleared = Termios {
        oflag: OPOST,
        ..decoded
    }
    .encode();
    fake.put_bytes(ADDR_TWO, &cleared);
    let second = fake.address(ADDR_TWO);
    assert_eq!(
        fake.call(SYS_IOCTL, [2, TCSETS, second, 0, 0, 0]),
        Outcome::Return(0)
    );
    assert!(!fake.termios.onlcr());
    assert_eq!(
        fake.call(SYS_IOCTL, [1, TCGETS, buffer, 0, 0, 0]),
        Outcome::Return(0)
    );
    bytes.copy_from_slice(&fake.memory[ADDR_ONE..ADDR_ONE + TERMIOS_SIZE]);
    assert_eq!(Termios::decode(&bytes).oflag, OPOST);

    // TCSETSW restores ONLCR.
    let restored = Termios::console().encode();
    fake.put_bytes(ADDR_TWO, &restored);
    assert_eq!(
        fake.call(SYS_IOCTL, [1, TCSETSW, second, 0, 0, 0]),
        Outcome::Return(0)
    );
    assert!(fake.termios.onlcr());

    // Unknown request, short/bad buffer, file/socket/closed descriptors.
    assert_eq!(
        fake.call(SYS_IOCTL, [1, 0x1234, buffer, 0, 0, 0]),
        Outcome::Return(-ENOTTY)
    );
    assert_eq!(
        fake.call(SYS_IOCTL, [1, TCGETS, 0xFFFF_8000_0000_0000, 0, 0, 0]),
        Outcome::Return(-EFAULT)
    );
    let file_fd = fake.fds.allocate(0).unwrap();
    assert_eq!(
        fake.call(SYS_IOCTL, [file_fd, TCGETS, buffer, 0, 0, 0]),
        Outcome::Return(-ENOTTY)
    );
    let socket_fd = match fake.call(SYS_SOCKET, [AF_INET as u64, SOCK_STREAM as u64, 0, 0, 0, 0])
    {
        Outcome::Return(fd) => fd as u64,
        other => panic!("socket failed: {other:?}"),
    };
    assert_eq!(
        fake.call(SYS_IOCTL, [socket_fd, TCGETS, buffer, 0, 0, 0]),
        Outcome::Return(-ENOTTY)
    );
    assert_eq!(
        fake.call(SYS_IOCTL, [9, TCGETS, buffer, 0, 0, 0]),
        Outcome::Return(-EBADF)
    );
}

#[test]
fn fstat_reports_console_as_character_device_and_socket_not_tty() {
    let mut fake = Fake::new();
    let stat_address = fake.address(ADDR_ONE);
    assert_eq!(
        fake.call(SYS_FSTAT, [1, stat_address, 0, 0, 0, 0]),
        Outcome::Return(0)
    );
    let mode = u32::from_le_bytes([
        fake.memory[ADDR_ONE + 24],
        fake.memory[ADDR_ONE + 25],
        fake.memory[ADDR_ONE + 26],
        fake.memory[ADDR_ONE + 27],
    ]);
    assert_eq!(mode & S_IFMT, S_IFCHR);

    let socket_fd = match fake.call(SYS_SOCKET, [AF_INET as u64, SOCK_STREAM as u64, 0, 0, 0, 0])
    {
        Outcome::Return(fd) => fd,
        other => panic!("socket failed: {other:?}"),
    };
    assert_eq!(
        fake.call(SYS_FSTAT, [socket_fd as u64, stat_address, 0, 0, 0, 0]),
        Outcome::Return(0)
    );
    let socket_mode = u32::from_le_bytes([
        fake.memory[ADDR_ONE + 24],
        fake.memory[ADDR_ONE + 25],
        fake.memory[ADDR_ONE + 26],
        fake.memory[ADDR_ONE + 27],
    ]);
    assert_eq!(socket_mode & S_IFMT, S_IFSOCK);
    assert_ne!(socket_mode & S_IFMT, S_IFCHR);
}

#[test]
fn socket_domain_type_and_protocol_validation() {
    let mut fake = Fake::new();
    assert_eq!(
        fake.call(SYS_SOCKET, [AF_UNIX as u64, SOCK_STREAM as u64, 0, 0, 0, 0]),
        Outcome::Return(-EAFNOSUPPORT)
    );
    assert_eq!(
        fake.call(
            SYS_SOCKET,
            [AF_INET6 as u64, SOCK_STREAM as u64, 0, 0, 0, 0]
        ),
        Outcome::Return(-EAFNOSUPPORT)
    );
    let dgram_fd = match fake.call(
        SYS_SOCKET,
        [AF_INET as u64, SOCK_DGRAM as u64, 0, 0, 0, 0],
    ) {
        Outcome::Return(fd) => fd as u64,
        other => panic!("dgram socket failed: {other:?}"),
    };
    let dgram_id = fake.fds.socket_id(dgram_fd).unwrap();
    assert!(fake.sockets[dgram_id].datagram);
    assert_eq!(
        fake.call(SYS_SOCKET, [AF_INET as u64, 4, 0, 0, 0, 0]),
        Outcome::Return(-ESOCKTNOSUPPORT)
    );
    assert_eq!(
        fake.call(SYS_SOCKET, [AF_INET as u64, SOCK_STREAM as u64, 99, 0, 0, 0]),
        Outcome::Return(-EPROTONOSUPPORT)
    );
    assert_eq!(
        fake.call(
            SYS_SOCKET,
            [AF_INET as u64, (1u64 << 32) + 1, 0, 0, 0, 0]
        ),
        Outcome::Return(-EINVAL)
    );
    let fd = match fake.call(
        SYS_SOCKET,
        [
            AF_INET as u64,
            (SOCK_STREAM | SOCK_NONBLOCK | SOCK_CLOEXEC) as u64,
            IPPROTO_TCP as u64,
            0,
            0,
            0,
        ],
    ) {
        Outcome::Return(fd) => fd as u64,
        other => panic!("socket failed: {other:?}"),
    };
    let stream_id = fake.fds.socket_id(fd as u64).unwrap();
    assert_eq!(fake.fds.kind(fd as u64), FdKind::Socket);
    assert_eq!(fake.fds.flags(fd as u64) & O_NONBLOCK, O_NONBLOCK);
    assert_eq!(fake.fds.flags(fd as u64) & O_CLOEXEC, O_CLOEXEC);
    assert!(fake.sockets[stream_id].nonblocking);
    assert!(fake.sockets[stream_id].cloexec);
    assert!(!fake.sockets[stream_id].datagram);

    let target = fake.put_sockaddr(ADDR_ONE, AF_INET, 80, [127, 0, 0, 1]);
    assert_eq!(
        fake.call(SYS_CONNECT, [9, target, 16, 0, 0, 0]),
        Outcome::Return(-EBADF)
    );
    assert_eq!(
        fake.call(SYS_CONNECT, [1, target, 16, 0, 0, 0]),
        Outcome::Return(-ENOTSOCK)
    );
    assert_eq!(
        fake.call(SYS_BIND, [1, target, 16, 0, 0, 0]),
        Outcome::Return(-ENOTSOCK)
    );
}

#[test]
fn nonblocking_connect_accept_and_recvfrom_return_eagain() {
    let mut fake = Fake::new();
    let fd = match fake.call(
        SYS_SOCKET,
        [AF_INET as u64, (SOCK_STREAM | SOCK_NONBLOCK) as u64, 0, 0, 0, 0],
    ) {
        Outcome::Return(fd) => fd as u64,
        other => panic!("socket failed: {other:?}"),
    };
    let target = fake.put_sockaddr(ADDR_ONE, AF_INET, 8080, [127, 0, 0, 1]);
    assert_eq!(
        fake.call(SYS_CONNECT, [fd, target, 16, 0, 0, 0]),
        Outcome::Return(-EINPROGRESS)
    );
    assert_eq!(fake.sockets[0].connected, None);
    let buffer = fake.address(DATA_OFFSET);
    assert_eq!(
        fake.call(SYS_RECVFROM, [fd, buffer, 16, 0, 0, 0]),
        Outcome::Return(-EAGAIN)
    );
    assert_eq!(
        fake.call(SYS_ACCEPT, [fd, 0, 0, 0, 0, 0]),
        Outcome::Return(-EAGAIN)
    );
    fake.put_bytes(DATA_OFFSET, b"ping");
    assert_eq!(
        fake.call(SYS_SENDTO, [fd, buffer, 4, 0, 0, 0]),
        Outcome::Return(4)
    );
    assert_eq!(fake.sockets[fake.fds.socket_id(fd).unwrap()].sent, b"ping");
}

#[test]
fn socket_bind_listen_connect_accept_and_data_paths() {
    let mut fake = Fake::new();
    let fd = match fake.call(
        SYS_SOCKET,
        [AF_INET as u64, SOCK_STREAM as u64, 0, 0, 0, 0],
    ) {
        Outcome::Return(fd) => fd as u64,
        other => panic!("socket failed: {other:?}"),
    };
    let socket_id = fake.fds.socket_id(fd).unwrap();
    let target = fake.put_sockaddr(ADDR_ONE, AF_INET, 1234, [127, 0, 0, 1]);
    assert_eq!(
        fake.call(SYS_BIND, [fd, target, 16, 0, 0, 0]),
        Outcome::Return(0)
    );
    assert_eq!(fake.sockets[socket_id].bound, Some(([127, 0, 0, 1], 1234)));
    assert_eq!(
        fake.call(SYS_BIND, [fd, target, 16, 0, 0, 0]),
        Outcome::Return(-EINVAL)
    );
    assert_eq!(
        fake.call(SYS_LISTEN, [fd, 4, 0, 0, 0, 0]),
        Outcome::Return(0)
    );
    assert!(fake.sockets[socket_id].listening);
    assert_eq!(fake.sockets[socket_id].backlog, 4);

    // Address family and length checks happen before the service is called.
    let bad_family = fake.put_sockaddr(ADDR_TWO, 5, 80, [127, 0, 0, 1]);
    assert_eq!(
        fake.call(SYS_CONNECT, [fd, bad_family, 16, 0, 0, 0]),
        Outcome::Return(-EAFNOSUPPORT)
    );
    assert_eq!(
        fake.call(SYS_CONNECT, [fd, target, 8, 0, 0, 0]),
        Outcome::Return(-EINVAL)
    );
    assert_eq!(
        fake.call(SYS_CONNECT, [fd, 0xFFFF_8000_0000_0000, 16, 0, 0, 0]),
        Outcome::Return(-EFAULT)
    );

    let remote = fake.put_sockaddr(ADDR_ONE + 16, AF_INET, 80, [10, 0, 0, 2]);
    assert_eq!(
        fake.call(SYS_CONNECT, [fd, remote, 16, 0, 0, 0]),
        Outcome::Return(0)
    );
    assert_eq!(fake.sockets[socket_id].connected, Some(([10, 0, 0, 2], 80)));

    let peer_address = fake.address(ADDR_TWO);
    let peer_length = fake.address(ADDR_TWO + 16);
    fake.put_u32(ADDR_TWO + 16, 16);
    let accepted = fake.call(
        SYS_ACCEPT,
        [fd, peer_address, peer_length, 0, 0, 0],
    );
    let new_fd = match accepted {
        Outcome::Return(value) => value as u64,
        other => panic!("accept failed: {other:?}"),
    };
    assert_eq!(fake.memory[ADDR_TWO + 2..ADDR_TWO + 4], [0x1f, 0x90]);
    assert_eq!(fake.memory[ADDR_TWO + 4..ADDR_TWO + 8], [127, 0, 0, 1]);
    assert_eq!(
        u32::from_le_bytes([
            fake.memory[ADDR_TWO + 16],
            fake.memory[ADDR_TWO + 17],
            fake.memory[ADDR_TWO + 18],
            fake.memory[ADDR_TWO + 19],
        ]),
        16
    );

    fake.put_bytes(DATA_OFFSET, b"hello");
    assert_eq!(
        fake.call(SYS_SENDTO, [new_fd, fake.address(DATA_OFFSET), 5, 0, 0, 0]),
        Outcome::Return(5)
    );
    let child_socket = fake.fds.socket_id(new_fd).unwrap();
    assert_eq!(fake.sockets[child_socket].sent, b"hello");

    fake.sockets[child_socket].incoming.extend_from_slice(b"world!");
    let buffer = fake.address(DATA_OFFSET + 0x20);
    let source_address = fake.address(ADDR_ONE + 32);
    let source_length = fake.address(ADDR_ONE + 48);
    fake.put_u32(ADDR_ONE + 48, 16);
    assert_eq!(
        fake.call(
            SYS_RECVFROM,
            [new_fd, buffer, 16, 0, source_address, source_length]
        ),
        Outcome::Return(6)
    );
    assert_eq!(&fake.memory[DATA_OFFSET + 0x20..DATA_OFFSET + 0x26], b"world!");
    assert_eq!(fake.memory[ADDR_ONE + 34..ADDR_ONE + 36], [0x1f, 0x90]);
    assert_eq!(
        u32::from_le_bytes([
            fake.memory[ADDR_ONE + 48],
            fake.memory[ADDR_ONE + 49],
            fake.memory[ADDR_ONE + 50],
            fake.memory[ADDR_ONE + 51],
        ]),
        16
    );
    assert_eq!(
        fake.call(SYS_RECVFROM, [new_fd, buffer, 16, 0, 0, 0]),
        Outcome::Return(0)
    );
    assert_eq!(
        fake.call(SYS_SENDTO, [new_fd, 0xFFFF_8000_0000_0000, 3, 0, 0, 0]),
        Outcome::Return(-EFAULT)
    );
    assert_eq!(
        fake.call(SYS_SENDTO, [new_fd, fake.address(DATA_OFFSET), 3, 1, 0, 0]),
        Outcome::Return(-EINVAL)
    );
}

#[test]
fn tcp_core_active_and_passive_transitions() {
    let mut active = tcp_core::SocketCore::new();
    assert_eq!(active.state, State::Created);
    active.set_local_port([10, 0, 0, 2], 40000);
    assert_eq!(active.connect([10, 0, 0, 1], 80, 1000), Ok(()));
    assert_eq!(active.state, State::SynSent);
    assert_eq!(active.send_seq, 1000);
    assert!(!active.on_synack(500, 2000, 4096));
    assert!(active.on_synack(500, 1001, 4096));
    assert_eq!(active.state, State::Established);
    assert!(active.is_connected());
    assert_eq!(active.send_seq, 1001);
    assert_eq!(active.recv_seq, 501);
    assert_eq!(active.peer_window, 4096);
    assert!(active.on_data(501, 5));
    assert_eq!(active.recv_seq, 506);
    assert!(!active.on_data(510, 3), "out-of-order data is rejected");
    assert!(active.on_fin(506));
    assert_eq!(active.state, State::CloseWait);
    assert_eq!(active.recv_seq, 507);
    active.on_rst();
    assert_eq!(active.state, State::Closed);
    assert_eq!(active.error, Some(linux_syscall::ECONNRESET));

    let mut refused = tcp_core::SocketCore::new();
    refused.set_local_port([10, 0, 0, 2], 40001);
    assert_eq!(refused.connect([10, 0, 0, 1], 80, 77), Ok(()));
    refused.on_rst();
    assert_eq!(refused.state, State::Closed);
    assert_eq!(refused.error, Some(linux_syscall::ECONNREFUSED));

    let mut listener = tcp_core::SocketCore::new();
    assert_eq!(listener.bind([10, 0, 0, 2], 8080), Ok(()));
    assert_eq!(listener.state, State::Bound);
    assert_eq!(listener.listen(), Ok(()));
    assert_eq!(listener.state, State::Listening);
    assert!(listener.connect([10, 0, 0, 1], 80, 1).is_err());

    let mut child = tcp_core::SocketCore::child_for_syn(
        [10, 0, 0, 2],
        8080,
        [10, 0, 0, 1],
        50000,
        5000,
        9000,
    );
    assert_eq!(child.state, State::SynReceived);
    assert_eq!(child.recv_seq, 5001);
    assert_eq!(child.send_seq, 9000);
    assert!(!child.on_ack(1), "wrong ACK number is rejected");
    assert!(child.on_ack(9001));
    assert_eq!(child.state, State::Established);
    assert!(child.accepted_ready);
    assert_eq!(child.send_seq, 9001);
    assert_eq!(child.remote_port, 50000);
    assert_eq!(child.remote_ip, [10, 0, 0, 1]);

    let mut invalid = tcp_core::SocketCore::new();
    assert_eq!(invalid.bind([10, 0, 0, 2], 80), Ok(()));
    assert!(invalid.bind([10, 0, 0, 2], 81).is_err());
}

#[test]
fn tcp_core_codec_and_flags_roundtrip() {
    let source = [192, 168, 1, 2];
    let destination = [192, 168, 9, 3];
    let mut packet = [0u8; 128];
    let payload = b"hello tcp";
    let length = tcp_core::build_segment(
        &mut packet,
        40000,
        80,
        1234,
        5678,
        FLAG_PSH | FLAG_ACK,
        tcp_core::DEFAULT_WINDOW,
        payload,
        source,
        destination,
    )
    .expect("segment fits");
    assert_eq!(length, tcp_core::HEADER_LEN + payload.len());
    assert!(tcp_core::verify_checksum(source, destination, &packet[..length]));
    let mut corrupted = packet;
    corrupted[tcp_core::HEADER_LEN] ^= 0xff;
    assert!(!tcp_core::verify_checksum(
        source,
        destination,
        &corrupted[..length]
    ));
    let parsed = tcp_core::parse_segment(&packet[..length]).expect("valid segment");
    assert_eq!(parsed.source_port, 40000);
    assert_eq!(parsed.destination_port, 80);
    assert_eq!(parsed.sequence, 1234);
    assert_eq!(parsed.acknowledgement, 5678);
    assert_eq!(parsed.flags, FLAG_PSH | FLAG_ACK);
    assert_eq!(parsed.window, tcp_core::DEFAULT_WINDOW);
    assert_eq!(parsed.payload, payload);
    assert!(tcp_core::parse_segment(&packet[..tcp_core::HEADER_LEN - 1]).is_none());

    let flags = [FLAG_SYN, FLAG_SYN | FLAG_ACK, FLAG_FIN | FLAG_ACK, FLAG_RST];
    for value in flags {
        let mut small = [0u8; 64];
        let size = tcp_core::build_segment(
            &mut small,
            1,
            2,
            3,
            4,
            value,
            1024,
            &[],
            source,
            destination,
        )
        .unwrap();
        let parsed = tcp_core::parse_segment(&small[..size]).unwrap();
        assert_eq!(parsed.flags, value);
        assert!(parsed.payload.is_empty());
    }

    let too_long = vec![0u8; MAX_PAYLOAD + 1];
    let mut buffer = vec![0u8; MAX_PAYLOAD + tcp_core::HEADER_LEN + 1];
    assert!(tcp_core::build_segment(
        &mut buffer,
        1,
        2,
        3,
        4,
        FLAG_ACK,
        100,
        &too_long,
        source,
        destination,
    )
    .is_none());
}
