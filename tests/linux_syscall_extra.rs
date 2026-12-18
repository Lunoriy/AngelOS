/// Native is the default ABI: native ELF images (OSABI 0) stay on the existing
/// native dispatcher, and only an ELF with OSABI 3 selects the Linux table.
#[test]
fn native_processes_keep_the_native_dispatcher() {
    let mut native_elf = vec![0u8; 64];
    native_elf[0..4].copy_from_slice(b"\x7fELF");
    native_elf[4] = 2;
    native_elf[5] = 1;
    native_elf[7] = 0; // System V, the OSABI of every native AngelOS image

    let mut linux_elf = native_elf.clone();
    linux_elf[7] = 3; // ELFOSABI_LINUX

    assert_eq!(Abi::from_elf(&native_elf), Abi::Native);
    assert_eq!(Abi::from_elf(&linux_elf), Abi::Linux);
    assert_eq!(Abi::from_elf(b""), Abi::Native);
    assert_eq!(Abi::from_elf(b"not an elf"), Abi::Native);
    assert!(!Abi::from_elf(&native_elf).is_linux());
    assert!(Abi::from_elf(&linux_elf).is_linux());

    // Routing keeps the native closure in charge for a native process and
    // never runs the Linux closure there.
    let (result, ran) = linux_syscall::route(
        Abi::from_elf(&native_elf),
        || (0xFFFF_FFFF_FFFF_FFFFu64, "native"),
        || (60u64, "linux"),
    );
    assert_eq!(ran, "native");
    assert_eq!(result, 0xFFFF_FFFF_FFFF_FFFF, "native error value is unchanged");

    let (result, ran) = linux_syscall::route(
        Abi::from_elf(&linux_elf),
        || (0xFFFF_FFFF_FFFF_FFFFu64, "native"),
        || ((-9i64) as u64, "linux"),
    );
    assert_eq!(ran, "linux");
    assert_eq!(result as i64, -9);
}

/// Linux number 0 means read, while native number 0 means write: the two
/// tables must not share a dispatch arm. The Linux dispatcher turns number 0
/// with fd 1 into EBADF (read only accepts stdin), never into a console write.
#[test]
fn linux_number_zero_does_not_run_the_native_write_call() {
    let mut fake = Fake::new();
    let address = fake.buffer_address();
    fake.write_memory(64, b"native");
    let result = fake.call(SYS_READ, [1, address, 6, 0, 0, 0]);
    assert_eq!(result, Outcome::Return(-EBADF));
    assert!(fake.console_out.is_empty(), "no byte was written by number 0");
}

/// The six argument slots are in Linux register order rdi, rsi, rdx, r10, r8,
/// r9. Calls that read fewer registers must ignore the later ones.
#[test]
fn unused_argument_registers_do_not_change_the_result() {
    let mut fake = Fake::new();
    let address = fake.buffer_address();
    fake.write_memory(64, b"ok");
    assert_eq!(
        fake.call(SYS_WRITE, [1, address, 2, 0xDEAD, 0xBEEF, 0xCAFE]),
        Outcome::Return(2)
    );
    assert_eq!(fake.console_out, b"ok");
}

// ---------------------------------------------------------------------------
// Part 2: open, close, descriptor table, read/write offsets
// ---------------------------------------------------------------------------

/// open(2) accepts O_RDONLY, O_WRONLY, O_RDWR, O_CREAT, O_TRUNC and O_APPEND.
/// Unknown flag bits are -EINVAL before any file is touched.
#[test]
fn open_flags_accept_only_the_supported_mask() {
    let mut fake = Fake::new();
    fake.add_file("/data", b"abcdef", 0o644);

    assert_eq!(open_call(&mut fake, "/data", O_RDONLY as u64, 0), Outcome::Return(3));
    assert_eq!(open_call(&mut fake, "/data", O_WRONLY as u64, 0), Outcome::Return(4));
    assert_eq!(close_call(&mut fake, 3), Outcome::Return(0));
    assert_eq!(close_call(&mut fake, 4), Outcome::Return(0));

    // O_RDWR is accepted as a third access mode.
    assert_eq!(open_call(&mut fake, "/data", O_RDWR as u64, 0), Outcome::Return(3));
    assert_eq!(close_call(&mut fake, 3), Outcome::Return(0));
    // Unknown high bits are refused.
    for flags in [0x400000u64, 1 << 32] {
        assert_eq!(
            open_call(&mut fake, "/data", flags, 0),
            Outcome::Return(-EINVAL),
            "flags {:#x}",
            flags
        );
    }
    let combined = (O_WRONLY | O_CREAT | O_TRUNC | O_APPEND) as u64;
    assert_eq!(open_call(&mut fake, "/created", combined, 0o600), Outcome::Return(3));
    assert!(fake.files.contains_key("/created"));
    assert_eq!(fake.files["/created"].mode, 0o600);

    // Missing file without O_CREAT is ENOENT.
    assert_eq!(open_call(&mut fake, "/missing", O_RDONLY as u64, 0), Outcome::Return(-ENOENT));
}

