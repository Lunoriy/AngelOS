//! Host tests for AngelGit on an AngelFS RAM volume.
//!
//! Every test formats its own volume, builds a repository through the public
//! crate API, and checks bytes against SHA-1 values computed here from the same
//! bytes. One test also exports a finished repository under `build/git-test-repo`
//! so `scripts/test.sh` can run real `git fsck` on it.

use std::path::{Path, PathBuf};

use angelfs::ramdisk::RamDisk;
use angelfs::{BlockDevice, Error as FsError, Volume, MAX_FILE_BYTES};
use angelgit::index::{self, IndexEntry};
use angelgit::sha1;
use angelgit::{split_args, DirEntry, FileInfo, FileSystem, GitError, Repo};

fn reference_sha1(data: &[u8]) -> [u8; 20] {
    let mut h: [u32; 5] = [0x67452301, 0xEFCDAB89, 0x98BADCFE, 0x10325476, 0xC3D2E1F0];
    let mut message = data.to_vec();
    let bit_len = (data.len() as u64) * 8;
    message.push(0x80);
    while message.len() % 64 != 56 {
        message.push(0);
    }
    message.extend_from_slice(&bit_len.to_be_bytes());
    for chunk in message.chunks_exact(64) {
        let mut w = [0u32; 80];
        for index in 0..16 {
            w[index] = u32::from_be_bytes([
                chunk[index * 4],
                chunk[index * 4 + 1],
                chunk[index * 4 + 2],
                chunk[index * 4 + 3],
            ]);
        }
        for index in 16..80 {
            w[index] = (w[index - 3] ^ w[index - 8] ^ w[index - 14] ^ w[index - 16]).rotate_left(1);
        }
        let mut a = h[0];
        let mut b = h[1];
        let mut c = h[2];
        let mut d = h[3];
        let mut e = h[4];
        for index in 0..80 {
            let (f, k) = if index < 20 {
                ((b & c) | ((!b) & d), 0x5A827999u32)
            } else if index < 40 {
                (b ^ c ^ d, 0x6ED9EBA1)
            } else if index < 60 {
                ((b & c) | (b & d) | (c & d), 0x8F1BBCDC)
            } else {
                (b ^ c ^ d, 0xCA62C1D6)
            };
            let temp = a
                .rotate_left(5)
                .wrapping_add(f)
                .wrapping_add(e)
                .wrapping_add(k)
                .wrapping_add(w[index]);
            e = d;
            d = c;
            c = b.rotate_left(30);
            b = a;
            a = temp;
        }
        h[0] = h[0].wrapping_add(a);
        h[1] = h[1].wrapping_add(b);
        h[2] = h[2].wrapping_add(c);
        h[3] = h[3].wrapping_add(d);
        h[4] = h[4].wrapping_add(e);
    }
    let mut out = [0u8; 20];
    for index in 0..5 {
        out[index * 4..index * 4 + 4].copy_from_slice(&h[index].to_be_bytes());
    }
    out
}

fn hex(bytes: &[u8]) -> String {
    let mut out = String::new();
    for byte in bytes {
        out.push_str(&format!("{:02x}", byte));
    }
    out
}

fn object_bytes(kind: &str, content: &[u8]) -> Vec<u8> {
    let mut raw = format!("{} {}\0", kind, content.len()).into_bytes();
    raw.extend_from_slice(content);
    raw
}

fn object_oid(kind: &str, content: &[u8]) -> [u8; 20] {
    reference_sha1(&object_bytes(kind, content))
}

fn adler32(data: &[u8]) -> u32 {
    let mut a = 1u32;
    let mut b = 0u32;
    for byte in data {
        a = (a + *byte as u32) % 65521;
        b = (b + a) % 65521;
    }
    (b << 16) | a
}

