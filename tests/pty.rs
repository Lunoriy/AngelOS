#[path = "../kernel/src/sync.rs"] mod sync;
#[path = "../kernel/src/pty.rs"] mod pty;

#[test]
fn master_and_slave_exchange_bytes() {
    let mut service = pty::Service::new();
    let id = service.create().unwrap();
    service.attach_slave(id).unwrap();
    service.write(id, 0, b"input").unwrap();
    let mut out = [0; 16];
    assert_eq!(service.read(id, 1, &mut out).unwrap(), 5);
    assert_eq!(&out[..5], b"input");
    service.write(id, 1, b"output").unwrap();
    assert_eq!(service.read(id, 0, &mut out).unwrap(), 6);
    assert_eq!(&out[..6], b"output");
    service.write(id, 1, b"late").unwrap();
    service.close(id, 1);
    assert_eq!(service.read(id, 0, &mut out).unwrap(), 4);
    assert_eq!(&out[..4], b"late");
    service.close(id, 0);
    assert_eq!(service.create().unwrap(), id);
}

#[test]
fn queues_are_bounded_and_close_rejects_io() {
    let mut service = pty::Service::new();
    let id = service.create().unwrap();
    assert_eq!(service.write(id, 0, &[1; pty::QUEUE_BYTES + 1]), Err(pty::Error::Full));
    service.close(id, 0);
    assert_eq!(service.write(id, 0, b"x"), Err(pty::Error::Closed));
}
