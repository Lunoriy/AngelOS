//! Host tests for `kernel/src/permissions.rs`.
//!
//!   rustc --edition 2021 --test tests/permissions.rs -o build/permissions_test
//!   ./build/permissions_test

#![allow(dead_code)]

#[path = "../kernel/src/permissions.rs"]
mod permissions;

use permissions::*;

fn owner() -> Credentials {
    Credentials::from_uid_gid(1000, 1000)
}

fn group_member() -> Credentials {
    Credentials::with_groups(3000, 3000, &[2000, 4000])
}

fn other() -> Credentials {
    Credentials::from_uid_gid(3000, 3000)
}

const OWNER_UID: u32 = 1000;
const OWNER_GID: u32 = 2000;

#[test]
fn permission_matrix_for_files_and_directories() {
    let classes = [owner(), group_member(), other()];
    let shifts = [6u16, 3, 0];
    let bits = [MODE_READ, MODE_WRITE, MODE_EXEC];

    for (class_index, creds) in classes.iter().enumerate() {
        for bit in bits {
            let mode = bit << shifts[class_index];
            // Same-bit access is granted for this class, other bits are denied.
            assert_eq!(
                check_access(mode, OWNER_UID, OWNER_GID, creds, bit),
                Ok(()),
                "class {} bit {:o}",
                class_index,
                bit
            );
            for other_bit in bits {
                if other_bit != bit {
                    assert_eq!(
                        check_access(mode, OWNER_UID, OWNER_GID, creds, other_bit),
                        Err(EACCES),
                        "class {} must not grant bit {:o} while holding {:o}",
                        class_index,
                        other_bit,
                        bit
                    );
                }
            }

            // File operations: read, write and execute map to the same bits.
            assert_eq!(
                check_read(mode, OWNER_UID, OWNER_GID, creds).is_ok(),
                bit == MODE_READ
            );
            assert_eq!(
                check_write(mode, OWNER_UID, OWNER_GID, creds).is_ok(),
                bit == MODE_WRITE
            );
            assert_eq!(
                check_execute(mode, OWNER_UID, OWNER_GID, creds).is_ok(),
                bit == MODE_EXEC
            );

            // Directory operations: read lists, execute traverses, and
            // create/delete inside needs write plus execute together.
            assert_eq!(
                check_list(mode, OWNER_UID, OWNER_GID, creds).is_ok(),
                bit == MODE_READ
            );
            assert_eq!(
                check_traverse(mode, OWNER_UID, OWNER_GID, creds).is_ok(),
                bit == MODE_EXEC
            );
            assert!(check_modify_dir(mode, OWNER_UID, OWNER_GID, creds).is_err());
        }

        // Write alone never allows modifying a directory entry.
        let write_only = MODE_WRITE << shifts[class_index];
        assert_eq!(
            check_modify_dir(write_only, OWNER_UID, OWNER_GID, creds),
            Err(EACCES)
        );
        // Write plus execute does, even without read (cannot list).
        let modify = (MODE_WRITE | MODE_EXEC) << shifts[class_index];
        assert_eq!(
            check_modify_dir(modify, OWNER_UID, OWNER_GID, creds),
            Ok(())
        );
        assert_eq!(check_list(modify, OWNER_UID, OWNER_GID, creds), Err(EACCES));
    }
}

#[test]
fn owner_group_other_precedence_and_group_list() {
    // Mode 0040: group may read, owner has no bits. The owner class must win,
    // so the owner does not fall through to the group bits.
    assert_eq!(check_read(0o040, OWNER_UID, OWNER_GID, &owner()), Err(EACCES));
    assert_eq!(
        check_read(0o040, OWNER_UID, OWNER_GID, &group_member()),
        Ok(())
    );
    assert_eq!(check_read(0o040, OWNER_UID, OWNER_GID, &other()), Err(EACCES));

    // A supplementary group in the process group list grants group bits.
    let secondary = Credentials::with_groups(5000, 5000, &[2000]);
    assert_eq!(
        check_write(0o060, OWNER_UID, OWNER_GID, &secondary),
        Ok(())
    );
    let unrelated = Credentials::with_groups(5000, 5000, &[3000]);
    assert_eq!(
        check_write(0o060, OWNER_UID, OWNER_GID, &unrelated),
        Err(EACCES)
    );
    assert!(secondary.in_group(2000));
    assert!(secondary.in_group(5000));

    // Group member that owns the file uses owner bits, not group bits.
    let owner_in_group = Credentials::with_groups(1000, 2000, &[2000]);
    assert_eq!(check_read(0o004, OWNER_UID, OWNER_GID, &owner_in_group), Err(EACCES));
    assert_eq!(
        check_read(0o004, OWNER_UID, OWNER_GID, &other()),
        Ok(())
    );
}