fn inflate_stored(data: &[u8]) -> Vec<u8> {
    assert_eq!(&data[..2], &[0x78, 0x01]);
    assert_eq!(data.len() >= 6, true);
    let end = data.len() - 4;
    let mut pos = 2usize;
    let mut out = Vec::new();
    loop {
        let header = data[pos];
        pos += 1;
        assert_eq!(header & 0x06, 0);
        let length = u16::from_le_bytes([data[pos], data[pos + 1]]) as usize;
        let complement = u16::from_le_bytes([data[pos + 2], data[pos + 3]]);
        assert_eq!(complement, !(length as u16));
        pos += 4;
        out.extend_from_slice(&data[pos..pos + length]);
        pos += length;
        if header & 0x01 != 0 {
            break;
        }
    }
    assert_eq!(pos, end);
    let stored = u32::from_be_bytes([data[end], data[end + 1], data[end + 2], data[end + 3]]);
    assert_eq!(stored, adler32(&out));
    out
}

struct VolumeFs<'a, D: BlockDevice> {
    volume: &'a mut Volume<D>,
}

impl<'a, D: BlockDevice> VolumeFs<'a, D> {
    fn new(volume: &'a mut Volume<D>) -> Self {
        Self { volume }
    }

    fn absolute(path: &str) -> String {
        if path.starts_with('/') {
            path.to_string()
        } else {
            format!("/{}", path)
        }
    }
}

fn map_error(error: FsError) -> GitError {
    match error {
        FsError::NotFound => GitError::NotFound,
        FsError::Exists => GitError::AlreadyExists,
        FsError::IsADirectory => GitError::IsADirectory,
        FsError::NotADirectory => GitError::NotADirectory,
        FsError::InvalidName => GitError::InvalidPath,
        other => GitError::Io(other.reason()),
    }
}

impl<'a, D: BlockDevice> FileSystem for VolumeFs<'a, D> {
    fn stat(&mut self, path: &str) -> Result<Option<FileInfo>, GitError> {
        let path = Self::absolute(path);
        match self.volume.stat(&path) {
            Ok(info) => Ok(Some(FileInfo {
                is_dir: info.is_dir,
                size: info.size as u64,
                uid: info.uid,
                gid: info.gid,
                ino: info.ino,
            })),
            Err(FsError::NotFound) => Ok(None),
            Err(error) => Err(map_error(error)),
        }
    }

    fn list_dir(&mut self, path: &str) -> Result<Vec<DirEntry>, GitError> {
        let path = Self::absolute(path);
        let entries = self.volume.list(&path).map_err(map_error)?;
        Ok(entries
            .into_iter()
            .map(|entry| DirEntry {
                name: entry.name,
                is_dir: entry.is_dir,
            })
            .collect())
    }

    fn read_file(&mut self, path: &str) -> Result<Vec<u8>, GitError> {
        let path = Self::absolute(path);
        self.volume.read_file(&path).map_err(map_error)
    }

    fn write_file(&mut self, path: &str, data: &[u8]) -> Result<(), GitError> {
        let path = Self::absolute(path);
        match self.volume.stat(&path) {
            Ok(_) => self.volume.write_file(&path, data).map_err(map_error),
            Err(FsError::NotFound) => {
                self.volume
                    .create_file(&path, 0, 0, 0o644)
                    .map_err(map_error)?;
                if data.is_empty() {
                    Ok(())
                } else {
                    self.volume.write_file(&path, data).map_err(map_error)
                }
            }
            Err(error) => Err(map_error(error)),
        }
    }

    fn mkdir(&mut self, path: &str) -> Result<(), GitError> {
        let path = Self::absolute(path);
        self.volume
            .mkdir(&path, 0, 0, 0o755)
            .map(|_| ())
            .map_err(map_error)
    }

    fn remove_file(&mut self, path: &str) -> Result<(), GitError> {
        let path = Self::absolute(path);
        self.volume.unlink(&path).map_err(map_error)
    }
}

fn fresh_volume() -> Volume<RamDisk> {
    let mut disk = RamDisk::new(512 * 8);
    Volume::format(&mut disk, 512).expect("format test volume");
    Volume::mount(disk).expect("mount test volume")
}

