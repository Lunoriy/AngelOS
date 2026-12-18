// Host checks for the Linux socket syscall ABI: every call from socket(41) to
// getsockopt(55), read/write on socket descriptors, sendmsg/recvmsg iovecs,
// poll/select wait loops and timeouts, and error mapping.

#![allow(dead_code)]

#[path = "../kernel/src/linux_syscall.rs"]
mod linux_syscall;

use linux_syscall::{
    dispatch, FdKind, FdTable, Outcome, Services, SockAddrIn, Stat, TimeSpec, UserBounds,
    AF_INET, AF_INET6, AF_UNIX, EADDRINUSE, EAFNOSUPPORT, EAGAIN, EALREADY, EBADF,
    EDESTADDRREQ, EFAULT, EINPROGRESS, EINVAL, EISCONN, EMFILE, ENOPROTOOPT,
    ENOSYS, ENOTCONN, ENOTSOCK, EOPNOTSUPP, EPIPE, EPROTONOSUPPORT, ESOCKTNOSUPPORT, IPPROTO_TCP,
    IPPROTO_UDP, MAX_IO_BYTES, MAX_POLL_FDS, MSG_NOSIGNAL, O_CLOEXEC, O_NONBLOCK, POLLERR,
    POLLHUP, POLLIN, POLLNVAL, POLLOUT, SHUT_RD, SHUT_RDWR, SHUT_WR, SO_BROADCAST, SO_ERROR,
    SO_KEEPALIVE, SO_RCVBUF, SO_REUSEADDR, SO_SNDBUF, SO_TYPE, SOCK_CLOEXEC, SOCK_DGRAM,
    SOCK_NONBLOCK, SOCK_STREAM, SOL_SOCKET, SYS_ACCEPT, SYS_BIND, SYS_CLOSE, SYS_CONNECT,
    SYS_GETPEERNAME, SYS_GETSOCKNAME, SYS_GETSOCKOPT, SYS_LISTEN, SYS_POLL, SYS_READ, SYS_RECVFROM,
    SYS_RECVMSG, SYS_SELECT, SYS_SENDMSG, SYS_SENDTO, SYS_SETSOCKOPT, SYS_SHUTDOWN, SYS_SOCKET,
    SYS_SOCKETPAIR, SYS_WRITE, TCP_NODELAY,
};
use std::collections::VecDeque;

const USER_BASE: u64 = 0x0000_0080_0000_0000;
const MEMORY_SIZE: usize = 0x1000;
const USER_LIMIT: u64 = USER_BASE + MEMORY_SIZE as u64;
const LOCAL_IP: [u8; 4] = [10, 0, 2, 15];
const PEER_IP: [u8; 4] = [10, 0, 2, 2];

const DATA: usize = 0x100;
const DATA2: usize = 0x180;
const SRC_DATA: usize = 0x200;
const ADDR: usize = 0x280;
const ADDR_B: usize = 0x2a0;
const ADDR_C: usize = 0x2c0;
const VALUE: usize = 0x300;
const LENGTH: usize = 0x320;
const POLLFDS: usize = 0x340;
const READ_SET: usize = 0x400;
const WRITE_SET: usize = 0x440;
const EXCEPT_SET: usize = 0x480;
const TIMEOUT: usize = 0x4c0;
const IOV: usize = 0x500;
const MSG: usize = 0x540;
const PAIR_FDS: usize = 0x5a0;
const NAME_OUT: usize = 0x600;
const OUT_ONE: usize = 0x640;
const OUT_TWO: usize = 0x680;

const S_IFCHR: u32 = 0o020000;

fn addr(offset: usize) -> u64 {
    USER_BASE + offset as u64
}

#[derive(Clone)]
struct FakeSocket {
    datagram: bool,
    nonblocking: bool,
    listening: bool,
    connected: bool,
    connecting: bool,
    bound: Option<SockAddrIn>,
    peer: Option<SockAddrIn>,
    pending_peer: Option<SockAddrIn>,
    sent: Vec<u8>,
    last_destination: Option<SockAddrIn>,
    incoming: VecDeque<(Vec<u8>, Option<SockAddrIn>)>,
    accept_queue: VecDeque<SockAddrIn>,
    backlog: u32,
    pair_peer: Option<usize>,
    read_shutdown: bool,
    write_shutdown: bool,
    peer_write_closed: bool,
    peer_closed: bool,
    error: Option<i32>,
    options: Vec<(i32, i32, i32)>,
}

impl FakeSocket {
    fn new(datagram: bool, nonblocking: bool) -> Self {
        Self {
            datagram,
            nonblocking,
            listening: false,
            connected: false,
            connecting: false,
            bound: None,
            peer: None,
            pending_peer: None,
            sent: Vec::new(),
            last_destination: None,
            incoming: VecDeque::new(),
            accept_queue: VecDeque::new(),
            backlog: 1,
            pair_peer: None,
            read_shutdown: false,
            write_shutdown: false,
            peer_write_closed: false,
            peer_closed: false,
            error: None,
            options: Vec::new(),
        }
    }

    fn option(&self, level: i32, name: i32) -> Option<i32> {
        self.options
            .iter()
            .find(|(l, n, _)| *l == level && *n == name)
            .map(|(_, _, v)| *v)
    }

    fn set_option_value(&mut self, level: i32, name: i32, value: i32) {
        if let Some(entry) = self
            .options
            .iter_mut()
            .find(|(l, n, _)| *l == level && *n == name)
        {
            entry.2 = value;
        } else {
            self.options.push((level, name, value));
        }
    }
}

struct Fake {
    memory: Vec<u8>,
    fds: FdTable,
    sockets: Vec<Option<FakeSocket>>,
    now_ms: u64,
    wait_ticks: usize,
    poll_calls: usize,
    inject_on_tick: Option<(u64, u64, Vec<u8>, Option<SockAddrIn>)>,
    next_ephemeral: u16,
    fail_wait_tick: Option<i64>,
}

impl Fake {
    fn new() -> Self {
        Self {
            memory: vec![0u8; MEMORY_SIZE],
            fds: FdTable::console(),
            sockets: Vec::new(),
            now_ms: 0,
            wait_ticks: 0,
            poll_calls: 0,
            inject_on_tick: None,
            next_ephemeral: 40000,
            fail_wait_tick: None,
        }
    }

    fn bounds(&self) -> UserBounds {
        UserBounds {
            base: USER_BASE,
            limit: USER_LIMIT,
        }
    }

    fn call(&mut self, number: u64, args: [u64; 6]) -> Outcome {
        dispatch(number, args, self.bounds(), self)
    }

    fn put(&mut self, offset: usize, data: &[u8]) {
        self.memory[offset..offset + data.len()].copy_from_slice(data);
    }

    fn put_u32(&mut self, offset: usize, value: u32) {
        self.put(offset, &value.to_le_bytes());
    }

    fn put_u64(&mut self, offset: usize, value: u64) {
        self.put(offset, &value.to_le_bytes());
    }

    fn put_i64(&mut self, offset: usize, value: i64) {
        self.put(offset, &value.to_le_bytes());
    }

    fn put_i32(&mut self, offset: usize, value: i32) {
        self.put(offset, &value.to_le_bytes());
    }

    fn put_i16(&mut self, offset: usize, value: i16) {
        self.put(offset, &value.to_le_bytes());
    }

    fn bytes(&self, offset: usize, length: usize) -> Vec<u8> {
        self.memory[offset..offset + length].to_vec()
    }

    fn get_u32(&self, offset: usize) -> u32 {
        u32::from_le_bytes(self.bytes(offset, 4).try_into().unwrap())
    }

    fn get_i32(&self, offset: usize) -> i32 {
        i32::from_le_bytes(self.bytes(offset, 4).try_into().unwrap())
    }

    fn get_i16(&self, offset: usize) -> i16 {
        i16::from_le_bytes(self.bytes(offset, 2).try_into().unwrap())
    }

    fn put_sockaddr(&mut self, offset: usize, port: u16, address: [u8; 4]) {
        let mut raw = [0u8; 16];
        raw[0..2].copy_from_slice(&AF_INET.to_le_bytes());
        raw[2..4].copy_from_slice(&port.to_be_bytes());
        raw[4..8].copy_from_slice(&address);
        self.put(offset, &raw);
    }

    fn put_short_sockaddr(&mut self, offset: usize, family: u16) {
        let mut raw = [0u8; 16];
        raw[0..2].copy_from_slice(&family.to_le_bytes());
        self.put(offset, &raw);
    }