/// O_TRUNC empties an existing file, O_APPEND writes at the end even after a
/// seek, and a directory opens read-only for getdents64 but refuses write flags.
#[test]
fn open_truncate_append_and_directory_rules() {
    let mut fake = Fake::new();
    fake.add_file("/append", b"hello", 0o644);
    let path = "/append";

    // O_TRUNC on a write open empties the file.
    assert_eq!(
        open_call(&mut fake, path, (O_WRONLY | O_TRUNC) as u64, 0),
        Outcome::Return(3)
    );
    assert!(fake.files[path].data.is_empty());
    assert_eq!(close_call(&mut fake, 3), Outcome::Return(0));

    // O_APPEND writes at the end even when the descriptor offset was seeked to 0.
    let fd = match open_call(&mut fake, path, (O_WRONLY | O_APPEND) as u64, 0) {
        Outcome::Return(fd) => fd as u64,
        other => panic!("open failed: {:?}", other),
    };
    assert_eq!(lseek_call(&mut fake, fd, 0, SEEK_SET), Outcome::Return(0));
    fake.write_memory(DATA_OFFSET, b"world");
    let address = fake.address(DATA_OFFSET);
    assert_eq!(
        fake.call(SYS_WRITE, [fd, address, 5, 0, 0, 0]),
        Outcome::Return(5)
    );
    assert_eq!(fake.files[path].data, b"world");
    assert_eq!(fake.fds.offset(fd), 5, "offset follows the appended end");
    assert_eq!(
        fake.call(SYS_WRITE, [fd, address, 5, 0, 0, 0]),
        Outcome::Return(5)
    );
    assert_eq!(fake.files[path].data, b"worldworld");
    assert_eq!(close_call(&mut fake, fd), Outcome::Return(0));

    // A write open on an existing file plus O_APPEND keeps old bytes.
    assert_eq!(
        open_call(&mut fake, path, (O_WRONLY | O_APPEND) as u64, 0),
        Outcome::Return(3)
    );
    fake.write_memory(DATA_OFFSET, b"!");
    let address = fake.address(DATA_OFFSET);
    assert_eq!(
        fake.call(SYS_WRITE, [3, address, 1, 0, 0, 0]),
        Outcome::Return(1)
    );
    assert_eq!(fake.files[path].data, b"worldworld!");
    assert_eq!(close_call(&mut fake, 3), Outcome::Return(0));

    // O_CREAT without O_TRUNC leaves an existing file intact.
    fake.add_file("/keep", b"keep", 0o644);
    assert_eq!(
        open_call(&mut fake, "/keep", (O_WRONLY | O_CREAT) as u64, 0o644),
        Outcome::Return(3)
    );
    assert_eq!(fake.files["/keep"].data, b"keep");
    assert_eq!(close_call(&mut fake, 3), Outcome::Return(0));

    // Directories open read-only, refuse write flags, and read/write fail.
    assert_eq!(fake.add_dir("/dir", 0o755) > 0, true);
    assert_eq!(open_call(&mut fake, "/dir", O_RDONLY as u64, 0), Outcome::Return(3));
    assert_eq!(
        open_call(&mut fake, "/dir", (O_RDONLY | O_WRONLY) as u64, 0),
        Outcome::Return(-EISDIR)
    );
    assert_eq!(
        open_call(&mut fake, "/dir", O_WRONLY as u64, 0),
        Outcome::Return(-EISDIR)
    );
    fake.write_memory(DATA_OFFSET, b"x");
    let address = fake.address(DATA_OFFSET);
    assert_eq!(
        fake.call(SYS_READ, [3, address, 1, 0, 0, 0]),
        Outcome::Return(-EISDIR)
    );
    assert_eq!(close_call(&mut fake, 3), Outcome::Return(0));
}

/// close(3) closes console and file descriptors; open(2) reuses the lowest
/// free number, and a full 32-entry table returns -EMFILE.
#[test]
fn close_reuses_the_lowest_free_descriptor_in_the_32_entry_table() {
    let mut fake = Fake::new();
    for index in 0..30 {
        fake.add_file(&format!("/f{}", index), b"x", 0o644);
    }

    // Lowest free after 0/1/2 is 3, then 4.
    assert_eq!(open_call(&mut fake, "/f0", O_RDONLY as u64, 0), Outcome::Return(3));
    assert_eq!(open_call(&mut fake, "/f1", O_RDONLY as u64, 0), Outcome::Return(4));
    assert_eq!(close_call(&mut fake, 3), Outcome::Return(0));
    assert_eq!(close_call(&mut fake, 3), Outcome::Return(-EBADF));
    assert_eq!(close_call(&mut fake, 99), Outcome::Return(-EBADF));
    assert_eq!(close_call(&mut fake, MAX_FDS as u64), Outcome::Return(-EBADF));
    assert_eq!(open_call(&mut fake, "/f2", O_RDONLY as u64, 0), Outcome::Return(3));

    // Closing console input lets open reuse descriptor 0.
    assert_eq!(close_call(&mut fake, 0), Outcome::Return(0));
    assert_eq!(open_call(&mut fake, "/f3", O_RDONLY as u64, 0), Outcome::Return(0));
    assert_eq!(fake.fds.kind(0), FdKind::File);
    assert_eq!(fake.fds.kind(4), FdKind::File);
    assert_eq!(close_call(&mut fake, 0), Outcome::Return(0));
    assert_eq!(fake.fds.kind(0), FdKind::Closed);

    // Fill every slot: descriptors 0, 5..31 are free, while 1 and 2 stay
    // console and 3 and 4 stay open files.
    let mut opened = Vec::new();
    loop {
        let result = open_call(&mut fake, "/f0", O_RDONLY as u64, 0);
        match result {
            Outcome::Return(fd) if fd >= 0 => opened.push(fd as u64),
            Outcome::Return(code) if code == -EMFILE => break,
            other => panic!("unexpected open result: {:?}", other),
        }
    }
    assert_eq!(opened.len(), MAX_FDS - 4, "1 and 2 remain console, 3 and 4 stay open");
    assert_eq!(opened[0], 0);
    assert_eq!(opened[1], 5);
    assert_eq!(*opened.last().unwrap(), 31);
    assert_eq!(open_call(&mut fake, "/f0", O_RDONLY as u64, 0), Outcome::Return(-EMFILE));
    assert_eq!(fake.fds.kind(1), FdKind::ConsoleOut);
    assert_eq!(fake.fds.kind(2), FdKind::ConsoleOut);

    for fd in opened {
        assert_eq!(close_call(&mut fake, fd), Outcome::Return(0));
    }
    assert_eq!(open_call(&mut fake, "/f0", O_RDONLY as u64, 0), Outcome::Return(0));
}