#[test]
fn root_bypasses_every_check() {
    let root = Credentials::root();
    assert!(root.is_root());
    assert_eq!(check_access(0o000, OWNER_UID, OWNER_GID, &root, 0o7), Ok(()));
    assert_eq!(check_read(0o000, OWNER_UID, OWNER_GID, &root), Ok(()));
    assert_eq!(check_write(0o000, OWNER_UID, OWNER_GID, &root), Ok(()));
    assert_eq!(check_execute(0o000, OWNER_UID, OWNER_GID, &root), Ok(()));
    assert_eq!(check_list(0o000, OWNER_UID, OWNER_GID, &root), Ok(()));
    assert_eq!(check_traverse(0o000, OWNER_UID, OWNER_GID, &root), Ok(()));
    assert_eq!(check_modify_dir(0o000, OWNER_UID, OWNER_GID, &root), Ok(()));
    assert_eq!(check_chmod(OWNER_UID, &root), Ok(()));
    assert_eq!(check_chown(&root), Ok(()));

    // Root bypass does not change the checks for normal credentials.
    assert_eq!(check_read(0o000, 0, 0, &owner()), Err(EACCES));
    assert_eq!(check_chown(&owner()), Err(EPERM));
    assert_eq!(check_chmod(0, &owner()), Err(EPERM));
}

#[test]
fn umask_is_applied_to_new_file_and_directory_modes() {
    assert_eq!(file_create_mode(0o022), 0o644);
    assert_eq!(file_create_mode(0o077), 0o600);
    assert_eq!(file_create_mode(0o000), 0o666);
    assert_eq!(dir_create_mode(0o022), 0o755);
    assert_eq!(dir_create_mode(0o027), 0o750);
    assert_eq!(dir_create_mode(0o077), 0o700);
    assert_eq!(apply_umask(0o777, 0o022), 0o755);
    assert_eq!(apply_umask(0o666, 0o777), 0o000);
    // High bits outside rwx never survive.
    assert_eq!(apply_umask(0o777, 0o7022), 0o755);
}

#[test]
fn chmod_and_chown_authorization_and_errno_values() {
    assert_eq!(EACCES, -13);
    assert_eq!(EPERM, -1);
    assert_eq!(check_access(0o600, OWNER_UID, OWNER_GID, &other(), MODE_READ), Err(EACCES));

    // chmod: owner or root; chown: root only.
    assert_eq!(check_chmod(OWNER_UID, &owner()), Ok(()));
    assert_eq!(check_chmod(OWNER_UID, &group_member()), Err(EPERM));
    assert_eq!(check_chmod(0, &Credentials::root()), Ok(()));
    assert_eq!(check_chown(&owner()), Err(EPERM));
    assert_eq!(check_chown(&Credentials::root()), Ok(()));
    assert_eq!(error_text(EACCES), "permission denied");
    assert_eq!(error_text(EPERM), "operation not permitted");
}

#[test]
fn stat_layout_has_mode_owner_gid_offsets() {
    let encoded = encode_stat(42, true, 1234, 0o755, 1000, 200);
    assert_eq!(encoded.len(), 144);
    assert_eq!(
        u64::from_le_bytes(encoded[8..16].try_into().unwrap()),
        42
    );
    assert_eq!(
        u32::from_le_bytes(encoded[24..28].try_into().unwrap()),
        S_IFDIR | 0o755
    );
    assert_eq!(
        u32::from_le_bytes(encoded[28..32].try_into().unwrap()),
        1000
    );
    assert_eq!(
        u32::from_le_bytes(encoded[32..36].try_into().unwrap()),
        200
    );
    assert_eq!(
        i64::from_le_bytes(encoded[48..56].try_into().unwrap()),
        1234
    );
    assert_eq!(
        i64::from_le_bytes(encoded[64..72].try_into().unwrap()),
        3
    );

    let file = encode_stat(7, false, 5, 0o640, 3000, 4000);
    assert_eq!(
        u32::from_le_bytes(file[24..28].try_into().unwrap()),
        S_IFREG | 0o640
    );
    assert_eq!(
        u32::from_le_bytes(file[28..32].try_into().unwrap()),
        3000
    );
    assert_eq!(
        u32::from_le_bytes(file[32..36].try_into().unwrap()),
        4000
    );
}

#[test]
fn shell_long_mode_format() {
    let text = |is_dir: bool, mode: u16| {
        let bytes = format_mode(is_dir, mode);
        core::str::from_utf8(&bytes).unwrap().to_string()
    };
    assert_eq!(text(true, 0o755), "drwxr-xr-x");
    assert_eq!(text(true, 0o700), "drwx------");
    assert_eq!(text(false, 0o644), "-rw-r--r--");
    assert_eq!(text(false, 0o600), "-rw-------");
    assert_eq!(text(true, 0o711), "drwx--x--x");
    assert_eq!(text(false, 0o000), "----------");
    assert_eq!(text(false, 0o777), "-rwxrwxrwx");
}