    fn sockaddr_at(&self, offset: usize) -> SockAddrIn {
        let raw = self.bytes(offset, 16);
        SockAddrIn::decode(raw.as_slice().try_into().unwrap()).unwrap()
    }

    fn add_socket(&mut self, socket: FakeSocket) -> usize {
        if let Some(index) = self.sockets.iter().position(|slot| slot.is_none()) {
            self.sockets[index] = Some(socket);
            index
        } else {
            self.sockets.push(Some(socket));
            self.sockets.len() - 1
        }
    }

    fn remove_socket(&mut self, id: usize) -> Option<FakeSocket> {
        let socket = self.sockets.get_mut(id).and_then(|slot| slot.take())?;
        if let Some(peer) = socket.pair_peer {
            if let Some(target) = self.sockets.get_mut(peer).and_then(|slot| slot.as_mut()) {
                if target.pair_peer == Some(id) {
                    target.pair_peer = None;
                    target.peer_write_closed = true;
                }
            }
        }
        Some(socket)
    }

    fn socket_id(&self, fd: u64) -> usize {
        self.fds.socket_id(fd).expect("socket fd")
    }

    fn socket_ref(&self, fd: u64) -> &FakeSocket {
        self.sockets[self.socket_id(fd)].as_ref().expect("live socket")
    }

    fn socket_mut(&mut self, fd: u64) -> &mut FakeSocket {
        let id = self.socket_id(fd);
        self.sockets[id].as_mut().expect("live socket")
    }

    fn live_sockets(&self) -> usize {
        self.sockets.iter().filter(|slot| slot.is_some()).count()
    }

    fn bind_addr(&mut self, fd: u64, address: [u8; 4], port: u16) {
        self.put_sockaddr(ADDR, port, address);
        let outcome = self.call(SYS_BIND, [fd, addr(ADDR), 16, 0, 0, 0]);
        assert_eq!(outcome, Outcome::Return(0));
    }

    fn complete_connect(&mut self, fd: u64) {
        let socket = self.socket_mut(fd);
        assert!(socket.connecting);
        socket.connecting = false;
        socket.connected = true;
        socket.peer = socket.pending_peer.take();
    }

    fn push_incoming(&mut self, fd: u64, data: &[u8], source: Option<SockAddrIn>) {
        self.socket_mut(fd)
            .incoming
            .push_back((data.to_vec(), source));
    }

    fn push_accept(&mut self, fd: u64, peer: SockAddrIn) {
        self.socket_mut(fd).accept_queue.push_back(peer);
    }

    fn fill_sockets(&mut self, count: usize) {
        for _ in 0..count {
            let outcome = self.call(
                SYS_SOCKET,
                [AF_INET as u64, SOCK_STREAM as u64, 0, 0, 0, 0],
            );
            assert!(matches!(outcome, Outcome::Return(fd) if fd > 2));
        }
    }
}

impl Services for Fake {
    fn mapped_user_range(&mut self, address: u64, length: u64, _writable: bool) -> bool {
        let Some(end) = address.checked_add(length) else {
            return false;
        };
        address >= USER_BASE && end <= USER_LIMIT
    }

    fn read_user_bytes(&mut self, address: u64, out: &mut [u8]) -> bool {
        let Some(offset) = address.checked_sub(USER_BASE) else {
            return false;
        };
        let offset = offset as usize;
        let Some(end) = offset.checked_add(out.len()) else {
            return false;
        };
        if end > self.memory.len() {
            return false;
        }
        out.copy_from_slice(&self.memory[offset..end]);
        true
    }

    fn write_user_bytes(&mut self, address: u64, input: &[u8]) -> bool {
        let Some(offset) = address.checked_sub(USER_BASE) else {
            return false;
        };
        let offset = offset as usize;
        let Some(end) = offset.checked_add(input.len()) else {
            return false;
        };
        if end > self.memory.len() {
            return false;
        }
        self.memory[offset..end].copy_from_slice(input);
        true
    }

