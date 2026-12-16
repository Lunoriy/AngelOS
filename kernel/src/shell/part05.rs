fn print_cwd() {
    let mut cwd = [0u8; vfs::PATH_MAX];
    if let Some(len) = vfs::cwd_into(&mut cwd) {
        if let Ok(text) = core::str::from_utf8(&cwd[..len]) {
            crate::kprintln!("[vfs] cwd       {}", text);
            return;
        }
    }
    crate::kprintln!("[vfs] cwd       ?");
}

fn format_stamp(seconds: u64) -> String {
    let unix = seconds.min(i64::MAX as u64) as i64;
    let text = clock::format(clock::Timestamp::from_unix(unix));
    String::from(core::str::from_utf8(&text).unwrap_or("??????????????????"))
}

fn vfs_list_path(path: &str, long: bool) {
    let account = users::shell_account();
    match vfs::list(path, account.uid, account.gid) {
        Ok(entries) => {
            crate::kprintln!("[vfs] list      {} ({} entries)", path, entries.len());
            for entry in entries {
                if long {
                    crate::kprintln!(
                        "[vfs] entry     {:<16} uid={} gid={} mode={:#o} {} size={} modified={} accessed={}",
                        entry.name,
                        entry.uid,
                        entry.gid,
                        entry.mode,
                        if entry.is_dir() { "dir" } else { "file" },
                        entry.size,
                        format_stamp(entry.modified),
                        format_stamp(entry.accessed)
                    );
                } else {
                    crate::kprintln!(
                        "[vfs] entry     {:<16} uid={} gid={} mode={:#o} {} size={}",
                        entry.name,
                        entry.uid,
                        entry.gid,
                        entry.mode,
                        if entry.is_dir() { "dir" } else { "file" },
                        entry.size
                    );
                }
            }
        }
        Err(error) => crate::kprintln!("[vfs] error     ls {}: {}", path, error),
    }
}

fn vfs_list(args: &[&str]) {
    let path = args.first().copied().unwrap_or(".");
    vfs_list_path(path, false);
}

fn command_ls(args: &[&str]) {
    let mut long = false;
    let mut path = None;
    for argument in args {
        if *argument == "-l" {
            long = true;
        } else if path.is_none() {
            path = Some(*argument);
        }
    }
    vfs_list_path(path.unwrap_or("."), long);
}

fn command_stat(args: &[&str]) {
    let Some(path) = args.first().copied() else {
        crate::kprintln!("[vfs] usage     stat <path>");
        return;
    };
    match vfs::stat(path) {
        Some(entry) => {
            crate::kprintln!("[vfs] stat      {}", path);
            crate::kprintln!("[vfs] name      {}", entry.name);
            crate::kprintln!("[vfs] type      {}", if entry.is_dir() { "dir" } else { "file" });
            crate::kprintln!("[vfs] size      {}", entry.size);
            crate::kprintln!("[vfs] created   {}", format_stamp(entry.created));
            crate::kprintln!("[vfs] modified  {}", format_stamp(entry.modified));
            crate::kprintln!("[vfs] accessed  {}", format_stamp(entry.accessed));
        }
        None => crate::kprintln!("[vfs] error     stat {}: file does not exist", path),
    }
}

fn store_warning() {
    let (directory_ready, _, _, directory_error) = crate::store::status();
    let (file_ready, _, file_error) = crate::store::file_status();
    if directory_ready && directory_error != "ok" {
        crate::kprintln!(
            "[vfs] warning   tree changed in RAM but not on disk: {}",
            directory_error
        );
    }
    if file_ready && file_error != "ok" {
        crate::kprintln!(
            "[vfs] warning   files changed in RAM but not on disk: {}",
            file_error
        );
    }
}

