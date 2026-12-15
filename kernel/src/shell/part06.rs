/// A slot that never carried the magic was never written (a fresh format
/// clears the spare slot); only a slot with the magic and a bad checksum is
/// reported as damaged.
fn slot_state(report: &angelfs::CheckReport, slot: char, valid: bool) -> &'static str {
    if valid {
        return "ok";
    }
    let prefix = alloc::format!("superblock slot {}", slot);
    if report.issues.iter().any(|issue| issue.kind.starts_with(&prefix)) {
        "damaged"
    } else {
        "empty"
    }
}

fn print_angelfs_check() {
    let report = match fs_mount::fsck() {
        Ok(report) => report,
        Err(error) => {
            crate::kprintln!("[angelfs] error     fsck: {}", error);
            return;
        }
    };
    crate::kprintln!(
        "[angelfs] fsck      superblock A {} | B {} | active slot {} generation {}{}",
        slot_state(&report, 'A', report.slot_a.is_some()),
        slot_state(&report, 'B', report.slot_b.is_some()),
        report.active_slot,
        report.generation,
        if report.recovered_from_previous {
            " | mounted from the previous generation"
        } else {
            ""
        }
    );
    crate::kprintln!(
        "[angelfs] fsck      blocks {} | metadata {} | data {} | free {} (declared {})",
        report.total_blocks,
        report.blocks_used_by_metadata,
        report.blocks_used_by_data,
        report.blocks_free_in_bitmap,
        report.blocks_free_declared
    );
    crate::kprintln!(
        "[angelfs] fsck      inodes {} | reachable {} | {} files | {} directories | max depth {}",
        report.inodes_used,
        report.reachable_inodes,
        report.files,
        report.dirs,
        report.max_depth
    );
    for issue in report.issues.iter().take(16) {
        crate::kprintln!("[angelfs] issue     {}: {}", issue.kind, issue.detail);
    }
    let result = if report.clean() {
        "PASS"
    } else if report.consistent() {
        "PASS (mounted state consistent, stale superblock slot)"
    } else {
        "FAIL"
    };
    crate::kprintln!("[angelfs] fsck      result: {} ({} issues)", result, report.issues.len());
}

fn command_angelfs_mount(args: &[&str]) {
    if !angelfs_require_root("mount") {
        return;
    }
    let point = args.first().copied().unwrap_or("/mnt");
    match vfs::mount_angelfs(point, 0, 0) {
        Ok(()) => match fs_mount::info() {
            Some((info, base, blocks)) => crate::kprintln!(
                "[angelfs] mount     {} | volume LBA {} | {} blocks of 4096 B | format v{} | generation {} slot {} | {} files, {} directories",
                point, base, blocks, info.version, info.generation, info.slot, info.files, info.dirs
            ),
            None => crate::kprintln!("[angelfs] mount     {} | volume state unavailable", point),
        },
        Err(error) => crate::kprintln!("[angelfs] error     mount {}: {}", point, error),
    }
}

fn command_angelfs_unmount(args: &[&str]) {
    if !angelfs_require_root("unmount") {
        return;
    }
    let point = match args.first().copied() {
        Some(point) => String::from(point),
        None => match vfs::mount_point() {
            Some(point) => point,
            None => {
                crate::kprintln!("[angelfs] error     unmount: no AngelFS volume is mounted");
                return;
            }
        },
    };
    match vfs::unmount_angelfs(&point) {
        Ok(()) => crate::kprintln!("[angelfs] unmount   {} | volume flushed and detached", point),
        Err(error) => crate::kprintln!("[angelfs] error     unmount {}: {}", point, error),
    }
}

fn command_angelfs(args: &[&str]) {
    match args.first().copied().unwrap_or("info") {
        "info" => {
            match fs_mount::info() {
                Some((info, base, blocks)) => {
                    crate::kprintln!(
                        "[angelfs] volume    LBA {} | {} blocks of 4096 B | format v{} | generation {} slot {}",
                        base, blocks, info.version, info.generation, info.slot
                    );
                    crate::kprintln!(
                        "[angelfs] usage     inodes {} | {} files | {} directories | free blocks {}",
                        info.used_inodes, info.files, info.dirs, info.free_blocks
                    );
                }
                None => crate::kprintln!("[angelfs] info      not mounted: {}", fs_mount::last_error()),
            }
            match vfs::mount_point() {
                Some(point) => crate::kprintln!("[angelfs] mount     {} | mirrored into the VFS", point),
                None => crate::kprintln!("[angelfs] mount     not mounted (use 'angelfs mount /mnt')"),
            }
            crate::kprintln!("[angelfs] probe     {}", fs_mount::probe());
        }
        "format" => {
            if !angelfs_require_root("format") {
                return;
            }
            match fs_mount::format() {
                Ok((info, _, _)) => crate::kprintln!(
                    "[angelfs] format    format v{} | generation {} slot {} | {} blocks | {} free blocks | volume unmounted (mount with 'vfs mount /mnt')",
                    info.version, info.generation, info.slot, info.total_blocks, info.free_blocks
                ),
                Err(error) => crate::kprintln!("[angelfs] error     format: {}", error),
            }
        }
        "mount" => command_angelfs_mount(&args[1..]),
        "unmount" | "umount" => command_angelfs_unmount(&args[1..]),
        "fsck" => print_angelfs_check(),
        "test" => {
            let (checks, failures) = fs_mount::self_test();
            crate::kprintln!(
                "[angelfs] test      {} checks, {} failures: {}",
                checks,
                failures,
                if failures == 0 { "PASS" } else { "FAIL" }
            );
        }
        other => crate::kprintln!(
            "[angelfs] usage     angelfs [info|format|mount [path]|unmount|fsck|test]  (got '{}')",
            other
        ),
    }
}