    fn console_write(&mut self, _address: u64, _length: u64) -> Result<u64, i64> {
        Ok(0)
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
        let socket_id = self.fds.socket_id(fd);
        let closed = self.fds.close(fd);
        if closed {
            if let Some(id) = socket_id {
                self.remove_socket(id);
            }
        }
        closed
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
                ..Stat::default()
            }),
            FdKind::Socket => Ok(Stat {
                mode: 0o140000 | 0o600,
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
        Err(EBADF)
    }

    fn mmap(&mut self, _length: u64, _prot: u64) -> Result<u64, i64> {
        Err(ENOSYS)
    }

    fn munmap(&mut self, _address: u64, _length: u64) -> Result<(), i64> {
        Err(EINVAL)
    }

    fn clock_gettime(&mut self, _clock: u8) -> Result<TimeSpec, i64> {
        Ok(TimeSpec {
            seconds: 0,
            nanoseconds: 0,
        })
    }

    fn nanosleep(&mut self, _seconds: u64, _nanoseconds: u64) -> Result<(), i64> {
        Ok(())
    }

    fn getpid(&mut self) -> u64 {
        1
    }

    fn brk(&mut self, requested: u64) -> u64 {
        requested
    }

    fn socket(
        &mut self,
        datagram: bool,
        nonblocking: bool,
        cloexec: bool,
    ) -> Result<u64, i64> {
        let id = self.add_socket(FakeSocket::new(datagram, nonblocking));
        let flags = (if nonblocking { O_NONBLOCK } else { 0 })
            | (if cloexec { O_CLOEXEC } else { 0 });
        match self.fds.allocate_socket(flags, id) {
            Some(fd) => Ok(fd),
            None => {
                self.remove_socket(id);
                Err(EMFILE)
            }
        }
    }

    fn socket_bind(&mut self, fd: u64, address: [u8; 4], port: u16) -> Result<(), i64> {
        let id = self.socket_id(fd);
        let datagram = self.sockets[id].as_ref().unwrap().datagram;
        if self.sockets[id].as_ref().unwrap().bound.is_some() {
            return Err(EINVAL);
        }
        let port = if port == 0 {
            let port = self.next_ephemeral;
            self.next_ephemeral = self.next_ephemeral.wrapping_add(1).max(40000);
            port
        } else {
            port
        };
        let in_use = self.sockets.iter().enumerate().any(|(other_id, slot)| {
            other_id != id
                && slot
                    .as_ref()
                    .map(|other| {
                        other.datagram == datagram
                            && other.bound.map(|bound| bound.port) == Some(port)
                    })
                    .unwrap_or(false)
        });
        if in_use {
            return Err(EADDRINUSE);
        }
        let bound_ip = if address == [0, 0, 0, 0] {
            LOCAL_IP
        } else {
            address
        };
        let socket = self.sockets[id].as_mut().unwrap();
        if bound_ip != LOCAL_IP {
            return Err(linux_syscall::EADDRNOTAVAIL);
        }
        socket.bound = Some(SockAddrIn {
            port,
            address: bound_ip,
        });
        Ok(())
    }

    fn socket_listen(&mut self, fd: u64, backlog: u32) -> Result<(), i64> {
        let socket = self.socket_mut(fd);
        if socket.datagram {
            return Err(EOPNOTSUPP);
        }
        if socket.connected {
            return Err(EINVAL);
        }
        socket.listening = true;
        socket.backlog = backlog.clamp(1, 16);
        if socket.bound.is_none() {
            let port = self.next_ephemeral;
            self.next_ephemeral = self.next_ephemeral.wrapping_add(1).max(40000);
            self.socket_mut(fd).bound = Some(SockAddrIn {
                port,
                address: LOCAL_IP,
            });
        }
        Ok(())
    }

    fn socket_connect(&mut self, fd: u64, address: [u8; 4], port: u16) -> Result<(), i64> {
        let peer = SockAddrIn { port, address };
        let datagram = self.socket_ref(fd).datagram;
        if datagram {
            if self.socket_ref(fd).bound.is_none() {
                let chosen = self.next_ephemeral;
                self.next_ephemeral = self.next_ephemeral.wrapping_add(1).max(40000);
                self.socket_mut(fd).bound = Some(SockAddrIn {
                    port: chosen,
                    address: LOCAL_IP,
                });
            }
            self.socket_mut(fd).peer = Some(peer);
            return Ok(());
        }
        if self.socket_ref(fd).connecting {
            return Err(EALREADY);
        }
        if self.socket_ref(fd).connected {
            return Err(EISCONN);
        }
        if self.socket_ref(fd).listening {
            return Err(EINVAL);
        }
        if self.socket_ref(fd).bound.is_none() {
            let chosen = self.next_ephemeral;
            self.next_ephemeral = self.next_ephemeral.wrapping_add(1).max(40000);
            self.socket_mut(fd).bound = Some(SockAddrIn {
                port: chosen,
                address: LOCAL_IP,
            });
        }
        let nonblocking = self.socket_ref(fd).nonblocking;
        if nonblocking {
            let socket = self.socket_mut(fd);
            socket.connecting = true;
            socket.pending_peer = Some(peer);
            return Err(EINPROGRESS);
        }
        let socket = self.socket_mut(fd);
        socket.connected = true;
        socket.peer = Some(peer);
        Ok(())
    }

    fn socket_accept(&mut self, fd: u64) -> Result<(u64, Option<SockAddrIn>), i64> {
        let socket = self.socket_mut(fd);
        if socket.datagram {
            return Err(EOPNOTSUPP);
        }
        if !socket.listening {
            return Err(EINVAL);
        }
        let Some(peer) = socket.accept_queue.pop_front() else {
            return Err(if socket.nonblocking { EAGAIN } else { EAGAIN });
        };
        let bound = self.socket_ref(fd).bound;
        let mut child = FakeSocket::new(false, false);
        child.connected = true;
        child.peer = Some(peer);
        child.bound = bound;
        let id = self.add_socket(child);
        match self.fds.allocate_socket(0, id) {
            Some(child_fd) => Ok((child_fd, Some(peer))),
            None => {
                self.remove_socket(id);
                Err(EMFILE)
            }
        }
    }

    fn socket_send(
        &mut self,
        fd: u64,
        data: &[u8],
        destination: Option<SockAddrIn>,
    ) -> Result<usize, i64> {
        if self.socket_ref(fd).write_shutdown {
            return Err(EPIPE);
        }
        if self.socket_ref(fd).datagram {
            let socket = self.socket_mut(fd);
            let destination = destination.or(socket.peer).ok_or(EDESTADDRREQ)?;
            socket.last_destination = Some(destination);
            socket.sent.extend_from_slice(data);
            return Ok(data.len());
        }
        if let Some(peer_id) = self.socket_ref(fd).pair_peer {
            let target = self.sockets[peer_id].as_mut().ok_or(EPIPE)?;
            if target.read_shutdown || target.peer_write_closed {
                return Err(EPIPE);
            }
            target.incoming.push_back((data.to_vec(), None));
            self.socket_mut(fd).sent.extend_from_slice(data);
            return Ok(data.len());
        }
        let socket = self.socket_mut(fd);
        if !socket.connected {
            return Err(ENOTCONN);
        }
        socket.sent.extend_from_slice(data);
        Ok(data.len())
    }

    fn socket_recv(&mut self, fd: u64, out: &mut [u8]) -> Result<(usize, Option<SockAddrIn>), i64> {
        let socket = self.socket_mut(fd);
        if socket.incoming.is_empty()
            && (socket.read_shutdown || socket.peer_write_closed || socket.peer_closed)
        {
            return Ok((0, socket.peer));
        }
        if socket.incoming.is_empty() && socket.nonblocking {
            return Err(EAGAIN);
        }
        if let Some((data, source)) = socket.incoming.pop_front() {
            let amount = out.len().min(data.len());
            out[..amount].copy_from_slice(&data[..amount]);
            return Ok((amount, source.or(socket.peer)));
        }
        if socket.read_shutdown || socket.peer_write_closed || socket.peer_closed {
            return Ok((0, socket.peer));
        }
        if socket.datagram || socket.connected || socket.pair_peer.is_some() {
            return Ok((0, socket.peer));
        }
        Err(ENOTCONN)
    }

    fn socket_shutdown(&mut self, fd: u64, how: i32) -> Result<(), i64> {
        if how != SHUT_RD && how != SHUT_WR && how != SHUT_RDWR {
            return Err(EINVAL);
        }
        let socket = self.socket_mut(fd);
        if socket.datagram && socket.peer.is_none() {
            return Err(ENOTCONN);
        }
        if !socket.datagram && socket.pair_peer.is_none() && !socket.connected {
            return Err(ENOTCONN);
        }
        let read = how == SHUT_RD || how == SHUT_RDWR;
        let write = how == SHUT_WR || how == SHUT_RDWR;
        let pair_peer = socket.pair_peer;
        if read {
            socket.read_shutdown = true;
        }
        if write {
            socket.write_shutdown = true;
        }
        if write {
            if let Some(peer) = pair_peer {
                if let Some(target) = self.sockets.get_mut(peer).and_then(|slot| slot.as_mut()) {
                    target.peer_write_closed = true;
                }
            }
        }
        Ok(())
    }

    fn socket_getsockname(&mut self, fd: u64) -> Result<SockAddrIn, i64> {
        let socket = self.socket_ref(fd);
        if socket.pair_peer.is_some() {
            return Err(EOPNOTSUPP);
        }
        Ok(socket.bound.unwrap_or(SockAddrIn {
            port: 0,
            address: [0, 0, 0, 0],
        }))
    }

    fn socket_getpeername(&mut self, fd: u64) -> Result<SockAddrIn, i64> {
        let socket = self.socket_ref(fd);
        if socket.pair_peer.is_some() {
            return Err(EOPNOTSUPP);
        }
        socket.peer.ok_or(ENOTCONN)
    }

    fn socketpair(
        &mut self,
        _datagram: bool,
        nonblocking: bool,
        cloexec: bool,
    ) -> Result<(u64, u64), i64> {
        let first = self.add_socket(FakeSocket::new(false, nonblocking));
        let second = self.add_socket(FakeSocket::new(false, nonblocking));
        if let Some(entry) = self.sockets[first].as_mut() {
            entry.pair_peer = Some(second);
            entry.connected = true;
        }
        if let Some(entry) = self.sockets[second].as_mut() {
            entry.pair_peer = Some(first);
            entry.connected = true;
        }
        let flags = (if nonblocking { O_NONBLOCK } else { 0 })
            | (if cloexec { O_CLOEXEC } else { 0 });
        let Some(first_fd) = self.fds.allocate_socket(flags, first) else {
            self.remove_socket(first);
            self.remove_socket(second);
            return Err(EMFILE);
        };
        let Some(second_fd) = self.fds.allocate_socket(flags, second) else {
            self.close_fd(first_fd);
            self.remove_socket(first);
            self.remove_socket(second);
            return Err(EMFILE);
        };
        Ok((first_fd, second_fd))
    }

    fn socket_setsockopt(
        &mut self,
        fd: u64,
        level: i32,
        name: i32,
        value: i32,
    ) -> Result<(), i64> {
        let socket = self.socket_mut(fd);
        if level == SOL_SOCKET {
            match name {
                SO_REUSEADDR | SO_BROADCAST | SO_KEEPALIVE => {
                    socket.set_option_value(level, name, (value != 0) as i32);
                    Ok(())
                }
                SO_SNDBUF | SO_RCVBUF => {
                    if value <= 0 {
                        return Err(EINVAL);
                    }
                    socket.set_option_value(level, name, value);
                    Ok(())
                }
                SO_ERROR | SO_TYPE => Err(ENOPROTOOPT),
                _ => Err(ENOPROTOOPT),
            }
        } else if level == IPPROTO_TCP as i32 {
            if socket.datagram || name != TCP_NODELAY {
                return Err(ENOPROTOOPT);
            }
            socket.set_option_value(level, name, (value != 0) as i32);
            Ok(())
        } else {
            Err(ENOPROTOOPT)
        }
    }

    fn socket_getsockopt(&mut self, fd: u64, level: i32, name: i32) -> Result<i32, i64> {
        let socket = self.socket_mut(fd);
        if level == SOL_SOCKET {
            match name {
                SO_TYPE => Ok(if socket.datagram {
                    SOCK_DGRAM as i32
                } else if socket.pair_peer.is_some() {
                    SOCK_STREAM as i32
                } else {
                    SOCK_STREAM as i32
                }),
                SO_ERROR => Ok(socket.error.take().unwrap_or(0)),
                SO_REUSEADDR | SO_BROADCAST | SO_KEEPALIVE | SO_SNDBUF | SO_RCVBUF => {
                    socket.option(level, name).ok_or(ENOPROTOOPT)
                }
                _ => Err(ENOPROTOOPT),
            }
        } else if level == IPPROTO_TCP as i32 {
            if socket.datagram || name != TCP_NODELAY {
                return Err(ENOPROTOOPT);
            }
            Ok(socket.option(level, name).unwrap_or(0))
        } else {
            Err(ENOPROTOOPT)
        }
    }

    fn socket_poll(&mut self, fd: u64, _events: i16) -> i16 {
        let socket = self.socket_ref(fd);
        let mut ready = 0i16;
        if socket.datagram {
            if !socket.incoming.is_empty() || socket.read_shutdown || socket.peer_closed {
                ready |= POLLIN;
            }
            if !socket.write_shutdown {
                ready |= POLLOUT;
            }
        } else if socket.listening {
            if !socket.accept_queue.is_empty() {
                ready |= POLLIN;
            }
        } else {
            if !socket.incoming.is_empty()
                || socket.read_shutdown
                || socket.peer_write_closed
                || socket.peer_closed
                || socket.error.is_some()
            {
                ready |= POLLIN;
            }
            if (socket.connected || socket.pair_peer.is_some()) && !socket.write_shutdown {
                ready |= POLLOUT;
            }
            if socket.error.is_some() || socket.peer_closed {
                ready |= POLLERR | POLLHUP;
            }
        }
        ready
    }

    fn poll_once(&mut self) {
        self.poll_calls += 1;
    }

    fn wait_tick(&mut self) -> Result<(), i64> {
        if let Some(errno) = self.fail_wait_tick.take() {
            return Err(errno);
        }
        self.wait_ticks += 1;
        self.now_ms += 1;
        if let Some((fd, target, data, source)) = self.inject_on_tick.take() {
            if self.now_ms >= target {
                let id = self.fds.socket_id(fd).expect("socket fd");
                if let Some(socket) = self.sockets[id].as_mut() {
                    socket.incoming.push_back((data, source));
                }
            } else {
                self.inject_on_tick = Some((fd, target, data, source));
            }
        }
        Ok(())
    }

    fn monotonic_ms(&mut self) -> u64 {
        self.now_ms
    }
}

