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

fn command_cache() {
    match fs_mount::cache_stats() {
        Some(stats) => crate::kprintln!(
            "[cache] pages     {} used / {} | {} dirty | {} hits | {} misses | {} evictions | {} writebacks",
            stats.pages_used,
            stats.capacity,
            stats.dirty_pages,
            stats.hits,
            stats.misses,
            stats.evictions,
            stats.writebacks
        ),
        None => crate::kprintln!(
            "[cache] pages     0 used / {} | 0 dirty | 0 hits | 0 misses | 0 evictions | 0 writebacks (not mounted)",
            angelfs::PAGE_CACHE_PAGES
        ),
    }
}

/// The account table, the VFS and the process table as `useradmin` sees them.
struct KernelDirectory;

fn entry_of(account: &users::Account) -> useradmin::Entry {
    useradmin::Entry {
        name: String::from(account.name()),
        uid: account.uid,
        gid: account.gid,
        home: String::from(account.home()),
        shell: String::from(account.shell()),
        password_set: account.password_set,
        locked: account.locked,
    }
}

impl useradmin::Directory for KernelDirectory {
    fn caller(&self) -> useradmin::Entry {
        entry_of(&users::shell_account())
    }

    fn lookup(&self, name: &str) -> Option<useradmin::Entry> {
        users::lookup(name).map(|account| entry_of(&account))
    }

    fn accounts(&self) -> Vec<useradmin::Entry> {
        let (accounts, count) = users::snapshot();
        (0..count).map(|index| entry_of(&accounts[index])).collect()
    }

    fn create(
        &mut self,
        name: &str,
        password: &str,
    ) -> Result<useradmin::Entry, useradmin::Refusal> {
        if users::lookup(name).is_some() {
            return Err(useradmin::Refusal::Duplicate);
        }
        match users::add_user(name, password) {
            Some(account) => Ok(entry_of(&account)),
            None if users::is_full() => Err(useradmin::Refusal::TableFull),
            None => Err(useradmin::Refusal::StoreFailed),
        }
    }

    fn remove(&mut self, name: &str) -> Result<useradmin::Entry, useradmin::Refusal> {
        users::delete_user(name)
            .map(|account| entry_of(&account))
            .ok_or(useradmin::Refusal::NoSuchUser)
    }

    fn set_password(&mut self, name: &str, password: &str) -> bool {
        users::set_password(name, password)
    }

    fn authenticate(&mut self, name: &str, password: &str) -> bool {
        users::authenticate(name, password)
    }

    fn has_session(&self, name: &str) -> bool {
        users::has_session(name)
    }
}

fn print_home_state(path: &str) {
    match vfs::stat(path) {
        Some(entry) => crate::kprintln!(
            "[users] home-dir  {} owner={}:{} mode={:#o} entries={}",
            path,
            entry.uid,
            entry.gid,
            entry.mode,
            entry.children
        ),
        None => crate::kprintln!("[users] home-dir  {} MISSING", path),
    }
}

fn command_useradd(args: &[&str]) {
    let Some(name) = args.first().copied() else {
        crate::kprintln!("[users] usage     useradd <name>");
        return;
    };
    if let Ok(account) = useradmin::add(&mut ShellConsole, &mut KernelDirectory, name) {
        print_home_state(&account.home);
    }
}

fn command_userdel(args: &[&str]) {
    let Some(name) = args.first().copied() else {
        crate::kprintln!("[users] usage     userdel <name>");
        return;
    };
    let _ = useradmin::remove(&mut ShellConsole, &mut KernelDirectory, name);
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
    if mode == PasswdMode::Change {
        // A password change belongs to the account commands: `useradmin` owns
        // the root check, the old-password question and the twice-asked new
        // password, so `passwd` and `useradd` cannot drift apart.
        let _ = useradmin::passwd(&mut ShellConsole, &mut KernelDirectory, name_arg);
        return;
    }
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
}