fn command_mkdir(args: &[&str]) {
    let Some(path) = args.first().copied() else {
        crate::kprintln!("[vfs] usage     mkdir <path>");
        return;
    };
    let account = users::shell_account();
    match vfs::mkdir(path, account.uid, account.gid) {
        Ok(entry) => {
            crate::kprintln!(
                "[vfs] mkdir     {} owner={}:{} mode={:#o}",
                path, entry.uid, entry.gid, entry.mode
            );
            store_warning();
        }
        Err(error) => crate::kprintln!("[vfs] error     mkdir {}: {}", path, error),
    }
}

fn command_rmdir(args: &[&str]) {
    let Some(path) = args.first().copied() else {
        crate::kprintln!("[vfs] usage     rmdir <path>");
        return;
    };
    let account = users::shell_account();
    match vfs::rmdir(path, account.uid, account.gid) {
        Ok(()) => {
            crate::kprintln!("[vfs] rmdir     {}", path);
            store_warning();
        }
        Err(error) => crate::kprintln!("[vfs] error     rmdir {}: {}", path, error),
    }
}

fn command_write(args: &[&str]) {
    let Some(path) = args.first().copied() else {
        crate::kprintln!("[vfs] usage     write <path> [text...]");
        return;
    };
    let limit = vfs::FILE_CONTENT_MAX;
    let mut content = Vec::new();
    for (index, word) in args.iter().skip(1).enumerate() {
        if index > 0 {
            if content.len() == limit {
                crate::kprintln!("[vfs] error     write {}: text exceeds {} bytes", path, limit);
                return;
            }
            content.push(b' ');
        }
        let bytes = word.as_bytes();
        if content.len() + bytes.len() > limit {
            crate::kprintln!("[vfs] error     write {}: text exceeds {} bytes", path, limit);
            return;
        }
        content.extend_from_slice(bytes);
    }
    let account = users::shell_account();
    let result = if vfs::stat(path).is_some() {
        vfs::write_file(path, &content, account.uid, account.gid)
    } else {
        vfs::create_file(path, &content, account.uid, account.gid)
    };
    match result {
        Ok(entry) => {
            crate::kprintln!("[vfs] write     {} ({} bytes, mode={:#o})", path, entry.size, entry.mode);
            store_warning();
        }
        Err(error) => crate::kprintln!("[vfs] error     write {}: {}", path, error),
    }
}

fn print_cat_chunk(bytes: &[u8]) {
    match core::str::from_utf8(bytes) {
        Ok(text) => serial::write_str(text),
        Err(_) => {
            for byte in bytes {
                serial::write_byte(if byte.is_ascii_graphic() || *byte == b' ' { *byte } else { b'.' });
            }
        }
    }
}

fn command_cat(args: &[&str]) {
    let Some(path) = args.first().copied() else {
        crate::kprintln!("[vfs] usage     cat <path>");
        return;
    };
    let account = users::shell_account();
    let mut buffer = [0u8; 4096];
    let first = match vfs::read_at(path, 0, &mut buffer, account.uid, account.gid) {
        Ok(amount) => amount,
        Err(error) => {
            crate::kprintln!("[vfs] error     cat {}: {}", path, error);
            return;
        }
    };
    let size = vfs::stat(path).map(|entry| entry.size).unwrap_or(first);
    crate::kprintln!("[vfs] cat       {} ({} bytes)", path, size);
    let mut offset = 0usize;
    let mut amount = first;
    let mut last = b'\n';
    if amount > 0 {
        print_cat_chunk(&buffer[..amount]);
        offset += amount;
        last = buffer[amount - 1];
    }
    while amount > 0 {
        amount = match vfs::read_at(path, offset, &mut buffer, account.uid, account.gid) {
            Ok(amount) => amount,
            Err(error) => {
                crate::kprintln!("[vfs] error     cat {}: {}", path, error);
                return;
            }
        };
        if amount == 0 {
            break;
        }
        print_cat_chunk(&buffer[..amount]);
        offset += amount;
        last = buffer[amount - 1];
    }
    if last != b'\n' {
        serial::write_str("\n");
    }
}

fn command_edit(args: &[&str]) {
    let Some(path) = args.first().copied() else {
        crate::kprintln!("[edit] usage     edit <path>");
        return;
    };
    crate::editor::platform::run(path);
}