fn create_work_file(volume: &mut Volume<RamDisk>, path: &str, content: &[u8]) {
    volume
        .create_file(path, 0, 0, 0o644)
        .expect("create work file");
    if !content.is_empty() {
        volume.write_file(path, content).expect("write work file");
    }
}

fn export_volume(volume: &mut Volume<RamDisk>, directory: &Path) {
    if directory.exists() {
        std::fs::remove_dir_all(directory).expect("remove old export");
    }
    std::fs::create_dir_all(directory).expect("create export directory");
    let entries = volume.tree();
    for (path, info) in entries {
        let relative = path.trim_start_matches('/');
        if relative.is_empty() {
            continue;
        }
        let target = directory.join(relative);
        if info.is_dir {
            std::fs::create_dir_all(&target).expect("export directory");
        } else {
            if let Some(parent) = target.parent() {
                std::fs::create_dir_all(parent).expect("export parent directory");
            }
            let data = volume.read_file(&path).expect("read exported file");
            std::fs::write(&target, data).expect("write exported file");
        }
    }
}

#[test]
fn sha1_matches_known_values_and_reference() {
    assert_eq!(
        hex(&sha1::sha1(b"abc")),
        "a9993e364706816aba3e25717850c26c9cd0d89d"
    );
    assert_eq!(
        hex(&sha1::sha1(&object_bytes("blob", b""))),
        "e69de29bb2d1d6434b8b29ae775ad8c2e48c5391"
    );
    let samples: [&[u8]; 4] = [
        b"",
        b"hello\n",
        b"a longer sample with several bytes",
        &[0u8, 1, 2, 3],
    ];
    for sample in samples {
        assert_eq!(sha1::sha1(sample), reference_sha1(sample));
        assert_eq!(hex(&sha1::sha1(sample)), hex(&reference_sha1(sample)));
    }
}

