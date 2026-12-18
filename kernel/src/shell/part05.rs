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

fn account_label(uid: u32) -> String {
    match users::lookup_uid(uid) {
        Some(account) => alloc::format!("{}({})", account.name(), uid),
        None => alloc::format!("{}", uid),
    }
}

fn group_label(gid: u32) -> String {
    match users::lookup_gid(gid) {
        Some(account) => alloc::format!("{}({})", account.name(), gid),
        None => alloc::format!("{}", gid),
    }
}

fn long_entry(entry: &vfs::Entry) -> String {
    let mode = crate::permissions::format_mode(entry.is_dir, entry.mode);
    let mode_text = core::str::from_utf8(&mode).unwrap_or("??????????");
    alloc::format!(
        "{} owner={} group={} size={} modified={} accessed={} {}",
        mode_text,
        account_label(entry.uid),
        group_label(entry.gid),
        entry.size,
        format_stamp(entry.modified),
        format_stamp(entry.accessed),
        entry.name
    )
}

fn vfs_list(args: &[&str]) -> i64 {
    let mut long = false;
    let mut path = None;
    for argument in args {
        if *argument == "-l" || *argument == "-la" || *argument == "-al" {
            long = true;
        } else if !argument.starts_with('-') {
            path = Some(*argument);
        }
    }
    let path = path.unwrap_or(".");
    let creds = users::shell_credentials();
    match vfs::list_as(path, creds) {
        Ok(entries) => {
            crate::kprintln!("[vfs] list      {} ({} entries)", path, entries.len());
            for entry in entries {
                if long {
                    crate::kprintln!("[vfs] long      {}", long_entry(&entry));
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
            0
        }
        Err(error) => {
            crate::kprintln!("[vfs] error     ls {}: {}", path, error.message);
            1
        }
    }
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

fn parse_octal_mode(text: &str) -> Option<u16> {
    let digits = text
        .strip_prefix("0o")
        .or_else(|| text.strip_prefix("0O"))
        .unwrap_or(text);
    if digits.is_empty() {
        return None;
    }
    let mut value = 0u32;
    for byte in digits.bytes() {
        if !(b'0'..=b'7').contains(&byte) {
            return None;
        }
        value = (value << 3) | u32::from(byte - b'0');
        if value > 0o7777 {
            return None;
        }
    }
    Some((value & 0o777) as u16)
}

fn mode_text_for(mode: u16, is_dir: bool) -> String {
    let text = crate::permissions::format_mode(is_dir, mode);
    String::from(core::str::from_utf8(&text).unwrap_or("??????????"))
}

fn command_chmod(args: &[&str]) {
    let (Some(mode_text), Some(path)) = (args.first().copied(), args.get(1).copied()) else {
        crate::kprintln!("[vfs] usage     chmod <octal-mode> <path>");
        return;
    };
    let Some(mode) = parse_octal_mode(mode_text) else {
        crate::kprintln!("[vfs] error     chmod {}: invalid mode", mode_text);
        return;
    };
    let creds = users::shell_credentials();
    match vfs::chmod_as(path, creds, mode) {
        Ok(entry) => {
            crate::kprintln!(
                "[vfs] chmod     {} mode={:#05o} ({}) owner={}:{}",
                path,
                entry.mode,
                mode_text_for(entry.mode, entry.is_dir),
                entry.uid,
                entry.gid
            );
            store_warning();
        }
        Err(error) => crate::kprintln!("[vfs] error     chmod {}: {}", path, error.message),
    }
}

fn parse_owner_id(text: &str) -> Option<u32> {
    if let Some(account) = users::lookup(text) {
        return Some(account.uid);
    }
    text.parse::<u32>().ok()
}

fn parse_group_id(text: &str) -> Option<u32> {
    if let Some(account) = users::lookup(text) {
        return Some(account.gid);
    }
    if let Some(account) = users::lookup_gid(text.parse::<u32>().ok()?) {
        return Some(account.gid);
    }
    text.parse::<u32>().ok()
}

fn command_chown(args: &[&str]) {
    let (Some(spec), Some(path)) = (args.first().copied(), args.get(1).copied()) else {
        crate::kprintln!("[vfs] usage     chown <owner>[:<group>] <path>");
        return;
    };
    let (owner_part, group_part) = match spec.find(':') {
        Some(index) => (&spec[..index], Some(&spec[index + 1..])),
        None => (spec, None),
    };
    let uid = if owner_part.is_empty() {
        None
    } else {
        match parse_owner_id(owner_part) {
            Some(uid) => Some(uid),
            None => {
                crate::kprintln!("[vfs] error     chown {}: unknown owner '{}'", spec, owner_part);
                return;
            }
        }
    };
    let gid = match group_part {
        Some("") => None,
        Some(part) => match parse_group_id(part) {
            Some(gid) => Some(gid),
            None => {
                crate::kprintln!("[vfs] error     chown {}: unknown group '{}'", spec, part);
                return;
            }
        },
        None => None,
    };
    if uid.is_none() && gid.is_none() {
        crate::kprintln!("[vfs] usage     chown <owner>[:<group>] <path>");
        return;
    }
    let creds = users::shell_credentials();
    match vfs::chown_as(path, creds, uid, gid) {
        Ok(entry) => {
            crate::kprintln!(
                "[vfs] chown     {} owner={}:{} ({}:{})",
                path,
                entry.uid,
                entry.gid,
                account_label(entry.uid),
                group_label(entry.gid)
            );
            store_warning();
        }
        Err(error) => crate::kprintln!("[vfs] error     chown {}: {}", path, error.message),
    }
}

fn command_umask(args: &[&str]) {
    match args.first().copied() {
        None => {
            crate::kprintln!("[vfs] umask     0o{:03o}", users::shell_umask());
        }
        Some(text) => match parse_octal_mode(text) {
            Some(mask) => {
                let previous = users::set_shell_umask(mask);
                crate::kprintln!(
                    "[vfs] umask     0o{:03o} (was 0o{:03o})",
                    users::shell_umask(),
                    previous
                );
            }
            None => crate::kprintln!("[vfs] error     umask {}: invalid mode", text),
        },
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

fn refuse_read_only(operation: &str, path: &str) -> bool {
    if crate::block::boot_read_only() {
        crate::kprintln!(
            "[vfs] error     {} {}: read-only media ({})",
            operation,
            path,
            crate::block::media_name()
        );
        return true;
    }
    false
}

fn command_mkdir(args: &[&str]) {
    let Some(path) = args.first().copied() else {
        crate::kprintln!("[vfs] usage     mkdir <path>");
        return;
    };
    if refuse_read_only("mkdir", path) {
        return;
    }
    let creds = users::shell_credentials();
    match vfs::mkdir_as(path, creds) {
        Ok(entry) => {
            crate::kprintln!(
                "[vfs] mkdir     {} owner={}:{} mode={:#o}",
                path, entry.uid, entry.gid, entry.mode
            );
            store_warning();
        }
        Err(error) => crate::kprintln!("[vfs] error     mkdir {}: {}", path, error.message),
    }
}

fn command_rmdir(args: &[&str]) {
    let Some(path) = args.first().copied() else {
        crate::kprintln!("[vfs] usage     rmdir <path>");
        return;
    };
    if refuse_read_only("rmdir", path) {
        return;
    }
    let creds = users::shell_credentials();
    match vfs::rmdir_as(path, creds) {
        Ok(()) => {
            crate::kprintln!("[vfs] rmdir     {}", path);
            store_warning();
        }
        Err(error) => crate::kprintln!("[vfs] error     rmdir {}: {}", path, error.message),
    }
}

fn command_write(args: &[&str]) {
    let Some(path) = args.first().copied() else {
        crate::kprintln!("[vfs] usage     write <path> [text...]");
        return;
    };
    if refuse_read_only("write", path) {
        return;
    }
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
        let mut chars = word.chars();
        while let Some(character) = chars.next() {
            let bytes = match character {
                '\\' => match chars.next() {
                    Some('n') => b'\n',
                    Some('t') => b'\t',
                    Some('\\') => b'\\',
                    Some(other) => {
                        if content.len() + 1 + other.len_utf8() > limit {
                            crate::kprintln!("[vfs] error     write {}: text exceeds {} bytes", path, limit);
                            return;
                        }
                        content.push(b'\\');
                        let mut buffer = [0u8; 4];
                        content.extend_from_slice(other.encode_utf8(&mut buffer).as_bytes());
                        continue;
                    }
                    None => b'\\',
                },
                other => {
                    let mut buffer = [0u8; 4];
                    let encoded = other.encode_utf8(&mut buffer);
                    if content.len() + encoded.len() > limit {
                        crate::kprintln!("[vfs] error     write {}: text exceeds {} bytes", path, limit);
                        return;
                    }
                    content.extend_from_slice(encoded.as_bytes());
                    continue;
                }
            };
            if content.len() + 1 > limit {
                crate::kprintln!("[vfs] error     write {}: text exceeds {} bytes", path, limit);
                return;
            }
            content.push(bytes);
        }
    }
    let creds = users::shell_credentials();
    let result = if vfs::stat(path).is_some() {
        vfs::write_file_as(path, &content, creds)
    } else {
        vfs::create_file_as(path, &content, creds)
    };
    match result {
        Ok(entry) => {
            crate::kprintln!("[vfs] write     {} ({} bytes, mode={:#o})", path, entry.size, entry.mode);
            store_warning();
        }
        Err(error) => crate::kprintln!("[vfs] error     write {}: {}", path, error.message),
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
    let creds = users::shell_credentials();
    let mut buffer = [0u8; 4096];
    let first = match vfs::read_at_as(path, 0, &mut buffer, creds) {
        Ok(amount) => amount,
        Err(error) => {
            crate::kprintln!("[vfs] error     cat {}: {}", path, error.message);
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
        amount = match vfs::read_at_as(path, offset, &mut buffer, creds) {
            Ok(amount) => amount,
            Err(error) => {
                crate::kprintln!("[vfs] error     cat {}: {}", path, error.message);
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

fn command_layout(args: &[&str]) {
    match args.first().copied() {
        None | Some("") => {
            let layout = crate::keymap::current();
            let next = layout.other();
            crate::kprintln!(
                "[keymap] layout    {} ({}) | switch: Ctrl+Alt+L or layout {} (next: {})",
                layout.label(),
                layout.token(),
                next.token(),
                next.label()
            );
        }
        Some(value) => match crate::keymap::Layout::parse(value) {
            Some(layout) => {
                let saved = crate::keymap::set_and_save(layout);
                crate::kprintln!(
                    "[keymap] layout    {} ({}) | switch: Ctrl+Alt+L or layout {} | saved: {}",
                    layout.label(),
                    layout.token(),
                    layout.other().token(),
                    if saved { "yes" } else { "no (settings file not writable; active until reboot)" }
                );
            }
            None => crate::kprintln!(
                "[keymap] usage     layout [us|de]  (got '{}')",
                value
            ),
        },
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
    if refuse_read_only("rm", path) {
        return;
    }
    let creds = users::shell_credentials();
    match vfs::unlink_as(path, creds) {
        Ok(()) => {
            crate::kprintln!("[vfs] rm        {}", path);
            store_warning();
        }
        Err(error) => crate::kprintln!("[vfs] error     rm {}: {}", path, error.message),
    }
}

fn command_cd(args: &[&str]) -> i64 {
    let account = users::shell_account();
    let path = args.first().copied().unwrap_or_else(|| account.home());
    let mut expanded = FixedText::<{ vfs::PATH_MAX }>::new();
    let path = if let Some(suffix) = path.strip_prefix('~')
        .filter(|suffix| suffix.is_empty() || suffix.starts_with('/')) {
        if write!(expanded, "{}{suffix}", account.home().trim_end_matches('/')).is_err() {
            crate::kprintln!("[vfs] error     cd: path too long");
            return 1;
        }
        if expanded.as_str().is_empty() { "/" } else { expanded.as_str() }
    } else { path };
    match vfs::chdir_as(path, users::shell_credentials()) {
        Ok(_) => { print_cwd(); 0 }
        Err(error) => { crate::kprintln!("[vfs] error     cd {}: {}", path, error.message); 1 }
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
        "ls" | "list" => { vfs_list(&args[1..]); }
        "chmod" => command_chmod(&args[1..]),
        "chown" => command_chown(&args[1..]),
        "umask" => command_umask(&args[1..]),
        "mkdir" => command_mkdir(&args[1..]),
        "rmdir" => command_rmdir(&args[1..]),
        "write" => command_write(&args[1..]),
        "cat" => command_cat(&args[1..]),
        "rm" => command_rm(&args[1..]),
        "cd" => { command_cd(&args[1..]); }
        "pwd" => command_pwd(),
        other => crate::kprintln!(
            "[vfs] usage     vfs [info|test|format|inodes|mount|unmount|fsck|ls|chmod|chown|umask|mkdir|rmdir|write|cat|rm|cd|pwd]  (got '{}')",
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