/// read/write use the descriptor offset; pread64/pwrite64 use an explicit
/// offset and leave the descriptor offset alone. Access mode is enforced.
#[test]
fn read_write_pread_and_pwrite_use_the_right_offsets() {
    let mut fake = Fake::new();
    fake.add_file("/file", b"0123456789", 0o644);
    let fd = match open_call(&mut fake, "/file", O_RDONLY as u64, 0) {
        Outcome::Return(fd) => fd as u64,
        other => panic!("open failed: {:?}", other),
    };

    let buffer = fake.address(STAT_OFFSET);
    assert_eq!(
        fake.call(SYS_READ, [fd, buffer, 4, 0, 0, 0]),
        Outcome::Return(4)
    );
    assert_eq!(fake.memory(STAT_OFFSET, 4), b"0123");
    assert_eq!(fake.fds.offset(fd), 4);

    // pread64 reads at offset 1 and does not move the descriptor offset.
    assert_eq!(
        fake.call(SYS_PREAD64, [fd, buffer, 3, 1, 0, 0]),
        Outcome::Return(3)
    );
    assert_eq!(fake.memory(STAT_OFFSET, 3), b"123");
    assert_eq!(fake.fds.offset(fd), 4);

    // Reading at EOF returns 0, and beyond EOF too.
    assert_eq!(
        fake.call(SYS_PREAD64, [fd, buffer, 4, 10, 0, 0]),
        Outcome::Return(0)
    );
    assert_eq!(
        fake.call(SYS_PREAD64, [fd, buffer, 4, 1 << 40, 0, 0]),
        Outcome::Return(0)
    );

    // write on a read-only descriptor and pwrite on it are EBADF.
    fake.write_memory(DATA_OFFSET, b"ZZ");
    let data = fake.address(DATA_OFFSET);
    assert_eq!(
        fake.call(SYS_WRITE, [fd, data, 2, 0, 0, 0]),
        Outcome::Return(-EBADF)
    );
    assert_eq!(
        fake.call(SYS_PWRITE64, [fd, data, 2, 0, 0, 0]),
        Outcome::Return(-EBADF)
    );
    // pread64 rejects a negative offset.
    assert_eq!(
        fake.call(SYS_PREAD64, [fd, buffer, 1, (-1i64) as u64, 0, 0]),
        Outcome::Return(-EINVAL)
    );
    assert_eq!(close_call(&mut fake, fd), Outcome::Return(0));

    // A write-only descriptor writes at its offset and pwrite at the given offset.
    let fd = match open_call(&mut fake, "/file", O_WRONLY as u64, 0) {
        Outcome::Return(fd) => fd as u64,
        other => panic!("open failed: {:?}", other),
    };
    assert_eq!(
        fake.call(SYS_PWRITE64, [fd, data, 2, 2, 0, 0]),
        Outcome::Return(2)
    );
    assert_eq!(fake.files["/file"].data, b"01ZZ456789");
    assert_eq!(fake.fds.offset(fd), 0, "pwrite64 does not move the offset");
    fake.write_memory(DATA_OFFSET, b"ab");
    assert_eq!(
        fake.call(SYS_WRITE, [fd, data, 2, 0, 0, 0]),
        Outcome::Return(2)
    );
    assert_eq!(fake.files["/file"].data, b"abZZ456789");
    assert_eq!(fake.fds.offset(fd), 2);

    // A read on a write-only descriptor is EBADF; pwrite can zero-fill a gap.
    assert_eq!(
        fake.call(SYS_READ, [fd, buffer, 1, 0, 0, 0]),
        Outcome::Return(-EBADF)
    );
    assert_eq!(
        fake.call(SYS_PREAD64, [fd, buffer, 1, 0, 0, 0]),
        Outcome::Return(-EBADF)
    );
    fake.write_memory(DATA_OFFSET, b"E");
    assert_eq!(
        fake.call(SYS_PWRITE64, [fd, data, 1, 12, 0, 0]),
        Outcome::Return(1)
    );
    assert_eq!(fake.files["/file"].data, b"abZZ456789\0\0E");
    assert_eq!(fake.fds.offset(fd), 2);
    assert_eq!(close_call(&mut fake, fd), Outcome::Return(0));

    // Zero length does not touch the buffer, but bad descriptors still fail.
    assert_eq!(
        fake.call(SYS_READ, [99, 0, 0, 0, 0, 0]),
        Outcome::Return(-EBADF)
    );
}

/// lseek(8) supports SEEK_SET, SEEK_CUR and SEEK_END, rejects negative results
/// and unknown whence values, and keeps the console out of the file path.
#[test]
fn lseek_supports_set_cur_end_and_rejects_bad_requests() {
    let mut fake = Fake::new();
    fake.add_file("/seek", b"0123456789", 0o644);
    let fd = match open_call(&mut fake, "/seek", O_RDONLY as u64, 0) {
        Outcome::Return(fd) => fd as u64,
        other => panic!("open failed: {:?}", other),
    };

    assert_eq!(lseek_call(&mut fake, fd, 3, SEEK_SET), Outcome::Return(3));
    assert_eq!(lseek_call(&mut fake, fd, 2, SEEK_CUR), Outcome::Return(5));
    assert_eq!(lseek_call(&mut fake, fd, -2, SEEK_END), Outcome::Return(8));
    assert_eq!(fake.fds.offset(fd), 8);

    let buffer = fake.address(STAT_OFFSET);
    assert_eq!(
        fake.call(SYS_READ, [fd, buffer, 4, 0, 0, 0]),
        Outcome::Return(2)
    );
    assert_eq!(fake.memory(STAT_OFFSET, 2), b"89");

    assert_eq!(lseek_call(&mut fake, fd, 0, SEEK_SET), Outcome::Return(0));
    assert_eq!(lseek_call(&mut fake, fd, -1, SEEK_SET), Outcome::Return(-EINVAL));
    assert_eq!(lseek_call(&mut fake, fd, 10, SEEK_END), Outcome::Return(20));
    assert_eq!(lseek_call(&mut fake, fd, -1, SEEK_CUR), Outcome::Return(19));
    assert_eq!(lseek_call(&mut fake, fd, 0, 3), Outcome::Return(-EINVAL));
    assert_eq!(lseek_call(&mut fake, 1, 0, SEEK_SET), Outcome::Return(-ESPIPE));
    assert_eq!(lseek_call(&mut fake, 0, 0, SEEK_SET), Outcome::Return(-ESPIPE));
    assert_eq!(lseek_call(&mut fake, 9, 0, SEEK_SET), Outcome::Return(-EBADF));
    assert_eq!(lseek_call(&mut fake, MAX_FDS as u64, 0, SEEK_SET), Outcome::Return(-EBADF));
    assert_eq!(close_call(&mut fake, fd), Outcome::Return(0));
    assert_eq!(lseek_call(&mut fake, fd, 0, SEEK_SET), Outcome::Return(-EBADF));
}

// ---------------------------------------------------------------------------
// Part 2: fstat, newfstatat, mkdir, unlink, getdents64
// ---------------------------------------------------------------------------