#[test]
fn two_commits_index_layout_checkout_and_git_export() {
    let mut volume = fresh_volume();
    create_work_file(&mut volume, "/a.txt", b"hello\n");
    let ino = volume.stat("/a.txt").unwrap().ino;
    let t1 = 1_700_000_000u64;
    let t2 = 1_700_000_001u64;

    {
        let mut fs = VolumeFs::new(&mut volume);
        let mut repo = Repo::new(&mut fs, "/");
        repo.init().expect("init");
        repo.add("a.txt", t1).expect("add first version");
    }
    assert_eq!(
        String::from_utf8(volume.read_file("/.git/HEAD").unwrap()).unwrap(),
        "ref: refs/heads/main\n"
    );

    let blob1 = object_oid("blob", b"hello\n");
    let blob1_hex = hex(&blob1);
    let object_path = format!("/.git/objects/{}/{}", &blob1_hex[..2], &blob1_hex[2..]);
    {
        let mut fs = VolumeFs::new(&mut volume);
        let data = fs.read_file(&object_path).expect("blob object exists");
        let raw = inflate_stored(&data);
        assert_eq!(raw, object_bytes("blob", b"hello\n"));
        assert_eq!(hex(&reference_sha1(&raw)), blob1_hex);
    }

    let index = volume
        .read_file("/.git/index")
        .expect("read index after add");
    assert_eq!(&index[0..4], b"DIRC");
    assert_eq!(
        u32::from_be_bytes([index[4], index[5], index[6], index[7]]),
        2
    );
    assert_eq!(
        u32::from_be_bytes([index[8], index[9], index[10], index[11]]),
        1
    );
    assert_eq!(index.len(), 12 + 72 + 20);
    let entry = &index[12..];
    assert_eq!(
        u32::from_be_bytes(entry[0..4].try_into().unwrap()),
        t1 as u32
    );
    assert_eq!(u32::from_be_bytes(entry[4..8].try_into().unwrap()), 0);
    assert_eq!(
        u32::from_be_bytes(entry[8..12].try_into().unwrap()),
        t1 as u32
    );
    assert_eq!(u32::from_be_bytes(entry[12..16].try_into().unwrap()), 0);
    assert_eq!(u32::from_be_bytes(entry[16..20].try_into().unwrap()), 0);
    assert_eq!(u32::from_be_bytes(entry[20..24].try_into().unwrap()), ino);
    assert_eq!(
        u32::from_be_bytes(entry[24..28].try_into().unwrap()),
        0o100644
    );
    assert_eq!(u32::from_be_bytes(entry[28..32].try_into().unwrap()), 0);
    assert_eq!(u32::from_be_bytes(entry[32..36].try_into().unwrap()), 0);
    assert_eq!(u32::from_be_bytes(entry[36..40].try_into().unwrap()), 6);
    assert_eq!(&entry[40..60], &blob1);
    assert_eq!(u16::from_be_bytes([entry[60], entry[61]]), 5);
    assert_eq!(&entry[62..67], b"a.txt");
    assert_eq!(&entry[67..72], &[0u8; 5]);
    let trailer = &index[index.len() - 20..];
    assert_eq!(trailer, &reference_sha1(&index[..index.len() - 20]));
    assert_eq!(IndexEntry::on_disk_size(5), 72);

    let tree1_body = {
        let mut body = b"100644 a.txt\0".to_vec();
        body.extend_from_slice(&blob1);
        body
    };
    let tree1 = object_oid("tree", &tree1_body);
    let tree1_hex = hex(&tree1);
    let commit1_body = format!(
        "tree {}\nauthor Test User <test@example.com> {} +0000\ncommitter Test User <test@example.com> {} +0000\n\nfirst commit\n",
        tree1_hex, t1, t1
    );
    let commit1_hex = hex(&reference_sha1(&object_bytes(
        "commit",
        commit1_body.as_bytes(),
    )));

    {
        let mut fs = VolumeFs::new(&mut volume);
        let mut repo = Repo::new(&mut fs, "/");
        let hash = repo
            .commit("first commit", "Test User", "test@example.com", t1)
            .expect("first commit");
        assert_eq!(hash, commit1_hex);
        assert_eq!(repo.rev_parse_head().unwrap().trim(), commit1_hex);
        repo.create_branch("first")
            .expect("create branch at first commit");
    }
    let commit_path = format!("/.git/objects/{}/{}", &commit1_hex[..2], &commit1_hex[2..]);
    {
        let mut fs = VolumeFs::new(&mut volume);
        let compressed = fs.read_file(&commit_path).expect("commit object exists");
        let raw = inflate_stored(&compressed);
        assert_eq!(raw, object_bytes("commit", commit1_body.as_bytes()));
        assert_eq!(hex(&reference_sha1(&raw)), commit1_hex);
    }
    assert_eq!(
        String::from_utf8(volume.read_file("/.git/refs/heads/main").unwrap()).unwrap(),
        format!("{}\n", commit1_hex)
    );

    volume
        .write_file("/a.txt", b"hello\nworld\n")
        .expect("modify work file");
    {
        let mut fs = VolumeFs::new(&mut volume);
        let mut repo = Repo::new(&mut fs, "/");
        repo.add("a.txt", t2).expect("add second version");
    }

    let blob2 = object_oid("blob", b"hello\nworld\n");
    let index2 = volume
        .read_file("/.git/index")
        .expect("read index after second add");
    assert_eq!(index2.len(), 104);
    assert_eq!(&index2[12 + 40..12 + 60], &blob2);
    assert_eq!(
        u32::from_be_bytes(index2[12 + 36..12 + 40].try_into().unwrap()),
        12
    );
    assert_eq!(&index2[84..104], &reference_sha1(&index2[..84]));

    let tree2_body = {
        let mut body = b"100644 a.txt\0".to_vec();
        body.extend_from_slice(&blob2);
        body
    };
    let tree2 = object_oid("tree", &tree2_body);
    let tree2_hex = hex(&tree2);
    let commit2_body = format!(
        "tree {}\nparent {}\nauthor Test User <test@example.com> {} +0000\ncommitter Test User <test@example.com> {} +0000\n\nsecond commit\n",
        tree2_hex, commit1_hex, t2, t2
    );
    let commit2_hex = hex(&reference_sha1(&object_bytes(
        "commit",
        commit2_body.as_bytes(),
    )));

    {
        let mut fs = VolumeFs::new(&mut volume);
        let mut repo = Repo::new(&mut fs, "/");
        let hash = repo
            .commit("second commit", "Test User", "test@example.com", t2)
            .expect("second commit");
        assert_eq!(hash, commit2_hex);
        assert_eq!(repo.rev_parse_head().unwrap().trim(), commit2_hex);
        let log = repo.log().expect("log");
        assert!(log.contains(&commit1_hex));
        assert!(log.contains(&commit2_hex));
        assert!(log.contains("first commit"));
        assert!(log.contains("second commit"));
        let status = repo.status().expect("status");
        assert!(status.contains("On branch main\n"));
        assert!(status.contains("nothing to commit, working tree clean\n"));
        let branches = repo.branches().expect("branches");
        assert!(branches.contains("* main\n"));
        assert!(branches.contains("  first\n"));

        repo.checkout("first", t2).expect("checkout first");
    }
    assert_eq!(volume.read_file("/a.txt").unwrap(), b"hello\n");
    assert_eq!(
        String::from_utf8(volume.read_file("/.git/HEAD").unwrap()).unwrap(),
        "ref: refs/heads/first\n"
    );
    let index_after_first = volume.read_file("/.git/index").unwrap();
    assert_eq!(&index_after_first[12 + 40..12 + 60], &blob1);
    {
        let mut fs = VolumeFs::new(&mut volume);
        let mut repo = Repo::new(&mut fs, "/");
        assert_eq!(repo.rev_parse_head().unwrap().trim(), commit1_hex);
        repo.checkout("main", t2).expect("checkout main");
    }
    assert_eq!(volume.read_file("/a.txt").unwrap(), b"hello\nworld\n");
    assert_eq!(
        String::from_utf8(volume.read_file("/.git/HEAD").unwrap()).unwrap(),
        "ref: refs/heads/main\n"
    );

    let export = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../build/git-test-repo");
    export_volume(&mut volume, &export);
    assert!(export.join(".git/HEAD").is_file());
}