fn command_rm(args: &[&str]) {
    let Some(path) = args.first().copied() else {
        crate::kprintln!("[vfs] usage     rm <path>");
        return;
    };
    let account = users::shell_account();
    match vfs::unlink(path, account.uid, account.gid) {
        Ok(()) => {
            crate::kprintln!("[vfs] rm        {}", path);
            store_warning();
        }
        Err(error) => crate::kprintln!("[vfs] error     rm {}: {}", path, error),
    }
}

fn command_cd(args: &[&str]) {
    let account = users::shell_account();
    let path = args.first().copied().unwrap_or_else(|| account.home());
    match vfs::chdir(path, account.uid, account.gid) {
        Ok(_) => print_cwd(),
        Err(error) => crate::kprintln!("[vfs] error     cd {}: {}", path, error),
    }
}

fn command_pwd() {
    print_cwd();
}

fn command_vfs(args: &[&str]) {
    match args.first().copied().unwrap_or("info") {
        "info" => {
            let (store_ready, store_lba, store_generation, store_error) = crate::store::status();
            if store_ready {
                crate::kprintln!(
                    "[vfs] info      {} directories, {} files | persistent on AngelData LBA {} generation {}",
                    vfs::dir_count(),
                    vfs::file_count(),
                    store_lba,
                    store_generation
                );
            } else {
                crate::kprintln!(
                    "[vfs] info      {} directories, {} files | memory-only: {}",
                    vfs::dir_count(),
                    vfs::file_count(),
                    store_error
                );
            }
            for (path, entry) in vfs::tree() {
                crate::kprintln!(
                    "[vfs] node      {:<14} owner={}:{} mode={:#o} entries={}",
                    path, entry.uid, entry.gid, entry.mode, entry.children
                );
            }
            print_cwd();
        }
        "test" => {
            let (checks, failures) = vfs::self_test();
            crate::kprintln!(
                "[vfs] self-test {} checks, {} failures: {}",
                checks,
                failures,
                if failures == 0 { "PASS" } else { "FAIL" }
            );
        }
        "format" => {
            let (dir, files, accounts) = crate::store::format_versions();
            crate::kprintln!(
                "[vfs] format    dir v{} | files v{} | accounts v{} | backup superblocks yes | migration no",
                dir, files, accounts
            );
        }
        "inodes" => {
            crate::kprintln!("[vfs] inode     ino ppid type  name | live VFS table");
            for (ino, parent, name, is_dir, size) in vfs::inode_table() {
                crate::kprintln!(
                    "[vfs] inode     {:<3} {:<4} {:<4} {} | size {}",
                    ino,
                    parent,
                    if is_dir { "dir" } else { "file" },
                    name,
                    size
                );
            }
        }
        "mount" => command_angelfs_mount(&args[1..]),
        "unmount" | "umount" => command_angelfs_unmount(&args[1..]),
        "fsck" => print_angelfs_check(),
        "ls" | "list" => vfs_list(&args[1..]),
        "mkdir" => command_mkdir(&args[1..]),
        "rmdir" => command_rmdir(&args[1..]),
        "write" => command_write(&args[1..]),
        "cat" => command_cat(&args[1..]),
        "rm" => command_rm(&args[1..]),
        "cd" => command_cd(&args[1..]),
        "pwd" => command_pwd(),
        other => crate::kprintln!(
            "[vfs] usage     vfs [info|test|format|inodes|mount|unmount|fsck|ls|mkdir|rmdir|write|cat|rm|cd|pwd]  (got '{}')",
            other
        ),
    }
}

fn angelfs_require_root(operation: &str) -> bool {
    if users::shell_is_root() {
        return true;
    }
    crate::kprintln!(
        "{denied}: 'angelfs {}' requires root (try fly angelfs {})",
        operation,
        operation,
        denied = Ink(ERROR, "angel: permission denied")
    );
    false
}