/// fstat(5) writes the 144-byte Linux x86-64 `struct stat` at the exact byte
/// offsets: mode, size, uid/gid, block counts and the three inode timestamps.
#[test]
fn fstat_fills_the_linux_stat_layout_at_the_correct_offsets() {
    assert_eq!(STAT_SIZE, 144);
    let mut fake = Fake::new();
    let ino = fake.add_file("/stat", &[b'x'; 4097], 0o640);
    {
        let node = fake.files.get_mut("/stat").unwrap();
        node.atime = 1000;
        node.mtime = 2000;
        node.ctime = 3000;
    }
    let fd = match open_call(&mut fake, "/stat", O_RDONLY as u64, 0) {
        Outcome::Return(fd) => fd as u64,
        other => panic!("open failed: {:?}", other),
    };
    let stat_address = fake.address(STAT_OFFSET);
    assert_eq!(
        fake.call(SYS_FSTAT, [fd, stat_address, 0, 0, 0, 0]),
        Outcome::Return(0)
    );
    let bytes = fake.memory(STAT_OFFSET, STAT_SIZE).to_vec();

    assert_eq!(read_u64(&bytes, 0), 0, "st_dev at 0");
    assert_eq!(read_u64(&bytes, 8), ino, "st_ino at 8");
    assert_eq!(read_u64(&bytes, 16), 1, "st_nlink at 16");
    assert_eq!(read_u32(&bytes, 24), S_IFREG | 0o640, "st_mode at 24");
    assert_eq!(read_u32(&bytes, 24) & S_IFMT, S_IFREG, "file type bits");
    assert_eq!(read_u32(&bytes, 28), 0, "st_uid at 28");
    assert_eq!(read_u32(&bytes, 32), 0, "st_gid at 32");
    assert_eq!(read_u32(&bytes, 36), 0, "padding at 36");
    assert_eq!(read_u64(&bytes, 40), 0, "st_rdev at 40");
    assert_eq!(read_i64(&bytes, 48), 4097, "st_size at 48");
    assert_eq!(read_i64(&bytes, 56), 4096, "st_blksize at 56");
    assert_eq!(read_i64(&bytes, 64), 9, "st_blocks at 64");
    assert_eq!(read_i64(&bytes, 72), 1000, "st_atime at 72");
    assert_eq!(read_i64(&bytes, 80), 0, "st_atime_nsec at 80");
    assert_eq!(read_i64(&bytes, 88), 2000, "st_mtime at 88");
    assert_eq!(read_i64(&bytes, 96), 0, "st_mtime_nsec at 96");
    assert_eq!(read_i64(&bytes, 104), 3000, "st_ctime at 104");
    assert_eq!(read_i64(&bytes, 112), 0, "st_ctime_nsec at 112");
    assert!(bytes[120..144].iter().all(|byte| *byte == 0), "reserved tail zero");

    // A directory reports S_IFDIR and nlink 2.
    let dir_ino = fake.add_dir("/statdir", 0o750);
    let dirfd = match open_call(&mut fake, "/statdir", O_RDONLY as u64, 0) {
        Outcome::Return(fd) => fd as u64,
        other => panic!("open dir failed: {:?}", other),
    };
    assert_eq!(
        fake.call(SYS_FSTAT, [dirfd, stat_address, 0, 0, 0, 0]),
        Outcome::Return(0)
    );
    let bytes = fake.memory(STAT_OFFSET, STAT_SIZE).to_vec();
    assert_eq!(read_u32(&bytes, 24), S_IFDIR | 0o750);
    assert_eq!(read_u64(&bytes, 8), dir_ino);
    assert_eq!(read_u64(&bytes, 16), 2);
    assert_eq!(read_i64(&bytes, 48), 0);

    // Console descriptors have a character-device stat.
    assert_eq!(
        fake.call(SYS_FSTAT, [1, stat_address, 0, 0, 0, 0]),
        Outcome::Return(0)
    );
    let bytes = fake.memory(STAT_OFFSET, STAT_SIZE).to_vec();
    assert_eq!(read_u32(&bytes, 24) & S_IFMT, S_IFCHR);

    // Bad descriptor and bad pointers.
    assert_eq!(
        fake.call(SYS_FSTAT, [9, stat_address, 0, 0, 0, 0]),
        Outcome::Return(-EBADF)
    );
    for bad in [0u64, 0xFFFF_8000_0000_0000, USER_BASE + 0x2000, USER_LIMIT - 8] {
        assert_eq!(
            fake.call(SYS_FSTAT, [fd, bad, 0, 0, 0, 0]),
            Outcome::Return(-EFAULT),
            "fstat buffer {:#x}",
            bad
        );
    }
    assert_eq!(close_call(&mut fake, fd), Outcome::Return(0));
    assert_eq!(close_call(&mut fake, dirfd), Outcome::Return(0));
}

/// newfstatat(262) stats an absolute path with AT_FDCWD, resolves a relative
/// path against an open directory descriptor, and validates flags and pointers.
#[test]
fn newfstatat_stats_paths_and_validates_arguments() {
    let mut fake = Fake::new();
    let ino = fake.add_file("/target", b"payload", 0o600);
    fake.add_dir("/dir", 0o755);
    fake.add_file("/dir/child", b"kid", 0o644);

    put_cstr(&mut fake, PATH_OFFSET, "/target");
    let path_address = fake.address(PATH_OFFSET);
    let stat_address = fake.address(STAT_OFFSET);
    assert_eq!(
        fake.call(SYS_NEWFSTATAT, [AT_FDCWD, path_address, stat_address, 0, 0, 0]),
        Outcome::Return(0)
    );
    let bytes = fake.memory(STAT_OFFSET, STAT_SIZE).to_vec();
    assert_eq!(read_u64(&bytes, 8), ino);
    assert_eq!(read_u32(&bytes, 24), S_IFREG | 0o600);
    assert_eq!(read_i64(&bytes, 48), 7);
    assert_eq!(read_i64(&bytes, 88), fake.realtime.seconds, "mtime from inode");

    // AT_SYMLINK_NOFOLLOW is accepted (there are no symlinks); other flags are EINVAL.
    assert_eq!(
        fake.call(
            SYS_NEWFSTATAT,
            [AT_FDCWD, path_address, stat_address, AT_SYMLINK_NOFOLLOW as u64, 0, 0]
        ),
        Outcome::Return(0)
    );
    assert_eq!(
        fake.call(SYS_NEWFSTATAT, [AT_FDCWD, path_address, stat_address, 0x2000, 0, 0]),
        Outcome::Return(-EINVAL)
    );

    // Relative path below an open directory fd.
    let dirfd = match open_call(&mut fake, "/dir", O_RDONLY as u64, 0) {
        Outcome::Return(fd) => fd as u64,
        other => panic!("open dir failed: {:?}", other),
    };
    put_cstr(&mut fake, PATH_OFFSET, "child");
    assert_eq!(
        fake.call(SYS_NEWFSTATAT, [dirfd, path_address, stat_address, 0, 0, 0]),
        Outcome::Return(0)
    );
    let bytes = fake.memory(STAT_OFFSET, STAT_SIZE).to_vec();
    assert_eq!(read_i64(&bytes, 48), 3);
    assert_eq!(read_u32(&bytes, 24), S_IFREG | 0o644);

    // A regular file descriptor is not a directory base; a bad dirfd is EBADF.
    let filefd = match open_call(&mut fake, "/target", O_RDONLY as u64, 0) {
        Outcome::Return(fd) => fd as u64,
        other => panic!("open file failed: {:?}", other),
    };
    put_cstr(&mut fake, PATH_OFFSET, "child");
    assert_eq!(
        fake.call(SYS_NEWFSTATAT, [filefd, path_address, stat_address, 0, 0, 0]),
        Outcome::Return(-ENOTDIR)
    );
    assert_eq!(
        fake.call(SYS_NEWFSTATAT, [77, path_address, stat_address, 0, 0, 0]),
        Outcome::Return(-EBADF)
    );

    // Missing path, bad path pointer, bad stat buffer and a path at the length cap.
    put_cstr(&mut fake, PATH_OFFSET, "/missing");
    assert_eq!(
        fake.call(SYS_NEWFSTATAT, [AT_FDCWD, path_address, stat_address, 0, 0, 0]),
        Outcome::Return(-ENOENT)
    );
    for bad_path in [0u64, 0xFFFF_8000_0000_0000, USER_BASE + 0x2000, u64::MAX - 1] {
        assert_eq!(
            fake.call(SYS_NEWFSTATAT, [AT_FDCWD, bad_path, stat_address, 0, 0, 0]),
            Outcome::Return(-EFAULT)
        );
    }
    put_cstr(&mut fake, PATH_OFFSET, "/target");
    for bad_stat in [0u64, 0xFFFF_8000_0000_0000, USER_BASE + 0x2000, USER_LIMIT - 8] {
        assert_eq!(
            fake.call(SYS_NEWFSTATAT, [AT_FDCWD, path_address, bad_stat, 0, 0, 0]),
            Outcome::Return(-EFAULT)
        );
    }
    assert_eq!(close_call(&mut fake, dirfd), Outcome::Return(0));
    assert_eq!(close_call(&mut fake, filefd), Outcome::Return(0));
}