#[test]
fn diff_status_and_bad_input_errors() {
    let mut volume = fresh_volume();
    {
        let mut fs = VolumeFs::new(&mut volume);
        let mut repo = Repo::new(&mut fs, "/");
        assert_eq!(
            repo.status().unwrap_err().message(),
            "not a git repository (run git init)"
        );
        repo.init().unwrap();
        assert_eq!(
            repo.init().unwrap_err().message(),
            "repository already exists"
        );
        assert_eq!(
            repo.rev_parse_head().unwrap_err().message(),
            "no commits yet"
        );
        assert_eq!(
            repo.status().unwrap(),
            "On branch main\nnothing to commit, working tree clean\n"
        );
        assert_eq!(
            repo.add("missing.txt", 100).unwrap_err().message(),
            "path does not exist"
        );
        assert!(repo.add("../escape", 100).is_err());
        assert!(repo.add("/etc/passwd", 100).is_err());
        assert_eq!(
            repo.run(&["commit"], 100, "A", "a@example.com")
                .unwrap_err()
                .message(),
            "usage: git commit -m \"message\""
        );
        assert_eq!(repo.log().unwrap_err().message(), "no commits yet");
        assert_eq!(
            repo.checkout("missing", 100).unwrap_err().message(),
            "branch not found"
        );
        assert!(repo.create_branch("bad..name").is_err());
        assert_eq!(
            repo.run(&["frobnicate"], 100, "A", "a@example.com")
                .unwrap_err()
                .message(),
            "unknown git subcommand"
        );
        assert_eq!(
            repo.run(&["rev-parse", "HEAD"], 100, "A", "a@example.com")
                .unwrap_err()
                .message(),
            "no commits yet"
        );
    }

    create_work_file(&mut volume, "/a.txt", b"hello\n");
    {
        let mut fs = VolumeFs::new(&mut volume);
        let mut repo = Repo::new(&mut fs, "/");
        repo.run(&["add", "a.txt"], 100, "A", "a@example.com")
            .unwrap();
        repo.run(&["commit", "-m", "first"], 100, "A", "a@example.com")
            .expect("commit through run");
    }
    volume
        .write_file("/a.txt", b"hello world\n")
        .expect("modify file");
    create_work_file(&mut volume, "/new.txt", b"new\n");
    {
        let mut fs = VolumeFs::new(&mut volume);
        let mut repo = Repo::new(&mut fs, "/");
        let status = repo.status().unwrap();
        assert!(status.contains("Changes not staged for commit:"));
        assert!(status.contains("  modified: a.txt\n"));
        assert!(status.contains("Untracked files:"));
        assert!(status.contains("  new.txt\n"));
        let diff = repo.diff().unwrap();
        assert!(diff.contains("diff --git a/a.txt b/a.txt\n"));
        assert!(diff.contains("--- a/a.txt\n"));
        assert!(diff.contains("+++ b/a.txt\n"));
        assert!(diff.contains("@@ "));
        assert!(diff.contains("-hello\n"));
        assert!(diff.contains("+hello world\n"));
        assert!(diff.contains("+++ b/new.txt\n"));
        assert!(diff.contains("+new\n"));
        assert!(repo
            .run(
                &["commit", "-m", "nothing staged"],
                200,
                "A",
                "a@example.com"
            )
            .is_err());
    }
}