fn errno(outcome: Outcome) -> i64 {
    match outcome {
        Outcome::Return(value) => -value,
        other => panic!("unexpected outcome {other:?}"),
    }
}

fn create(fake: &mut Fake, datagram: bool, flags: u32) -> u64 {
    match fake.call(
        SYS_SOCKET,
        [AF_INET as u64, (if datagram { SOCK_DGRAM } else { SOCK_STREAM }) as u64 | flags as u64, 0, 0, 0, 0],
    ) {
        Outcome::Return(fd) => fd as u64,
        other => panic!("socket failed: {other:?}"),
    }
}

#[test]
fn socket_flags_and_basic_errors_map_to_linux_errno() {
    let mut fake = Fake::new();
    assert_eq!(
        fake.call(SYS_SOCKET, [AF_UNIX as u64, SOCK_STREAM as u64, 0, 0, 0, 0]),
        Outcome::Return(-EAFNOSUPPORT)
    );
    assert_eq!(
        fake.call(SYS_SOCKET, [AF_INET6 as u64, SOCK_STREAM as u64, 0, 0, 0, 0]),
        Outcome::Return(-EAFNOSUPPORT)
    );
    assert_eq!(
        fake.call(SYS_SOCKET, [AF_INET as u64, 7, 0, 0, 0, 0]),
        Outcome::Return(-ESOCKTNOSUPPORT)
    );
    assert_eq!(
        fake.call(
            SYS_SOCKET,
            [AF_INET as u64, (SOCK_STREAM | 0x40) as u64, 0, 0, 0, 0]
        ),
        Outcome::Return(-EINVAL)
    );
    assert_eq!(
        fake.call(SYS_SOCKET, [AF_INET as u64, SOCK_STREAM as u64, 99, 0, 0, 0]),
        Outcome::Return(-EPROTONOSUPPORT)
    );
    assert_eq!(
        fake.call(SYS_SOCKET, [AF_INET as u64, SOCK_DGRAM as u64, IPPROTO_UDP as u64, 0, 0, 0]),
        Outcome::Return(3)
    );
    let udp = 3;
    assert_eq!(
        fake.call(
            SYS_SOCKET,
            [AF_INET as u64, (SOCK_DGRAM | SOCK_NONBLOCK | SOCK_CLOEXEC) as u64, 0, 0, 0, 0]
        ),
        Outcome::Return(4)
    );
    assert_eq!(fake.fds.kind(3), FdKind::Socket);
    assert_eq!(fake.fds.flags(3) & (O_NONBLOCK | O_CLOEXEC), 0);
    assert_eq!(fake.fds.flags(4) & (O_NONBLOCK | O_CLOEXEC), O_NONBLOCK | O_CLOEXEC);
    assert_eq!(fake.fds.kind(0), FdKind::ConsoleIn);
    assert_eq!(fake.fds.kind(1), FdKind::ConsoleOut);

    assert_eq!(
        fake.call(SYS_BIND, [1, addr(ADDR), 16, 0, 0, 0]),
        Outcome::Return(-ENOTSOCK)
    );
    assert_eq!(
        fake.call(SYS_BIND, [29, addr(ADDR), 16, 0, 0, 0]),
        Outcome::Return(-EBADF)
    );
    assert_eq!(
        fake.call(SYS_GETSOCKNAME, [udp, addr(ADDR), 0, 0, 0, 0]),
        Outcome::Return(-EFAULT)
    );

    let tcp = create(&mut fake, false, 0);
    fake.put_sockaddr(ADDR, 8080, [0, 0, 0, 0]);
    assert_eq!(
        fake.call(SYS_BIND, [tcp, addr(ADDR), 12, 0, 0, 0]),
        Outcome::Return(-EINVAL)
    );
    fake.put_short_sockaddr(ADDR, AF_INET6);
    assert_eq!(
        fake.call(SYS_BIND, [tcp, addr(ADDR), 16, 0, 0, 0]),
        Outcome::Return(-EAFNOSUPPORT)
    );
    fake.put_sockaddr(ADDR, 8080, [192, 0, 2, 9]);
    assert_eq!(
        fake.call(SYS_BIND, [tcp, addr(ADDR), 16, 0, 0, 0]),
        Outcome::Return(-linux_syscall::EADDRNOTAVAIL)
    );
    fake.bind_addr(tcp, [0, 0, 0, 0], 8080);
    let duplicate = create(&mut fake, false, 0);
    fake.put_sockaddr(ADDR, 8080, [0, 0, 0, 0]);
    assert_eq!(
        fake.call(SYS_BIND, [duplicate, addr(ADDR), 16, 0, 0, 0]),
        Outcome::Return(-EADDRINUSE)
    );

    for number in [
        SYS_CONNECT,
        SYS_ACCEPT,
        SYS_SENDTO,
        SYS_RECVFROM,
        SYS_SENDMSG,
        SYS_RECVMSG,
        SYS_SHUTDOWN,
        SYS_BIND,
        SYS_LISTEN,
        SYS_GETSOCKNAME,
        SYS_GETPEERNAME,
        SYS_SETSOCKOPT,
        SYS_GETSOCKOPT,
    ] {
        assert_eq!(fake.call(number, [29, 0, 0, 0, 0, 0]), Outcome::Return(-EBADF));
        assert_eq!(fake.call(number, [1, 0, 0, 0, 0, 0]), Outcome::Return(-ENOTSOCK));
    }
}