/// mkdir(83) creates a directory with the masked mode, unlink(87) removes a
/// regular file, and both map VFS failures to Linux errno values.
#[test]
fn mkdir_and_unlink_use_modes_and_report_errno() {
    let mut fake = Fake::new();
    put_cstr(&mut fake, PATH_OFFSET, "/newdir");
    let path_address = fake.address(PATH_OFFSET);
    assert_eq!(
        fake.call(SYS_MKDIR, [path_address, 0o1750, 0, 0, 0, 0]),
        Outcome::Return(0)
    );
    let node = fake.files.get("/newdir").unwrap();
    assert!(node.is_dir);
    assert_eq!(node.mode, 0o750, "special bits are masked off");
    assert_eq!(
        fake.call(SYS_MKDIR, [path_address, 0o755, 0, 0, 0, 0]),
        Outcome::Return(-EEXIST)
    );

    put_cstr(&mut fake, PATH_OFFSET, "/missing/dir");
    assert_eq!(
        fake.call(SYS_MKDIR, [path_address, 0o755, 0, 0, 0, 0]),
        Outcome::Return(-ENOENT)
    );
    for bad in [0u64, 0xFFFF_8000_0000_0000, USER_BASE + 0x2000] {
        assert_eq!(
            fake.call(SYS_MKDIR, [bad, 0o755, 0, 0, 0, 0]),
            Outcome::Return(-EFAULT)
        );
    }

    let ino = fake.add_file("/todelete", b"bye", 0o644);
    assert!(ino > 0);
    put_cstr(&mut fake, PATH_OFFSET, "/todelete");
    assert_eq!(
        fake.call(SYS_UNLINK, [path_address, 0, 0, 0, 0, 0]),
        Outcome::Return(0)
    );
    assert!(!fake.files.contains_key("/todelete"));
    assert_eq!(
        fake.call(SYS_UNLINK, [path_address, 0, 0, 0, 0, 0]),
        Outcome::Return(-ENOENT)
    );

    put_cstr(&mut fake, PATH_OFFSET, "/newdir");
    assert_eq!(
        fake.call(SYS_UNLINK, [path_address, 0, 0, 0, 0, 0]),
        Outcome::Return(-EISDIR)
    );
    for bad in [0u64, 0xFFFF_8000_0000_0000, USER_BASE + 0x2000] {
        assert_eq!(
            fake.call(SYS_UNLINK, [bad, 0, 0, 0, 0, 0]),
            Outcome::Return(-EFAULT)
        );
    }
}

/// Paths are capped at 240 bytes (without NUL), rejected with -ENAMETOOLONG
/// beyond that, and copied through the same pointer checks as other buffers.
#[test]
fn path_limit_is_240_bytes_and_bad_path_pointers_are_efault() {
    let mut fake = Fake::new();
    let max_path = format!("/{}", "a".repeat(PATH_MAX - 1));
    assert_eq!(max_path.len(), PATH_MAX);
    assert_eq!(
        open_call(&mut fake, &max_path, (O_WRONLY | O_CREAT) as u64, 0o644),
        Outcome::Return(3)
    );
    assert_eq!(close_call(&mut fake, 3), Outcome::Return(0));

    let too_long = format!("/{}", "a".repeat(PATH_MAX));
    assert_eq!(too_long.len(), PATH_MAX + 1);
    assert_eq!(
        open_call(&mut fake, &too_long, O_RDONLY as u64, 0),
        Outcome::Return(-ENAMETOOLONG)
    );
    assert_eq!(
        open_call(&mut fake, &too_long, (O_WRONLY | O_CREAT) as u64, 0o644),
        Outcome::Return(-ENAMETOOLONG)
    );
    put_cstr(&mut fake, PATH_OFFSET, &too_long);
    let address = fake.address(PATH_OFFSET);
    assert_eq!(
        fake.call(SYS_MKDIR, [address, 0o755, 0, 0, 0, 0]),
        Outcome::Return(-ENAMETOOLONG)
    );
    assert_eq!(
        fake.call(SYS_UNLINK, [address, 0, 0, 0, 0, 0]),
        Outcome::Return(-ENAMETOOLONG)
    );
    let stat_address = fake.address(STAT_OFFSET);
    assert_eq!(
        fake.call(SYS_NEWFSTATAT, [AT_FDCWD, address, stat_address, 0, 0, 0]),
        Outcome::Return(-ENAMETOOLONG)
    );

    // A 240-byte unterminated buffer starting at the last byte of memory is
    // EFAULT once the copy reaches an unmapped byte, not ENAMETOOLONG.
    let last = fake.memory.len() - 1;
    let end_address = fake.address(last);
    fake.memory[last] = b'a';
    assert_eq!(
        fake.call(SYS_OPEN, [end_address, O_RDONLY as u64, 0, 0, 0, 0]),
        Outcome::Return(-EFAULT)
    );
    // An embedded NUL ends the path: the file "/bad" does not exist.
    assert_eq!(
        open_call(&mut fake, "/bad\0inside", O_RDONLY as u64, 0),
        Outcome::Return(-ENOENT)
    );
}