#[test]
fn index_entry_size_padding_rule() {
    assert_eq!(IndexEntry::on_disk_size(1), 64);
    assert_eq!(IndexEntry::on_disk_size(2), 72);
    assert_eq!(IndexEntry::on_disk_size(3), 72);
    assert_eq!(IndexEntry::on_disk_size(5), 72);
    assert_eq!(IndexEntry::on_disk_size(6), 72);
    assert_eq!(IndexEntry::on_disk_size(7), 72);
    assert_eq!(IndexEntry::on_disk_size(8), 72);
    assert_eq!(IndexEntry::on_disk_size(9), 72);
    assert_eq!(IndexEntry::on_disk_size(10), 80);
    assert_eq!(IndexEntry::on_disk_size(38), 104);
}

#[test]
fn shell_commands_commit_branch_checkout_and_export() {
    let mut volume = fresh_volume();
    create_work_file(&mut volume, "/notes.txt", b"alpha\n");
    let t1 = 1_700_000_100u64;
    let t2 = 1_700_000_200u64;
    let author = "root";
    let email = "root@angelos.local";

    {
        let mut fs = VolumeFs::new(&mut volume);
        let mut repo = Repo::new(&mut fs, "/");
        let init = split_args("git init").expect("parse init");
        assert_eq!(init, ["git", "init"]);
        assert_eq!(
            split_args("git commit -m \"unterminated"),
            Err("unterminated quote")
        );
        assert!(repo.run(&init[1..], t1, author, email).unwrap().contains("Initialized empty Git repository"));
        assert_eq!(
            repo.run(&["add"], t1, author, email).unwrap_err().message(),
            "usage: git add <path>"
        );
        assert_eq!(
            repo.run(&["status", "extra"], t1, author, email).unwrap_err().message(),
            "usage: git status"
        );
        assert_eq!(
            repo.run(&["init", "again"], t1, author, email).unwrap_err().message(),
            "usage: git init"
        );
        assert_eq!(
            repo.run(&["log", "extra"], t1, author, email).unwrap_err().message(),
            "usage: git log"
        );
        assert_eq!(
            repo.run(&["diff", "extra"], t1, author, email).unwrap_err().message(),
            "usage: git diff"
        );
        assert_eq!(
            repo.run(&["frobnicate"], t1, author, email).unwrap_err().message(),
            "unknown git subcommand"
        );
        assert_eq!(
            repo.run(&["checkout", "missing"], t1, author, email).unwrap_err().message(),
            "branch not found"
        );
        let status = repo.run(&["status"], t1, author, email).unwrap();
        assert!(status.contains("On branch main\n"));
        assert!(status.contains("Untracked files:\n  notes.txt\n"));

        let add = split_args("git add notes.txt").expect("parse add");
        let added = repo.run(&add[1..], t1, author, email).unwrap();
        assert!(added.contains("Added 1 path(s) from notes.txt"));
        let commit = split_args("git commit -m \"first commit\"").expect("parse commit");
        assert_eq!(commit, ["git", "commit", "-m", "first commit"]);
        let committed = repo.run(&commit[1..], t1, author, email).unwrap();
        assert!(committed.starts_with("[main "));
        assert!(committed.contains("] first commit\n"));
        let head = repo.run(&["rev-parse", "HEAD"], t1, author, email).unwrap();
        assert_eq!(head.trim().len(), 40);
        assert_eq!(
            repo.run(&["branch", "feature"], t1, author, email).unwrap(),
            "Created branch 'feature'\n"
        );
    }

    volume
        .write_file("/notes.txt", b"alpha\nbeta\n")
        .expect("modify notes");
    create_work_file(&mut volume, "/extra.txt", b"more\n");

    {
        let mut fs = VolumeFs::new(&mut volume);
        let mut repo = Repo::new(&mut fs, "/");
        let status = repo.run(&["status"], t2, author, email).unwrap();
        assert!(status.contains("Changes not staged for commit:"));
        assert!(status.contains("  modified: notes.txt\n"));
        assert!(status.contains("Untracked files:\n  extra.txt\n"));
        let diff = repo.run(&["diff"], t2, author, email).unwrap();
        assert!(diff.contains("diff --git a/notes.txt b/notes.txt\n"));
        assert!(diff.contains("+beta\n"));
        assert!(diff.contains("+++ b/extra.txt\n"));
        let added = repo
            .run(&["add", "notes.txt", "extra.txt"], t2, author, email)
            .unwrap();
        assert!(added.contains("Added 2 path(s) from notes.txt extra.txt"));
        let commit = split_args("git commit -m \"second commit\"").expect("parse second commit");
        let committed = repo.run(&commit[1..], t2, author, email).unwrap();
        assert!(committed.contains("] second commit\n"));
        let log = repo.run(&["log"], t2, author, email).unwrap();
        assert!(log.contains("first commit"));
        assert!(log.contains("second commit"));
        assert!(log.contains("Author: root <root@angelos.local> 1700000100 +0000\n"));
        assert!(log.contains("Author: root <root@angelos.local> 1700000200 +0000\n"));
        let branches = repo.run(&["branch"], t2, author, email).unwrap();
        assert!(branches.contains("* main\n"));
        assert!(branches.contains("  feature\n"));
        assert_eq!(repo.run(&["diff"], t2, author, email).unwrap(), "");
        assert_eq!(
            repo.run(&["checkout", "feature"], t2, author, email).unwrap(),
            "Switched to branch 'feature'\n"
        );
    }

    assert_eq!(volume.read_file("/notes.txt").unwrap(), b"alpha\n");
    assert_eq!(volume.stat("/extra.txt").unwrap_err(), FsError::NotFound);
    assert_eq!(
        String::from_utf8(volume.read_file("/.git/HEAD").unwrap()).unwrap(),
        "ref: refs/heads/feature\n"
    );
    assert!(volume.stat("/.git/refs/heads/main").is_ok());
    assert!(volume.stat("/.git/refs/heads/feature").is_ok());
    let index_bytes = volume.read_file("/.git/index").unwrap();
    assert_eq!(&index_bytes[0..4], b"DIRC");
    assert_eq!(&index_bytes[4..8], &2u32.to_be_bytes());
    let exported = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../build/git-shell-repo");
    export_volume(&mut volume, &exported);
    assert!(exported.join(".git/HEAD").is_file());
    assert!(exported.join(".git/index").is_file());
}

