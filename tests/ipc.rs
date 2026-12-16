#![allow(dead_code)]
#[path = "../kernel/src/sync.rs"] mod sync;
#[path = "../kernel/src/ipc.rs"] mod ipc;

struct MockServices;
impl ipc::Services for MockServices {
    fn grant_allowed(&self, owner: u32, target: u32) -> bool { target == owner + 1 }
    fn parent_of(&self, owner: u32) -> Option<u32> { owner.checked_sub(1) }
    fn pty_create(&self) -> Result<usize, ipc::Error> { Ok(0) }
    fn pty_attach(&self, _: usize) -> Result<(), ipc::Error> { Ok(()) }
    fn pty_send(&self, _: usize, _: u8, _: &[u8]) -> Result<(), ipc::Error> { Ok(()) }
    fn pty_recv(&self, _: usize, _: u8, _: &mut [u8]) -> Result<usize, ipc::Error> { Err(ipc::Error::Empty) }
    fn pty_close(&self, _: usize, _: u8) {}
    fn net_create(&self, _: u32) -> Result<usize, ipc::Error> { Ok(0) }
    fn net_connect(&self, _: usize, _: [u8; 4], _: u16) -> Result<(), ipc::Error> { Ok(()) }
    fn net_send(&self, _: usize, _: &[u8]) -> Result<(), ipc::Error> { Ok(()) }
    fn net_recv(&self, _: usize, _: &mut [u8]) -> Result<usize, ipc::Error> { Err(ipc::Error::Empty) }
    fn net_close(&self, _: usize) {}
}

fn message(op: u16, handle: u32, payload: &[u8]) -> Vec<u8> {
    let mut result = Vec::from(&b"AIPC"[..]);
    result.extend_from_slice(&1u16.to_le_bytes());
    result.extend_from_slice(&op.to_le_bytes());
    result.extend_from_slice(&((ipc::HEADER + payload.len()) as u32).to_le_bytes());
    result.extend_from_slice(&handle.to_le_bytes());
    result.extend_from_slice(payload);
    result
}

fn call(table: &mut ipc::Table, owner: u32, message: &[u8]) -> Result<Vec<u8>, ipc::Error> {
    let mut output = [0u8; ipc::MAX_MESSAGE];
    let length = table.transact(owner, message, &mut output, &MockServices)?;
    Ok(output[..length].to_vec())
}

fn handle(reply: &[u8]) -> u32 { u32::from_le_bytes(reply[12..16].try_into().unwrap()) }

#[test]
fn channels_round_trip_and_reject_forgery() {
    let mut table = ipc::Table::new();
    for kind in [ipc::SURFACE] {
        let reply = call(&mut table, 1, &message(ipc::CREATE, 0, &[kind])).unwrap();
        let id = handle(&reply);
        assert_eq!(call(&mut table, 2, &message(ipc::SEND, id, b"x")), Err(ipc::Error::Ownership));
        call(&mut table, 1, &message(ipc::SEND, id, b"hello")).unwrap();
        assert_eq!(&call(&mut table, 1, &message(ipc::RECV, id, b"")).unwrap()[16..], b"hello");
        call(&mut table, 1, &message(ipc::CLOSE, id, b"")).unwrap();
        assert_eq!(call(&mut table, 1, &message(ipc::RECV, id, b"")), Err(ipc::Error::Handle));
    }
    let id = handle(&call(&mut table, 1, &message(ipc::CREATE, 0, &[ipc::EVENT])).unwrap());
    assert_eq!(call(&mut table, 1, &message(ipc::SEND, id, b"forged")), Err(ipc::Error::Ownership));
}

#[test]
fn malformed_messages_never_change_table() {
    let mut table = ipc::Table::new();
    let valid = message(ipc::CREATE, 0, &[ipc::PTY]);
    for len in 0..valid.len() {
        assert!(call(&mut table, 1, &valid[..len]).is_err());
    }
    let mut wrong = valid.clone();
    wrong[8] = 0xff;
    assert_eq!(call(&mut table, 1, &wrong), Err(ipc::Error::Length));
    wrong = valid.clone(); wrong[6] = 99;
    assert_eq!(call(&mut table, 1, &wrong), Err(ipc::Error::Opcode));
    wrong = valid.clone(); wrong[4] = 2;
    assert_eq!(call(&mut table, 1, &wrong), Err(ipc::Error::Version));
    assert_eq!(call(&mut table, 1, &vec![0; ipc::MAX_MESSAGE + 1]), Err(ipc::Error::Length));
    assert_eq!(handle(&call(&mut table, 1, &valid).unwrap()) & 0xffff, 0);
}

#[test]
fn crash_release_invalidates_handles() {
    let mut table = ipc::Table::new();
    let id = handle(&call(&mut table, 3, &message(ipc::CREATE, 0, &[ipc::PTY])).unwrap());
    table.release_owner(3, &MockServices);
    assert_eq!(call(&mut table, 3, &message(ipc::RECV, id, b"")), Err(ipc::Error::Handle));
    let next = handle(&call(&mut table, 3, &message(ipc::CREATE, 0, &[ipc::PTY])).unwrap());
    assert_ne!(id, next);
}

#[test]
fn granted_channel_crosses_processes_without_handle_forgery() {
    let mut table = ipc::Table::new();
    let master = handle(&call(&mut table, 1, &message(ipc::CREATE, 0, &[ipc::CHANNEL])).unwrap());
    let slave = handle(&call(&mut table, 1, &message(ipc::GRANT, master, &2u32.to_le_bytes())).unwrap());
    assert_eq!(handle(&call(&mut table, 2, &message(ipc::CLAIM, 0, &master.to_le_bytes())).unwrap()), slave);
    assert_eq!(call(&mut table, 3, &message(ipc::RECV, slave, b"")), Err(ipc::Error::Ownership));
    assert_eq!(call(&mut table, 3, &message(ipc::CLAIM, 0, &master.to_le_bytes())), Err(ipc::Error::Ownership));
    call(&mut table, 1, &message(ipc::SEND, master, b"hello")).unwrap();
    assert_eq!(&call(&mut table, 2, &message(ipc::RECV, slave, b"")).unwrap()[16..], b"hello");
    call(&mut table, 2, &message(ipc::SEND, slave, b"world")).unwrap();
    assert_eq!(&call(&mut table, 1, &message(ipc::RECV, master, b"")).unwrap()[16..], b"world");
    table.release_owner(2, &MockServices);
    assert_eq!(call(&mut table, 1, &message(ipc::SEND, master, b"x")), Err(ipc::Error::Handle));
}

#[test]
fn surface_quota_is_per_process() {
    let mut table = ipc::Table::new();
    for _ in 0..16 {
        call(&mut table, 1, &message(ipc::CREATE, 0, &[ipc::SURFACE])).unwrap();
    }
    assert_eq!(
        call(&mut table, 1, &message(ipc::CREATE, 0, &[ipc::SURFACE])),
        Err(ipc::Error::Quota)
    );
    assert!(call(&mut table, 2, &message(ipc::CREATE, 0, &[ipc::SURFACE])).is_ok());
}