/// getdents64(217) emits 8-byte aligned linux_dirent64 records for ".", ".."
/// and the real entries, in order, and returns 0 at the end of the directory.
#[test]
fn getdents64_emits_aligned_records_for_dot_dotdot_and_children() {
    let mut fake = Fake::new();
    let dir_ino = fake.add_dir("/dir", 0o755);
    let file_ino = fake.add_file("/dir/b.txt", b"file", 0o644);
    let sub_ino = fake.add_dir("/dir/sub", 0o755);
    fake.add_file("/dir/a.bin", b"bin", 0o644);
    assert_eq!(fake.files["/"].ino, 1);

    let dirfd = match open_call(&mut fake, "/dir", O_RDONLY as u64, 0) {
        Outcome::Return(fd) => fd as u64,
        other => panic!("open dir failed: {:?}", other),
    };
    let buffer = fake.address(DIRENTS_OFFSET);
    let result = fake.call(SYS_GETDENTS64, [dirfd, buffer, DIRENTS_COUNT as u64, 0, 0, 0]);
    let written = match result {
        Outcome::Return(bytes) => bytes as usize,
        other => panic!("getdents64 failed: {:?}", other),
    };
    assert!(written > 0);
    let bytes = fake.memory(DIRENTS_OFFSET, written).to_vec();
    let records = parse_dirents(&bytes);
    let names: Vec<&str> = records.iter().map(|item| item.3.as_str()).collect();
    assert_eq!(names, vec![".", "..", "a.bin", "b.txt", "sub"]);

    assert_eq!(records[0].0, dir_ino, ". inode is the directory inode");
    assert_eq!(records[0].2, DT_DIR);
    assert_eq!(records[0].1, 1, "d_off points at the next record");
    assert_eq!(records[1].0, fake.files["/"].ino, ".. inode is the parent inode");
    assert_eq!(records[1].2, DT_DIR);
    assert_eq!(records[1].1, 2);
    assert_eq!(records[2].0, fake.files["/dir/a.bin"].ino);
    assert_eq!(records[2].2, DT_REG);
    assert_eq!(records[3].0, file_ino);
    assert_eq!(records[3].2, DT_REG);
    assert_eq!(records[4].0, sub_ino);
    assert_eq!(records[4].2, DT_DIR);
    assert_eq!(records[4].1, 5);

    // Check the raw header of the first record: ino at 0, off at 8, reclen at
    // 16, type at 18, name at 19, padded to 24 bytes for ".".
    assert_eq!(u16::from_le_bytes([bytes[16], bytes[17]]) as usize, 24);
    assert_eq!(bytes[18], DT_DIR);
    assert_eq!(bytes[19], b'.');
    assert_eq!(bytes[20], 0);
    assert!(bytes[21..24].iter().all(|byte| *byte == 0));

    // Second call is at the end of the directory.
    assert_eq!(
        fake.call(SYS_GETDENTS64, [dirfd, buffer, DIRENTS_COUNT as u64, 0, 0, 0]),
        Outcome::Return(0)
    );

    // Seek back on the directory and read with a buffer that holds only one
    // record; the next call continues with the following record.
    assert_eq!(lseek_call(&mut fake, dirfd, 0, SEEK_SET), Outcome::Return(0));
    assert_eq!(
        fake.call(SYS_GETDENTS64, [dirfd, buffer, 24, 0, 0, 0]),
        Outcome::Return(24)
    );
    let first = parse_dirents(&fake.memory(DIRENTS_OFFSET, 24).to_vec());
    assert_eq!(first[0].3, ".");
    let second = fake.call(SYS_GETDENTS64, [dirfd, buffer, 24, 0, 0, 0]);
    assert_eq!(second, Outcome::Return(24));
    let second = parse_dirents(&fake.memory(DIRENTS_OFFSET, 24).to_vec());
    assert_eq!(second[0].3, "..");

    // A buffer too small for the next record returns EINVAL without consuming it.
    assert_eq!(lseek_call(&mut fake, dirfd, 0, SEEK_SET), Outcome::Return(0));
    assert_eq!(
        fake.call(SYS_GETDENTS64, [dirfd, buffer, 8, 0, 0, 0]),
        Outcome::Return(-EINVAL)
    );
    assert_eq!(fake.fds.offset(dirfd), 0);

    // Error paths: regular file, console fd, closed fd, bad pointer.
    let filefd = match open_call(&mut fake, "/dir/b.txt", O_RDONLY as u64, 0) {
        Outcome::Return(fd) => fd as u64,
        other => panic!("open file failed: {:?}", other),
    };
    assert_eq!(
        fake.call(SYS_GETDENTS64, [filefd, buffer, 64, 0, 0, 0]),
        Outcome::Return(-ENOTDIR)
    );
    assert_eq!(
        fake.call(SYS_GETDENTS64, [1, buffer, 64, 0, 0, 0]),
        Outcome::Return(-ENOTDIR)
    );
    assert_eq!(
        fake.call(SYS_GETDENTS64, [30, buffer, 64, 0, 0, 0]),
        Outcome::Return(-EBADF)
    );
    assert_eq!(
        fake.call(SYS_GETDENTS64, [dirfd, buffer, 0, 0, 0, 0]),
        Outcome::Return(-EINVAL)
    );
    for bad in [0u64, 0xFFFF_8000_0000_0000, USER_BASE + 0x2000, USER_LIMIT - 8] {
        assert_eq!(
            fake.call(SYS_GETDENTS64, [dirfd, bad, 64, 0, 0, 0]),
            Outcome::Return(-EFAULT)
        );
    }
    assert_eq!(close_call(&mut fake, filefd), Outcome::Return(0));
    assert_eq!(close_call(&mut fake, dirfd), Outcome::Return(0));
}

// ---------------------------------------------------------------------------
// Part 2: mmap, munmap, mprotect
// ---------------------------------------------------------------------------