#[test]
fn bind_listen_accept_connect_and_names_work_through_abi() {
    let mut fake = Fake::new();
    let listener = create(&mut fake, false, SOCK_NONBLOCK);
    fake.put_sockaddr(ADDR, 0, [0, 0, 0, 0]);
    assert_eq!(
        fake.call(SYS_BIND, [listener, addr(ADDR), 16, 0, 0, 0]),
        Outcome::Return(0)
    );
    fake.put_u32(LENGTH, 16);
    assert_eq!(
        fake.call(SYS_GETSOCKNAME, [listener, addr(ADDR_B), addr(LENGTH), 0, 0, 0]),
        Outcome::Return(0)
    );
    assert_eq!(fake.sockaddr_at(ADDR_B), SockAddrIn { port: 40000, address: LOCAL_IP });
    assert_eq!(fake.get_u32(LENGTH), 16);

    // A short output buffer is truncated and still reports the full length.
    fake.put_u32(LENGTH, 8);
    assert_eq!(
        fake.call(SYS_GETSOCKNAME, [listener, addr(ADDR_B), addr(LENGTH), 0, 0, 0]),
        Outcome::Return(0)
    );
    assert_eq!(fake.get_u32(LENGTH), 16);
    assert_eq!(fake.bytes(ADDR_B + 2, 2), 40000u16.to_be_bytes());

    assert_eq!(
        fake.call(SYS_LISTEN, [listener, 4, 0, 0, 0, 0]),
        Outcome::Return(0)
    );
    assert_eq!(fake.socket_ref(listener).backlog, 4);
    assert_eq!(
        fake.call(SYS_ACCEPT, [listener, 0, 0, 0, 0, 0]),
        Outcome::Return(-EAGAIN)
    );
    let peer = SockAddrIn { port: 51000, address: PEER_IP };
    fake.push_accept(listener, peer);
    fake.put_u32(LENGTH, 16);
    let child = match fake.call(
        SYS_ACCEPT,
        [listener, addr(ADDR_B), addr(LENGTH), 0, 0, 0],
    ) {
        Outcome::Return(fd) => fd as u64,
        other => panic!("accept failed: {other:?}"),
    };
    assert_eq!(fake.sockaddr_at(ADDR_B), peer);
    assert_eq!(fake.get_u32(LENGTH), 16);
    assert_eq!(fake.socket_ref(child).peer, Some(peer));
    assert_eq!(fake.fds.flags(child) & (O_NONBLOCK | O_CLOEXEC), 0);

    // A fault while writing the peer address closes the accepted descriptor.
    fake.push_accept(listener, peer);
    assert_eq!(
        fake.call(SYS_ACCEPT, [listener, addr(ADDR_B), 0, 0, 0, 0]),
        Outcome::Return(-EFAULT)
    );
    let live_after = fake.live_sockets();
    assert_eq!(live_after, 2, "listener and first child, with no leaked child");
    assert_eq!(fake.fds.kind(child + 1), FdKind::Closed);

    // Non-blocking connect reports EINPROGRESS, then EALREADY, then data flows.
    let client = create(&mut fake, false, SOCK_NONBLOCK);
    fake.put_sockaddr(ADDR, 80, PEER_IP);
    assert_eq!(
        fake.call(SYS_CONNECT, [client, addr(ADDR), 16, 0, 0, 0]),
        Outcome::Return(-EINPROGRESS)
    );
    assert_eq!(
        fake.call(SYS_CONNECT, [client, addr(ADDR), 16, 0, 0, 0]),
        Outcome::Return(-EALREADY)
    );
    fake.put_sockaddr(ADDR_B, 0, [0, 0, 0, 0]);
    fake.put_u32(LENGTH, 16);
    assert_eq!(
        fake.call(SYS_GETPEERNAME, [client, addr(ADDR_B), addr(LENGTH), 0, 0, 0]),
        Outcome::Return(-ENOTCONN)
    );
    fake.complete_connect(client);
    assert_eq!(
        fake.call(SYS_CONNECT, [client, addr(ADDR), 16, 0, 0, 0]),
        Outcome::Return(-EISCONN)
    );
    assert_eq!(
        fake.call(SYS_GETPEERNAME, [client, addr(ADDR_B), addr(LENGTH), 0, 0, 0]),
        Outcome::Return(0)
    );
    assert_eq!(
        fake.sockaddr_at(ADDR_B),
        SockAddrIn { port: 80, address: PEER_IP }
    );
    let blocking = create(&mut fake, false, 0);
    fake.put_sockaddr(ADDR_C, 80, PEER_IP);
    assert_eq!(
        fake.call(SYS_CONNECT, [blocking, addr(ADDR_C), 16, 0, 0, 0]),
        Outcome::Return(0)
    );
    assert_eq!(
        fake.socket_ref(blocking).peer,
        Some(SockAddrIn { port: 80, address: PEER_IP })
    );

    let udp = create(&mut fake, true, 0);
    fake.put_sockaddr(ADDR, 53, PEER_IP);
    assert_eq!(
        fake.call(SYS_CONNECT, [udp, addr(ADDR), 16, 0, 0, 0]),
        Outcome::Return(0)
    );
    fake.put_u32(LENGTH, 16);
    assert_eq!(
        fake.call(SYS_GETPEERNAME, [udp, addr(ADDR_B), addr(LENGTH), 0, 0, 0]),
        Outcome::Return(0)
    );
    assert_eq!(fake.sockaddr_at(ADDR_B), SockAddrIn { port: 53, address: PEER_IP });
    assert_eq!(
        fake.call(SYS_LISTEN, [udp, 1, 0, 0, 0, 0]),
        Outcome::Return(-EOPNOTSUPP)
    );
    assert_eq!(
        fake.call(SYS_ACCEPT, [udp, 0, 0, 0, 0, 0]),
        Outcome::Return(-EOPNOTSUPP)
    );
}

#[test]
fn sendto_recvfrom_and_read_write_paths() {
    let mut fake = Fake::new();
    let udp = create(&mut fake, true, 0);
    fake.put(DATA, b"hello");
    fake.put_sockaddr(ADDR, 7000, PEER_IP);
    assert_eq!(
        fake.call(SYS_SENDTO, [udp, addr(DATA), 5, 0, addr(ADDR), 16]),
        Outcome::Return(5)
    );
    assert_eq!(fake.socket_ref(udp).sent, b"hello");
    assert_eq!(
        fake.socket_ref(udp).last_destination,
        Some(SockAddrIn { port: 7000, address: PEER_IP })
    );
    fake.put_sockaddr(ADDR, 80, PEER_IP);
    assert_eq!(
        fake.call(SYS_SENDTO, [udp, addr(DATA), 5, 0, 0, 0]),
        Outcome::Return(-EDESTADDRREQ)
    );
    assert_eq!(
        fake.call(SYS_SENDTO, [udp, addr(DATA), 5, MSG_NOSIGNAL, addr(ADDR), 16]),
        Outcome::Return(5)
    );
    assert_eq!(
        fake.call(SYS_SENDTO, [udp, addr(DATA), 5, 2, 0, 0]),
        Outcome::Return(-EINVAL)
    );
    assert_eq!(
        fake.call(SYS_SENDTO, [udp, 0, 5, 0, 0, 0]),
        Outcome::Return(-EFAULT)
    );
    assert_eq!(
        fake.call(SYS_SENDTO, [udp, addr(DATA), MAX_IO_BYTES + 1, 0, 0, 0]),
        Outcome::Return(-EINVAL)
    );

    fake.push_incoming(
        udp,
        b"reply",
        Some(SockAddrIn { port: 7000, address: PEER_IP }),
    );
    fake.put_u32(LENGTH, 16);
    assert_eq!(
        fake.call(
            SYS_RECVFROM,
            [udp, addr(SRC_DATA), 32, 0, addr(ADDR_B), addr(LENGTH)]
        ),
        Outcome::Return(5)
    );
    assert_eq!(fake.bytes(SRC_DATA, 5), b"reply");
    assert_eq!(fake.sockaddr_at(ADDR_B), SockAddrIn { port: 7000, address: PEER_IP });
    assert_eq!(fake.get_u32(LENGTH), 16);
    assert_eq!(
        fake.call(SYS_RECVFROM, [udp, addr(SRC_DATA), 32, 0, 0, 0]),
        Outcome::Return(0),
        "fake returns an empty read when no datagram is queued"
    );
    assert_eq!(
        fake.call(SYS_RECVFROM, [udp, addr(SRC_DATA), 32, 1, 0, 0]),
        Outcome::Return(-EINVAL)
    );
    assert_eq!(
        fake.call(SYS_RECVFROM, [udp, 0, 32, 0, 0, 0]),
        Outcome::Return(-EFAULT)
    );

    let tcp = create(&mut fake, false, 0);
    fake.put_sockaddr(ADDR, 80, PEER_IP);
    assert_eq!(
        fake.call(SYS_CONNECT, [tcp, addr(ADDR), 16, 0, 0, 0]),
        Outcome::Return(0)
    );
    fake.put(DATA, b"stream");
    assert_eq!(
        fake.call(SYS_WRITE, [tcp, addr(DATA), 6, 0, 0, 0]),
        Outcome::Return(6)
    );
    assert_eq!(fake.socket_ref(tcp).sent, b"stream");
    fake.push_incoming(tcp, b"back", Some(SockAddrIn { port: 80, address: PEER_IP }));
    assert_eq!(
        fake.call(SYS_READ, [tcp, addr(SRC_DATA), 32, 0, 0, 0]),
        Outcome::Return(4)
    );
    assert_eq!(fake.bytes(SRC_DATA, 4), b"back");
    assert_eq!(
        fake.call(SYS_WRITE, [tcp, 0, 6, 0, 0, 0]),
        Outcome::Return(-EFAULT)
    );
    assert_eq!(
        fake.call(SYS_READ, [tcp, 0, 6, 0, 0, 0]),
        Outcome::Return(-EFAULT)
    );
    fake.socket_mut(tcp).write_shutdown = true;
    assert_eq!(
        fake.call(SYS_WRITE, [tcp, addr(DATA), 6, 0, 0, 0]),
        Outcome::Return(-EPIPE)
    );

    let udp_unconnected = create(&mut fake, true, SOCK_NONBLOCK);
    fake.put_sockaddr(ADDR_B, 9000, PEER_IP);
    assert_eq!(
        fake.call(SYS_CONNECT, [udp_unconnected, addr(ADDR_B), 16, 0, 0, 0]),
        Outcome::Return(0)
    );
    fake.put_u32(LENGTH, 8);
    fake.push_incoming(
        udp_unconnected,
        b"cut",
        Some(SockAddrIn { port: 9000, address: PEER_IP }),
    );
    assert_eq!(
        fake.call(
            SYS_RECVFROM,
            [udp_unconnected, addr(SRC_DATA), 32, 0, addr(ADDR_B), addr(LENGTH)]
        ),
        Outcome::Return(3)
    );
    assert_eq!(fake.get_u32(LENGTH), 16);
    assert_eq!(fake.bytes(ADDR_B + 2, 2), 9000u16.to_be_bytes());
}