fn command_useradd(args: &[&str]) {
    let Some(name) = args.first().copied() else {
        crate::kprintln!("[users] usage     useradd <name>");
        return;
    };
    match users::add_user(name) {
        Some(account) => {
            crate::kprintln!(
                "[users] useradd   {} uid={} gid={} home={} shell={} (locked; set a password)",
                account.name(),
                account.uid,
                account.gid,
                account.home(),
                account.shell()
            );
            if let Some(entry) = vfs::stat(account.home()) {
                crate::kprintln!(
                    "[users] home-dir  {} owner={}:{} mode={:#o}",
                    account.home(),
                    entry.uid,
                    entry.gid,
                    entry.mode
                );
            } else {
                crate::kprintln!("[users] home-dir  {} MISSING", account.home());
            }
        }
        None => crate::kprintln!(
            "[users] useradd   rejected '{}': invalid/duplicate name or account table full",
            name
        ),
    }
}

fn command_userdel(args: &[&str]) {
    let Some(name) = args.first().copied() else {
        crate::kprintln!("[users] usage     userdel <name>");
        return;
    };
    if name == "root" {
        crate::kprintln!("[users] userdel   refusing to remove root");
        return;
    }
    match users::delete_user(name) {
        Some(account) => crate::kprintln!("[users] userdel   {} uid={} removed", account.name(), account.uid),
        None => crate::kprintln!("[users] userdel   unknown account '{}'", name),
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum PasswdMode {
    Change,
    Lock,
    Unlock,
    Status,
}

fn command_passwd(args: &[&str]) {
    let current = users::shell_account();
    let (mode, name_arg) = match args.first().copied() {
        Some("-l") => (PasswdMode::Lock, args.get(1).copied()),
        Some("-u") => (PasswdMode::Unlock, args.get(1).copied()),
        Some("-s") => (PasswdMode::Status, args.get(1).copied()),
        other => (PasswdMode::Change, other),
    };
    let target_name = name_arg.unwrap_or(current.name());
    let Some(target) = users::lookup(target_name) else {
        crate::kprintln!("[users] passwd    unknown account '{}'", target_name);
        return;
    };
    if target.uid != current.uid && !current.is_root() {
        crate::kprintln!("[users] passwd    permission denied: only root can change another account");
        return;
    }
    if matches!(mode, PasswdMode::Lock | PasswdMode::Unlock) && !current.is_root() {
        crate::kprintln!("[users] passwd    permission denied: only root can lock or unlock accounts");
        return;
    }

    match mode {
        PasswdMode::Status => {
            crate::kprintln!(
                "[users] passwd    {}: {}, password {}",
                target.name(),
                if target.locked { "locked" } else { "unlocked" },
                if target.password_set { "set" } else { "not set" }
            );
            return;
        }
        PasswdMode::Lock => {
            if users::set_locked(target.name(), true) {
                crate::kprintln!("[users] passwd    {} locked", target.name());
            } else if target.is_root() {
                crate::kprintln!("[users] passwd    refusing to lock root");
            } else {
                crate::kprintln!("[users] passwd    could not lock '{}'", target.name());
            }
            return;
        }
        PasswdMode::Unlock => {
            if users::set_locked(target.name(), false) {
                crate::kprintln!("[users] passwd    {} unlocked", target.name());
            } else if !target.password_set {
                crate::kprintln!("[users] passwd    {} has no password; set one first", target.name());
            } else {
                crate::kprintln!("[users] passwd    could not unlock '{}'", target.name());
            }
            return;
        }
        PasswdMode::Change => {}
    }

    if !current.is_root() {
        let Some(len) = ask_secret("Current password: ") else {
            return;
        };
        if !users::authenticate(current.name(), line_text(len)) {
            crate::kprintln!("[users] passwd    authentication failed");
            return;
        }
    }

    let Some(first_len) = ask_secret("New password: ") else {
        return;
    };
    let mut first = [0u8; LINE_MAX];
    for index in 0..first_len {
        first[index] = read_line_byte(index);
    }
    let Some(second_len) = ask_secret("Retype new password: ") else {
        return;
    };
    if first_len == 0 || first_len != second_len || first[..first_len] != line_text(second_len).as_bytes()[..] {
        crate::kprintln!("[users] passwd    passwords do not match or are empty; unchanged");
        return;
    }
    if users::set_password(target.name(), line_text(second_len)) {
        crate::kprintln!("[users] passwd    {} updated", target.name());
    } else {
        crate::kprintln!("[users] passwd    could not update '{}'", target.name());
    }
}