/// mmap(9) accepts only MAP_PRIVATE|MAP_ANONYMOUS, validates protection,
/// length and offset, and returns page-aligned addresses.
#[test]
fn mmap_is_only_private_anonymous_and_page_aligned() {
    let mut fake = Fake::new();
    let flags = MAP_PRIVATE | MAP_ANONYMOUS;
    let first = fake.call(
        SYS_MMAP,
        [0, 4096, PROT_READ | PROT_WRITE, flags, u64::MAX, 0],
    );
    let first = match first {
        Outcome::Return(address) => address as u64,
        other => panic!("mmap failed: {:?}", other),
    };
    assert_eq!(first % 4096, 0);
    assert_eq!(first, MMAP_BASE);

    // A non-NULL address is a hint; the mapping is still page aligned. A
    // non-page-multiple length is rounded up for the next address.
    let second = fake.call(
        SYS_MMAP,
        [0x1234, 1, PROT_READ, flags, u64::MAX, 0],
    );
    let second = match second {
        Outcome::Return(address) => address as u64,
        other => panic!("mmap failed: {:?}", other),
    };
    assert_eq!(second % 4096, 0);
    assert_eq!(second, first + 4096);

    // Flags: shared, missing private, missing anonymous, MAP_FIXED, unknown.
    let shared = MAP_SHARED | MAP_ANONYMOUS;
    for bad_flags in [
        shared,
        MAP_PRIVATE,
        MAP_ANONYMOUS,
        MAP_PRIVATE | MAP_ANONYMOUS | MAP_FIXED,
        MAP_PRIVATE | MAP_ANONYMOUS | 0x40,
        0,
    ] {
        assert_eq!(
            fake.call(SYS_MMAP, [0, 4096, PROT_READ, bad_flags, u64::MAX, 0]),
            Outcome::Return(-EINVAL),
            "flags {:#x}",
            bad_flags
        );
    }

    // Protection bits: unknown bit and W+X are refused.
    assert_eq!(
        fake.call(SYS_MMAP, [0, 4096, 8, flags, u64::MAX, 0]),
        Outcome::Return(-EINVAL)
    );
    assert_eq!(
        fake.call(SYS_MMAP, [0, 4096, PROT_WRITE | PROT_EXEC, flags, u64::MAX, 0]),
        Outcome::Return(-EINVAL)
    );
    // Length zero and an unaligned offset are refused.
    assert_eq!(
        fake.call(SYS_MMAP, [0, 0, PROT_READ, flags, u64::MAX, 0]),
        Outcome::Return(-EINVAL)
    );
    assert_eq!(
        fake.call(SYS_MMAP, [0, 4096, PROT_READ, flags, u64::MAX, 128]),
        Outcome::Return(-EINVAL)
    );
    // Executable non-writable memory is allowed.
    assert!(matches!(
        fake.call(SYS_MMAP, [0, 4096, PROT_EXEC, flags, u64::MAX, 0]),
        Outcome::Return(address) if address > 0
    ));
}

/// mmap returns -ENOMEM once the region is exhausted; munmap only accepts a
/// complete mapping and leaves everything untouched on a partial or bad range.
#[test]
fn mmap_exhaustion_and_munmap_full_or_partial_ranges() {
    let mut fake = Fake::new();
    fake.mmap_limit = MMAP_BASE + 3 * 4096;
    let flags = MAP_PRIVATE | MAP_ANONYMOUS;
    let prot = PROT_READ | PROT_WRITE;

    let first = match fake.call(SYS_MMAP, [0, 2 * 4096, prot, flags, u64::MAX, 0]) {
        Outcome::Return(address) => address as u64,
        other => panic!("mmap failed: {:?}", other),
    };
    assert_eq!(first, MMAP_BASE);
    // Only one page is left; two pages must fail with -ENOMEM.
    assert_eq!(
        fake.call(SYS_MMAP, [0, 2 * 4096, prot, flags, u64::MAX, 0]),
        Outcome::Return(-ENOMEM)
    );
    // One more page fits and exhausts the region.
    assert_eq!(
        fake.call(SYS_MMAP, [0, 4096, prot, flags, u64::MAX, 0]),
        Outcome::Return((MMAP_BASE + 2 * 4096) as i64)
    );
    assert_eq!(
        fake.call(SYS_MMAP, [0, 4096, prot, flags, u64::MAX, 0]),
        Outcome::Return(-ENOMEM)
    );
    // A request larger than the region fails too.
    assert_eq!(
        fake.call(SYS_MMAP, [0, 1 << 30, prot, flags, u64::MAX, 0]),
        Outcome::Return(-ENOMEM)
    );

    // munmap validations: alignment, zero length, overflow, unknown range.
    assert_eq!(
        fake.call(SYS_MUNMAP, [first + 1, 4096, 0, 0, 0, 0]),
        Outcome::Return(-EINVAL)
    );
    assert_eq!(
        fake.call(SYS_MUNMAP, [first, 0, 0, 0, 0, 0]),
        Outcome::Return(-EINVAL)
    );
    assert_eq!(
        fake.call(SYS_MUNMAP, [first, u64::MAX, 0, 0, 0, 0]),
        Outcome::Return(-EINVAL)
    );
    assert_eq!(
        fake.call(SYS_MUNMAP, [MMAP_BASE - 4096, 4096, 0, 0, 0, 0]),
        Outcome::Return(-EINVAL)
    );

    // A partial range of the two-page mapping is -EINVAL and changes nothing.
    assert_eq!(
        fake.call(SYS_MUNMAP, [first, 4096, 0, 0, 0, 0]),
        Outcome::Return(-EINVAL)
    );
    assert_eq!(
        fake.call(SYS_MUNMAP, [first, 3 * 4096, 0, 0, 0, 0]),
        Outcome::Return(-EINVAL)
    );
    assert!(fake.mappings.contains(&(first, first + 2 * 4096)));
    assert_eq!(fake.mappings.len(), 2, "failed unmaps keep both mappings");

    // Unmapping the complete range succeeds, once.
    assert_eq!(
        fake.call(SYS_MUNMAP, [first, 2 * 4096, 0, 0, 0, 0]),
        Outcome::Return(0)
    );
    assert!(!fake.mappings.contains(&(first, first + 2 * 4096)));
    assert_eq!(fake.mappings.len(), 1);
    assert_eq!(
        fake.call(SYS_MUNMAP, [first, 2 * 4096, 0, 0, 0, 0]),
        Outcome::Return(-EINVAL)
    );
    // The other mapping is still there and still unmaps as a whole.
    assert_eq!(
        fake.call(SYS_MUNMAP, [MMAP_BASE + 2 * 4096, 4096, 0, 0, 0, 0]),
        Outcome::Return(0)
    );
    assert!(fake.mappings.is_empty());
}

/// mprotect(10) may return -ENOSYS in this slice.
#[test]
fn mprotect_returns_enosys() {
    let mut fake = Fake::new();
    assert_eq!(
        fake.call(SYS_MPROTECT, [MMAP_BASE, 4096, PROT_READ, 0, 0, 0]),
        Outcome::Return(-ENOSYS)
    );
}