#[test]
fn sendmsg_and_recvmsg_gather_and_scatter_iovecs() {
    let mut fake = Fake::new();
    let udp = create(&mut fake, true, SOCK_NONBLOCK);
    fake.put(DATA, b"abc");
    fake.put(DATA2, b"defg");
    fake.put_u64(IOV, addr(DATA));
    fake.put_u64(IOV + 8, 3);
    fake.put_u64(IOV + 16, addr(DATA2));
    fake.put_u64(IOV + 24, 4);
    fake.put_sockaddr(ADDR, 7000, PEER_IP);
    fake.put_u64(MSG, addr(ADDR));
    fake.put_u32(MSG + 8, 16);
    fake.put_u64(MSG + 16, addr(IOV));
    fake.put_u64(MSG + 24, 2);
    fake.put_u64(MSG + 32, 0);
    fake.put_u64(MSG + 40, 0);
    assert_eq!(
        fake.call(SYS_SENDMSG, [udp, addr(MSG), 0, 0, 0, 0]),
        Outcome::Return(7)
    );
    assert_eq!(fake.socket_ref(udp).sent, b"abcdefg");
    assert_eq!(
        fake.socket_ref(udp).last_destination,
        Some(SockAddrIn { port: 7000, address: PEER_IP })
    );

    // A non-empty control buffer is refused.
    fake.put_u64(MSG + 32, addr(DATA));
    fake.put_u64(MSG + 40, 4);
    assert_eq!(
        fake.call(SYS_SENDMSG, [udp, addr(MSG), 0, 0, 0, 0]),
        Outcome::Return(-EOPNOTSUPP)
    );
    fake.put_u64(MSG + 32, 0);
    fake.put_u64(MSG + 40, 0);
    fake.put_u64(MSG + 24, 65);
    assert_eq!(
        fake.call(SYS_SENDMSG, [udp, addr(MSG), 0, 0, 0, 0]),
        Outcome::Return(-EINVAL)
    );

    // recvmsg scatters a datagram into two iovecs and writes source address.
    fake.push_incoming(
        udp,
        b"12345",
        Some(SockAddrIn { port: 7000, address: PEER_IP }),
    );
    fake.put_u64(IOV, addr(OUT_ONE));
    fake.put_u64(IOV + 8, 2);
    fake.put_u64(IOV + 16, addr(OUT_TWO));
    fake.put_u64(IOV + 24, 3);
    fake.put_u64(MSG, addr(NAME_OUT));
    fake.put_u32(MSG + 8, 16);
    fake.put_u64(MSG + 16, addr(IOV));
    fake.put_u64(MSG + 24, 2);
    fake.put_u32(MSG + 48, 0x1234);
    assert_eq!(
        fake.call(SYS_RECVMSG, [udp, addr(MSG), 0, 0, 0, 0]),
        Outcome::Return(5)
    );
    assert_eq!(fake.bytes(OUT_ONE, 2), b"12");
    assert_eq!(fake.bytes(OUT_TWO, 3), b"345");
    assert_eq!(fake.get_u32(MSG + 8), 16);
    assert_eq!(fake.get_i32(MSG + 48), 0);
    assert_eq!(fake.sockaddr_at(NAME_OUT), SockAddrIn { port: 7000, address: PEER_IP });
    assert_eq!(fake.bytes(MSG + 40, 8), 0u64.to_le_bytes());

    // Truncated output name is honoured.
    fake.push_incoming(
        udp,
        b"xy",
        Some(SockAddrIn { port: 7001, address: PEER_IP }),
    );
    fake.put_u64(MSG, addr(NAME_OUT + 32));
    fake.put_u32(MSG + 8, 8);
    fake.put_i32(MSG + 48, 0);
    assert_eq!(
        fake.call(SYS_RECVMSG, [udp, addr(MSG), 0, 0, 0, 0]),
        Outcome::Return(2)
    );
    assert_eq!(fake.get_u32(MSG + 8), 16);
    assert_eq!(fake.bytes(NAME_OUT + 32 + 2, 2), 7001u16.to_be_bytes());

    fake.put_u64(MSG + 16, 0);
    fake.put_u64(MSG + 24, 1);
    assert_eq!(
        fake.call(SYS_RECVMSG, [udp, addr(MSG), 0, 0, 0, 0]),
        Outcome::Return(-EFAULT)
    );
    assert_eq!(
        fake.call(SYS_RECVMSG, [udp, addr(MSG), 1, 0, 0, 0]),
        Outcome::Return(-EINVAL)
    );
}