#[test]
fn corrupt_index_stale_index_object_and_size_errors() {
    let author = "root";
    let email = "root@angelos.local";

    // A valid checksum over a header with a huge entry count must not allocate.
    let mut volume = fresh_volume();
    create_work_file(&mut volume, "/notes.txt", b"alpha\n");
    {
        let mut fs = VolumeFs::new(&mut volume);
        let mut repo = Repo::new(&mut fs, "/");
        repo.init().unwrap();
    }
    let mut huge = Vec::new();
    huge.extend_from_slice(b"DIRC");
    huge.extend_from_slice(&2u32.to_be_bytes());
    huge.extend_from_slice(&u32::MAX.to_be_bytes());
    let digest = reference_sha1(&huge);
    huge.extend_from_slice(&digest);
    create_work_file(&mut volume, "/.git/index", &huge);
    {
        let mut fs = VolumeFs::new(&mut volume);
        let mut repo = Repo::new(&mut fs, "/");
        assert_eq!(
            repo.status().unwrap_err().message(),
            "index is corrupt or has an unsupported format"
        );
        assert_eq!(
            repo.commit("broken", author, email, 100).unwrap_err().message(),
            "index is corrupt or has an unsupported format"
        );
    }

    // A syntactically valid index whose object is missing must fail on commit.
    let mut volume = fresh_volume();
    create_work_file(&mut volume, "/a.txt", b"hello\n");
    {
        let mut fs = VolumeFs::new(&mut volume);
        let mut repo = Repo::new(&mut fs, "/");
        repo.init().unwrap();
    }
    let stale = index::encode(&[IndexEntry {
        path: String::from("a.txt"),
        oid: [0xAB; 20],
        ctime_seconds: 100,
        ctime_nanos: 0,
        mtime_seconds: 100,
        mtime_nanos: 0,
        dev: 0,
        ino: 1,
        mode: 0o100644,
        uid: 0,
        gid: 0,
        size: 6,
    }])
    .unwrap();
    create_work_file(&mut volume, "/.git/index", &stale);
    {
        let mut fs = VolumeFs::new(&mut volume);
        let mut repo = Repo::new(&mut fs, "/");
        assert!(repo.status().unwrap().contains("modified: a.txt"));
        assert_eq!(
            repo.commit("stale", author, email, 100).unwrap_err().message(),
            "object is missing, corrupt or uses an unsupported compression"
        );
    }

    // Corrupt blob data gives a clean object error for diff and checkout.
    let mut volume = fresh_volume();
    create_work_file(&mut volume, "/a.txt", b"hello\n");
    {
        let mut fs = VolumeFs::new(&mut volume);
        let mut repo = Repo::new(&mut fs, "/");
        repo.init().unwrap();
        repo.add("a.txt", 100).unwrap();
        repo.commit("first", author, email, 100).unwrap();
    }
    let blob = object_oid("blob", b"hello\n");
    let blob_hex = hex(&blob);
    let object_path = format!("/.git/objects/{}/{}", &blob_hex[..2], &blob_hex[2..]);
    volume
        .write_file(&object_path, b"not a zlib stream")
        .expect("corrupt blob object");
    {
        let mut fs = VolumeFs::new(&mut volume);
        let mut repo = Repo::new(&mut fs, "/");
        assert_eq!(
            repo.diff().unwrap_err().message(),
            "object is missing, corrupt or uses an unsupported compression"
        );
        assert_eq!(
            repo.checkout("main", 200).unwrap_err().message(),
            "object is missing, corrupt or uses an unsupported compression"
        );
    }

    // A file at the AngelFS byte limit expands past it as a loose object.
    let mut volume = fresh_volume();
    let large = vec![0x55u8; MAX_FILE_BYTES];
    create_work_file(&mut volume, "/large.bin", &large);
    {
        let mut fs = VolumeFs::new(&mut volume);
        let mut repo = Repo::new(&mut fs, "/");
        repo.init().unwrap();
        let error = repo.add("large.bin", 100).unwrap_err();
        assert_eq!(error.message(), "file exceeds the size limit");
    }
}