// ---------------------------------------------------------------------------
// Part 2: clock_gettime, nanosleep
// ---------------------------------------------------------------------------

/// clock_gettime(228) fills a 16-byte timespec for CLOCK_REALTIME and
/// CLOCK_MONOTONIC. Values are non-zero and the monotonic clock never goes
/// backwards; bad clocks and bad pointers are rejected.
#[test]
fn clock_gettime_returns_nonzero_monotonic_timespecs() {
    let mut fake = Fake::new();
    fake.realtime = TimeSpec {
        seconds: 1_765_000_123,
        nanoseconds: 987_654_321,
    };
    fake.monotonic = TimeSpec {
        seconds: 42,
        nanoseconds: 500_000_000,
    };
    let address = fake.address(STAT_OFFSET);

    assert_eq!(
        fake.call(SYS_CLOCK_GETTIME, [CLOCK_REALTIME as u64, address, 0, 0, 0, 0]),
        Outcome::Return(0)
    );
    let realtime = parse_timespec(fake.memory(STAT_OFFSET, 16));
    assert_eq!(realtime, fake.realtime);
    assert!(realtime.seconds > 0 && realtime.nanoseconds > 0);
    assert_eq!(read_i64(fake.memory(STAT_OFFSET, 16), 0), 1_765_000_123);
    assert_eq!(read_i64(fake.memory(STAT_OFFSET, 16), 8), 987_654_321);

    assert_eq!(
        fake.call(SYS_CLOCK_GETTIME, [CLOCK_MONOTONIC as u64, address, 0, 0, 0, 0]),
        Outcome::Return(0)
    );
    let first = parse_timespec(fake.memory(STAT_OFFSET, 16));
    assert_eq!(first, fake.monotonic);
    assert!(first.seconds > 0 && first.nanoseconds > 0);

    // Advance the monotonic clock: the next reading is strictly later.
    fake.monotonic = TimeSpec {
        seconds: 43,
        nanoseconds: 1_000,
    };
    assert_eq!(
        fake.call(SYS_CLOCK_GETTIME, [CLOCK_MONOTONIC as u64, address, 0, 0, 0, 0]),
        Outcome::Return(0)
    );
    let second = parse_timespec(fake.memory(STAT_OFFSET, 16));
    assert!(
        second.seconds > first.seconds
            || (second.seconds == first.seconds && second.nanoseconds >= first.nanoseconds)
    );
    assert!(second.nanoseconds < 1_000_000_000);

    // Invalid clock id and bad pointers.
    for clock in [2u64, 3, 99, u64::MAX] {
        assert_eq!(
            fake.call(SYS_CLOCK_GETTIME, [clock, address, 0, 0, 0, 0]),
            Outcome::Return(-EINVAL)
        );
    }
    for bad in [0u64, 0xFFFF_8000_0000_0000, USER_BASE + 0x2000, USER_LIMIT - 8] {
        assert_eq!(
            fake.call(SYS_CLOCK_GETTIME, [CLOCK_REALTIME as u64, bad, 0, 0, 0, 0]),
            Outcome::Return(-EFAULT)
        );
    }
}

/// nanosleep(35) copies the request timespec, rejects negative or out-of-range
/// fields, and passes the duration to the scheduler sleep service.
#[test]
fn nanosleep_passes_duration_and_rejects_bad_timespecs() {
    let mut fake = Fake::new();
    let request = fake.address(STAT_OFFSET);
    fake.memory[STAT_OFFSET..STAT_OFFSET + 16].copy_from_slice(&TimeSpec {
        seconds: 0,
        nanoseconds: 250_000_000,
    }.to_bytes());
    assert_eq!(
        fake.call(SYS_NANOSLEEP, [request, 0, 0, 0, 0, 0]),
        Outcome::Return(0)
    );
    assert_eq!(fake.sleeps.last().copied(), Some((0, 250_000_000)));

    fake.memory[STAT_OFFSET..STAT_OFFSET + 16].copy_from_slice(&TimeSpec {
        seconds: 2,
        nanoseconds: 1,
    }.to_bytes());
    assert_eq!(
        fake.call(SYS_NANOSLEEP, [request, 0, 0, 0, 0, 0]),
        Outcome::Return(0)
    );
    assert_eq!(fake.sleeps.last().copied(), Some((2, 1)));

    // A zero duration still goes through the service (the kernel yields).
    fake.memory[STAT_OFFSET..STAT_OFFSET + 16].copy_from_slice(&TimeSpec::default().to_bytes());
    assert_eq!(
        fake.call(SYS_NANOSLEEP, [request, 0, 0, 0, 0, 0]),
        Outcome::Return(0)
    );
    assert_eq!(fake.sleeps.last().copied(), Some((0, 0)));

    // Invalid timespec values: negative seconds, negative nanoseconds, and
    // nanoseconds at or above one second.
    let invalid = [
        TimeSpec { seconds: -1, nanoseconds: 0 },
        TimeSpec { seconds: 0, nanoseconds: -1 },
        TimeSpec { seconds: 0, nanoseconds: 1_000_000_000 },
        TimeSpec { seconds: 0, nanoseconds: 1_500_000_000 },
        TimeSpec { seconds: i64::MIN, nanoseconds: 0 },
    ];
    let before = fake.sleeps.len();
    for value in invalid {
        fake.memory[STAT_OFFSET..STAT_OFFSET + 16].copy_from_slice(&value.to_bytes());
        assert_eq!(
            fake.call(SYS_NANOSLEEP, [request, 0, 0, 0, 0, 0]),
            Outcome::Return(-EINVAL),
            "{:?}",
            value
        );
    }
    assert_eq!(fake.sleeps.len(), before, "invalid requests never sleep");

    // Bad request pointers are EFAULT; the remaining-time pointer is unused.
    for bad in [0u64, 0xFFFF_8000_0000_0000, USER_BASE + 0x2000, USER_LIMIT - 8] {
        assert_eq!(
            fake.call(SYS_NANOSLEEP, [bad, 0, 0, 0, 0, 0]),
            Outcome::Return(-EFAULT)
        );
    }
    fake.memory[STAT_OFFSET..STAT_OFFSET + 16].copy_from_slice(&TimeSpec::default().to_bytes());
    assert_eq!(
        fake.call(SYS_NANOSLEEP, [request, 0xFFFF_8000_0000_0000, 0, 0, 0, 0]),
        Outcome::Return(0)
    );
}

fn parse_timespec(bytes: &[u8]) -> TimeSpec {
    let mut array = [0u8; 16];
    array.copy_from_slice(&bytes[..16]);
    TimeSpec::from_bytes(&array)
}