#[test]
fn shutdown_options_and_socketpair_abi() {
    let mut fake = Fake::new();
    let tcp = create(&mut fake, false, 0);
    fake.put_u32(VALUE, 1);
    fake.put_u32(LENGTH, 4);
    assert_eq!(
        fake.call(SYS_SETSOCKOPT, [tcp, SOL_SOCKET as u64, SO_REUSEADDR as u64, addr(VALUE), 4, 0]),
        Outcome::Return(0)
    );
    assert_eq!(
        fake.call(SYS_GETSOCKOPT, [tcp, SOL_SOCKET as u64, SO_REUSEADDR as u64, addr(ADDR), addr(LENGTH), 0]),
        Outcome::Return(0)
    );
    assert_eq!(fake.socket_ref(tcp).option(SOL_SOCKET, SO_REUSEADDR), Some(1));
    assert_eq!(
        fake.call(SYS_SETSOCKOPT, [tcp, IPPROTO_TCP as u64, TCP_NODELAY as u64, addr(VALUE), 4, 0]),
        Outcome::Return(0)
    );
    fake.put_u32(LENGTH, 4);
    assert_eq!(
        fake.call(SYS_GETSOCKOPT, [tcp, SOL_SOCKET as u64, SO_TYPE as u64, addr(ADDR), addr(LENGTH), 0]),
        Outcome::Return(0)
    );
    assert_eq!(fake.get_i32(ADDR), SOCK_STREAM as i32);
    assert_eq!(fake.get_u32(LENGTH), 4);
    fake.put_u32(LENGTH, 2);
    assert_eq!(
        fake.call(SYS_GETSOCKOPT, [tcp, SOL_SOCKET as u64, SO_TYPE as u64, addr(ADDR), addr(LENGTH), 0]),
        Outcome::Return(-EINVAL)
    );
    fake.put_u32(VALUE, (-1i32) as u32);
    assert_eq!(
        fake.call(SYS_SETSOCKOPT, [tcp, SOL_SOCKET as u64, SO_SNDBUF as u64, addr(VALUE), 4, 0]),
        Outcome::Return(-EINVAL)
    );
    assert_eq!(
        fake.call(SYS_SETSOCKOPT, [tcp, SOL_SOCKET as u64, 99, addr(VALUE), 4, 0]),
        Outcome::Return(-ENOPROTOOPT)
    );
    assert_eq!(
        fake.call(SYS_SETSOCKOPT, [tcp, SOL_SOCKET as u64, SO_REUSEADDR as u64, addr(VALUE), 2, 0]),
        Outcome::Return(-EINVAL)
    );
    assert_eq!(
        fake.call(SYS_SETSOCKOPT, [tcp, SOL_SOCKET as u64, SO_REUSEADDR as u64, 0, 4, 0]),
        Outcome::Return(-EFAULT)
    );
    let udp = create(&mut fake, true, 0);
    assert_eq!(
        fake.call(SYS_SETSOCKOPT, [udp, IPPROTO_TCP as u64, TCP_NODELAY as u64, addr(VALUE), 4, 0]),
        Outcome::Return(-ENOPROTOOPT)
    );
    assert_eq!(
        fake.call(SYS_SHUTDOWN, [tcp, 9, 0, 0, 0, 0]),
        Outcome::Return(-EINVAL)
    );
    assert_eq!(
        fake.call(SYS_SHUTDOWN, [tcp, SHUT_RDWR as u64, 0, 0, 0, 0]),
        Outcome::Return(-ENOTCONN)
    );
    fake.put_sockaddr(ADDR, 80, PEER_IP);
    assert_eq!(
        fake.call(SYS_CONNECT, [tcp, addr(ADDR), 16, 0, 0, 0]),
        Outcome::Return(0)
    );
    assert_eq!(
        fake.call(SYS_SHUTDOWN, [tcp, SHUT_WR as u64, 0, 0, 0, 0]),
        Outcome::Return(0)
    );
    fake.put(DATA, b"x");
    assert_eq!(
        fake.call(SYS_SENDTO, [tcp, addr(DATA), 1, 0, 0, 0]),
        Outcome::Return(-EPIPE)
    );
    assert_eq!(
        fake.call(SYS_SHUTDOWN, [udp, SHUT_RDWR as u64, 0, 0, 0, 0]),
        Outcome::Return(-ENOTCONN)
    );

    assert_eq!(
        fake.call(SYS_SOCKETPAIR, [AF_INET as u64, SOCK_STREAM as u64, 0, addr(PAIR_FDS), 0, 0]),
        Outcome::Return(-EAFNOSUPPORT)
    );
    assert_eq!(
        fake.call(SYS_SOCKETPAIR, [AF_UNIX as u64, SOCK_STREAM as u64, 9, addr(PAIR_FDS), 0, 0]),
        Outcome::Return(-EPROTONOSUPPORT)
    );
    assert_eq!(
        fake.call(SYS_SOCKETPAIR, [AF_UNIX as u64, SOCK_STREAM as u64, 0, 0, 0, 0]),
        Outcome::Return(-EFAULT)
    );
    assert_eq!(
        fake.call(
            SYS_SOCKETPAIR,
            [AF_UNIX as u64, (SOCK_STREAM | SOCK_NONBLOCK | SOCK_CLOEXEC) as u64, 0, addr(PAIR_FDS), 0, 0]
        ),
        Outcome::Return(0)
    );
    let first = fake.get_i32(PAIR_FDS) as u64;
    let second = fake.get_i32(PAIR_FDS + 4) as u64;
    assert_eq!(fake.fds.kind(first), FdKind::Socket);
    assert_eq!(fake.fds.flags(first) & (O_NONBLOCK | O_CLOEXEC), O_NONBLOCK | O_CLOEXEC);
    assert_eq!(fake.fds.kind(second), FdKind::Socket);
    fake.put(DATA, b"pair");
    assert_eq!(
        fake.call(SYS_WRITE, [first, addr(DATA), 4, 0, 0, 0]),
        Outcome::Return(4)
    );
    assert_eq!(
        fake.call(SYS_READ, [second, addr(SRC_DATA), 8, 0, 0, 0]),
        Outcome::Return(4)
    );
    assert_eq!(fake.bytes(SRC_DATA, 4), b"pair");
    assert_eq!(
        fake.call(SYS_GETSOCKNAME, [first, addr(ADDR), addr(LENGTH), 0, 0, 0]),
        Outcome::Return(-EOPNOTSUPP)
    );
    assert_eq!(
        fake.call(SYS_SHUTDOWN, [first, SHUT_WR as u64, 0, 0, 0, 0]),
        Outcome::Return(0)
    );
    assert_eq!(
        fake.call(SYS_READ, [second, addr(SRC_DATA), 8, 0, 0, 0]),
        Outcome::Return(0)
    );
    assert_eq!(
        fake.call(SYS_WRITE, [first, addr(DATA), 4, 0, 0, 0]),
        Outcome::Return(-EPIPE)
    );

    // Closing a descriptor removes its socket and wakes the pair peer.
    assert_eq!(fake.call(SYS_CLOSE, [second, 0, 0, 0, 0, 0]), Outcome::Return(0));
    // Fill the fd table so that only one slot is left, then socketpair must
    // fail with EMFILE and leave no leaked socket behind.
    let live_before = fake.live_sockets();
    let free = (0..32)
        .filter(|fd| fake.fds.kind(*fd as u64) == FdKind::Closed)
        .count();
    assert!(free >= 2);
    let created = free - 1;
    fake.fill_sockets(created);
    fake.put_u32(PAIR_FDS, 0);
    assert_eq!(
        fake.call(SYS_SOCKETPAIR, [AF_UNIX as u64, SOCK_STREAM as u64, 0, addr(PAIR_FDS), 0, 0]),
        Outcome::Return(-EMFILE)
    );
    assert_eq!(fake.live_sockets(), live_before + created);
    assert_eq!(fake.fds.kind(first), FdKind::Socket);
}

#[test]
fn poll_reports_ready_timeout_invalid_and_wakes_on_input() {
    let mut fake = Fake::new();
    let tcp = create(&mut fake, false, SOCK_NONBLOCK);
    fake.put_sockaddr(ADDR, 80, PEER_IP);
    assert_eq!(
        fake.call(SYS_CONNECT, [tcp, addr(ADDR), 16, 0, 0, 0]),
        Outcome::Return(-EINPROGRESS)
    );

    // Not connected yet: timeout 0 returns 0 and clears revents.
    fake.put_i32(POLLFDS, tcp as i32);
    fake.put_i16(POLLFDS + 4, POLLOUT);
    fake.put_i16(POLLFDS + 6, 0x777);
    assert_eq!(
        fake.call(SYS_POLL, [addr(POLLFDS), 1, 0, 0, 0, 0]),
        Outcome::Return(0)
    );
    assert_eq!(fake.get_i16(POLLFDS + 6), 0);
    assert_eq!(fake.poll_calls, 1);
    assert_eq!(fake.wait_ticks, 0);

    // Completing the connect makes POLLOUT ready; the requested mask filters.
    fake.complete_connect(tcp);
    fake.put_i16(POLLFDS + 4, POLLOUT);
    assert_eq!(
        fake.call(SYS_POLL, [addr(POLLFDS), 1, 0, 0, 0, 0]),
        Outcome::Return(1)
    );
    assert_eq!(fake.get_i16(POLLFDS + 6), POLLOUT);
    fake.put_i16(POLLFDS + 4, POLLIN);
    assert_eq!(
        fake.call(SYS_POLL, [addr(POLLFDS), 1, 0, 0, 0, 0]),
        Outcome::Return(0)
    );
    assert_eq!(fake.get_i16(POLLFDS + 6), 0);

    // A positive timeout advances the fake clock once per tick and expires.
    fake.put_i16(POLLFDS + 4, POLLIN);
    fake.now_ms = 100;
    fake.wait_ticks = 0;
    assert_eq!(
        fake.call(SYS_POLL, [addr(POLLFDS), 1, 5, 0, 0, 0]),
        Outcome::Return(0)
    );
    assert_eq!(fake.wait_ticks, 5);
    assert_eq!(fake.now_ms, 105);

    // A negative timeout waits until input arrives; POLLIN is reported.
    fake.put_i16(POLLFDS + 4, POLLIN);
    fake.wait_ticks = 0;
    fake.inject_on_tick = Some((
        tcp,
        107,
        b"later".to_vec(),
        Some(SockAddrIn { port: 80, address: PEER_IP }),
    ));
    assert_eq!(
        fake.call(SYS_POLL, [addr(POLLFDS), 1, (-1i64) as u64, 0, 0, 0]),
        Outcome::Return(1)
    );
    assert_eq!(fake.get_i16(POLLFDS + 6), POLLIN);
    assert_eq!(fake.wait_ticks, 2);

    // Multiple descriptors: one ready UDP socket and a closed descriptor.
    let udp = create(&mut fake, true, 0);
    fake.push_incoming(udp, b"u", Some(SockAddrIn { port: 7000, address: PEER_IP }));
    fake.put_i32(POLLFDS, udp as i32);
    fake.put_i16(POLLFDS + 4, POLLIN);
    fake.put_i32(POLLFDS + 8, 29);
    fake.put_i16(POLLFDS + 12, POLLIN);
    fake.put_i16(POLLFDS + 14, 0x333);
    assert_eq!(
        fake.call(SYS_POLL, [addr(POLLFDS), 2, 0, 0, 0, 0]),
        Outcome::Return(2)
    );
    assert_eq!(fake.get_i16(POLLFDS + 6), POLLIN);
    assert_eq!(fake.get_i16(POLLFDS + 14), POLLNVAL);

    // Error/HUP bits are reported even when no event bit was requested.
    fake.socket_mut(tcp).peer_closed = true;
    fake.put_i32(POLLFDS, tcp as i32);
    fake.put_i16(POLLFDS + 4, 0);
    fake.put_i16(POLLFDS + 6, 0);
    assert_eq!(
        fake.call(SYS_POLL, [addr(POLLFDS), 1, 0, 0, 0, 0]),
        Outcome::Return(1)
    );
    assert_eq!(fake.get_i16(POLLFDS + 6) & (POLLERR | POLLHUP), POLLERR | POLLHUP);

    // Negative fd is ignored, bad pointers and oversized arrays are errors.
    fake.put_i32(POLLFDS, -1);
    fake.put_i16(POLLFDS + 4, POLLIN);
    assert_eq!(
        fake.call(SYS_POLL, [addr(POLLFDS), 1, 0, 0, 0, 0]),
        Outcome::Return(0)
    );
    assert_eq!(
        fake.call(SYS_POLL, [addr(POLLFDS), MAX_POLL_FDS as u64 + 1, 0, 0, 0, 0]),
        Outcome::Return(-EINVAL)
    );
    assert_eq!(
        fake.call(SYS_POLL, [0, 1, 0, 0, 0, 0]),
        Outcome::Return(-EFAULT)
    );
    fake.fail_wait_tick = Some(4);
    fake.put_i16(POLLFDS + 4, POLLIN);
    assert_eq!(
        fake.call(SYS_POLL, [addr(POLLFDS), 1, 1, 0, 0, 0]),
        Outcome::Return(-4)
    );
}

fn put_fdset(fake: &mut Fake, offset: usize, fd: u32) {
    let mut set = [0u8; 8];
    set[(fd / 8) as usize] |= 1 << (fd % 8);
    fake.put(offset, &set);
}

fn fdset_has(fake: &Fake, offset: usize, fd: u32) -> bool {
    fake.bytes(offset, 8)[(fd / 8) as usize] & (1 << (fd % 8)) != 0
}

#[test]
fn select_reports_ready_bits_waits_and_rejects_bad_sets() {
    let mut fake = Fake::new();
    let tcp = create(&mut fake, false, 0);
    fake.put_sockaddr(ADDR, 80, PEER_IP);
    assert_eq!(
        fake.call(SYS_CONNECT, [tcp, addr(ADDR), 16, 0, 0, 0]),
        Outcome::Return(0)
    );

    // Write readiness only.
    fake.put(READ_SET, &[0u8; 8]);
    put_fdset(&mut fake, WRITE_SET, tcp as u32);
    fake.put(EXCEPT_SET, &[0u8; 8]);
    fake.put_i64(TIMEOUT, 0);
    fake.put_i64(TIMEOUT + 8, 0);
    assert_eq!(
        fake.call(
            SYS_SELECT,
            [8, addr(READ_SET), addr(WRITE_SET), addr(EXCEPT_SET), addr(TIMEOUT), 0]
        ),
        Outcome::Return(1)
    );
    assert!(!fdset_has(&fake, READ_SET, tcp as u32));
    assert!(fdset_has(&fake, WRITE_SET, tcp as u32));
    assert!(!fdset_has(&fake, EXCEPT_SET, tcp as u32));

    // Read readiness after data arrives.
    fake.push_incoming(tcp, b"data", Some(SockAddrIn { port: 80, address: PEER_IP }));
    put_fdset(&mut fake, READ_SET, tcp as u32);
    fake.put(WRITE_SET, &[0u8; 8]);
    assert_eq!(
        fake.call(
            SYS_SELECT,
            [8, addr(READ_SET), addr(WRITE_SET), 0, addr(TIMEOUT), 0]
        ),
        Outcome::Return(1)
    );
    assert!(fdset_has(&fake, READ_SET, tcp as u32));
    assert!(!fdset_has(&fake, WRITE_SET, tcp as u32));

    // Both bits on one descriptor count two ready descriptors.
    let udp = create(&mut fake, true, 0);
    fake.socket_mut(tcp).incoming.clear();
    fake.push_incoming(udp, b"u", None);
    fake.put(READ_SET, &[0u8; 8]);
    put_fdset(&mut fake, READ_SET, udp as u32);
    put_fdset(&mut fake, WRITE_SET, udp as u32);
    fake.put_i64(TIMEOUT, 0);
    fake.put_i64(TIMEOUT + 8, 0);
    assert_eq!(
        fake.call(
            SYS_SELECT,
            [8, addr(READ_SET), addr(WRITE_SET), 0, addr(TIMEOUT), 0]
        ),
        Outcome::Return(2)
    );

    // Timeout in microseconds rounds up to milliseconds.
    fake.put(READ_SET, &[0u8; 8]);
    fake.put(WRITE_SET, &[0u8; 8]);
    put_fdset(&mut fake, READ_SET, tcp as u32);
    fake.socket_mut(tcp).incoming.clear();
    fake.put_i64(TIMEOUT, 0);
    fake.put_i64(TIMEOUT + 8, 2500);
    fake.wait_ticks = 0;
    fake.now_ms = 50;
    assert_eq!(
        fake.call(
            SYS_SELECT,
            [8, addr(READ_SET), addr(WRITE_SET), 0, addr(TIMEOUT), 0]
        ),
        Outcome::Return(0)
    );
    assert_eq!(fake.wait_ticks, 3);
    assert!(!fdset_has(&fake, READ_SET, tcp as u32));

    // NULL timeout waits until a socket becomes readable.
    put_fdset(&mut fake, READ_SET, tcp as u32);
    fake.wait_ticks = 0;
    fake.inject_on_tick = Some((
        tcp,
        fake.now_ms + 2,
        b"wake".to_vec(),
        Some(SockAddrIn { port: 80, address: PEER_IP }),
    ));
    assert_eq!(
        fake.call(
            SYS_SELECT,
            [8, addr(READ_SET), 0, 0, 0, 0]
        ),
        Outcome::Return(1)
    );
    assert!(fdset_has(&fake, READ_SET, tcp as u32));
    assert_eq!(fake.wait_ticks, 2);

    // Errors: bad fd, negative timeval, bad nfds, bad pointers.
    fake.put(READ_SET, &[0u8; 8]);
    put_fdset(&mut fake, READ_SET, 29);
    fake.put_i64(TIMEOUT, 0);
    fake.put_i64(TIMEOUT + 8, 0);
    assert_eq!(
        fake.call(
            SYS_SELECT,
            [32, addr(READ_SET), 0, 0, addr(TIMEOUT), 0]
        ),
        Outcome::Return(-EBADF)
    );
    fake.put(READ_SET, &[0u8; 8]);
    put_fdset(&mut fake, READ_SET, tcp as u32);
    fake.put_i64(TIMEOUT, -1);
    assert_eq!(
        fake.call(
            SYS_SELECT,
            [8, addr(READ_SET), 0, 0, addr(TIMEOUT), 0]
        ),
        Outcome::Return(-EINVAL)
    );
    fake.put_i64(TIMEOUT, 0);
    fake.put_i64(TIMEOUT + 8, 1_000_000);
    assert_eq!(
        fake.call(
            SYS_SELECT,
            [8, addr(READ_SET), 0, 0, addr(TIMEOUT), 0]
        ),
        Outcome::Return(-EINVAL)
    );
    assert_eq!(
        fake.call(SYS_SELECT, [1025, addr(READ_SET), 0, 0, 0, 0]),
        Outcome::Return(-EINVAL)
    );
    // A ready descriptor with a NULL timeout returns without waiting.
    fake.put(READ_SET, &[0u8; 8]);
    put_fdset(&mut fake, READ_SET, tcp as u32);
    assert_eq!(
        fake.call(SYS_SELECT, [8, addr(READ_SET), 0, 0, 0, 0]),
        Outcome::Return(1)
    );
}
