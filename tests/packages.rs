//! Host-side tests for the package manager core in `kernel/src/pkg.rs`.
//!
//! The kernel is `no_std` and bare metal, so `cargo test` cannot run its
//! modules. This test compiles the same package core into a host binary:
//!
//!   rustc --edition 2021 --test tests/packages.rs -o build/packages-test
//!   ANGEL_PACKAGE_DIR=build/packages build/packages-test
//!
//! The fake volume lives in memory and can fail a write on purpose, so the
//! atomic-failure path runs without a disk. When `ANGEL_PACKAGE_DIR` is set,
//! the last test also drives the real `index` and archives built by
//! `scripts/build-packages.sh`.

#![allow(dead_code)]

extern crate alloc;

#[path = "../kernel/src/pkg.rs"]
mod pkg;

use std::cmp::Ordering;
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use pkg::{
    authorize, available, compare_versions, find_program, info, install, installed_packages,
    parse_index, parse_manifest, parse_sha256_file, parse_tar, remove, sha256_hex, Sha256, Volume,
    VolumeEntry, INDEX_PATH, INSTALL_ROOT, MANIFEST_NAME, PACKAGE_ROOT, SEARCH_PATH,
};

const ZERO_HASH: &str = "0000000000000000000000000000000000000000000000000000000000000000";

struct FakeVolume {
    dirs: BTreeSet<String>,
    files: BTreeMap<String, Vec<u8>>,
    max_file_bytes: usize,
    write_count: usize,
    fail_write_at: Option<usize>,
    deny_archive_read: bool,
}

impl FakeVolume {
    fn new() -> Self {
        let mut dirs = BTreeSet::new();
        for path in [
            "/",
            "/system",
            "/system/packages",
            "/usr",
            "/usr/pkgs",
            "/tmp",
        ] {
            dirs.insert(path.to_string());
        }
        Self {
            dirs,
            files: BTreeMap::new(),
            max_file_bytes: 4096,
            write_count: 0,
            fail_write_at: None,
            deny_archive_read: false,
        }
    }

    fn preload(&mut self, path: &str, data: &[u8]) {
        if let Some(parent) = fake_parent(path) {
            assert!(self.dirs.contains(parent), "missing parent {parent}");
        }
        self.files.insert(path.to_string(), data.to_vec());
    }

    fn staged_entries(&self) -> Vec<String> {
        self.files
            .keys()
            .chain(self.dirs.iter())
            .filter(|path| path.contains(".staging"))
            .cloned()
            .collect()
    }
}

fn fake_parent(path: &str) -> Option<&str> {
    let trimmed = path.trim_end_matches('/');
    if trimmed.is_empty() || trimmed == "/" {
        return None;
    }
    Some(match trimmed.rfind('/') {
        Some(0) => "/",
        Some(index) => &trimmed[..index],
        None => "/",
    })
}

impl Volume for FakeVolume {
    fn read(&mut self, path: &str) -> Result<Vec<u8>, String> {
        if self.deny_archive_read && path.ends_with(".tar") {
            panic!("installer read the complete archive");
        }
        self.files
            .get(path)
            .cloned()
            .ok_or_else(|| format!("file does not exist: {path}"))
    }

    fn size(&mut self, path: &str) -> Result<usize, String> {
        self.files.get(path).map(Vec::len).ok_or_else(|| format!("file does not exist: {path}"))
    }

    fn read_at(&mut self, path: &str, offset: usize, out: &mut [u8]) -> Result<usize, String> {
        let data = self.files.get(path).ok_or_else(|| format!("file does not exist: {path}"))?;
        if offset >= data.len() { return Ok(0); }
        let count = out.len().min(data.len() - offset);
        out[..count].copy_from_slice(&data[offset..offset + count]);
        Ok(count)
    }

    fn write_at(&mut self, path: &str, offset: usize, data: &[u8]) -> Result<(), String> {
        self.write_count += 1;
        if self.fail_write_at == Some(self.write_count) {
            return Err(String::from("simulated disk write failure"));
        }
        let file = self.files.get_mut(path).ok_or_else(|| format!("file does not exist: {path}"))?;
        let end = offset.checked_add(data.len()).ok_or_else(|| String::from("file size overflow"))?;
        if end > self.max_file_bytes { return Err(String::from("no space")); }
        file.resize(end.max(file.len()), 0);
        file[offset..end].copy_from_slice(data);
        Ok(())
    }

    fn write(&mut self, path: &str, data: &[u8]) -> Result<(), String> {
        self.write_count += 1;
        if self.fail_write_at == Some(self.write_count) {
            return Err(String::from("simulated disk write failure"));
        }
        let Some(parent) = fake_parent(path) else {
            return Err(String::from("path names the root directory"));
        };
        if !self.dirs.contains(parent) {
            return Err(format!("parent directory does not exist: {parent}"));
        }
        if self.dirs.contains(path) {
            return Err(format!("is a directory: {path}"));
        }
        if data.len() > self.max_file_bytes {
            return Err(format!(
                "file content exceeds {} bytes",
                self.max_file_bytes
            ));
        }
        self.files.insert(path.to_string(), data.to_vec());
        Ok(())
    }

    fn remove(&mut self, path: &str) -> Result<(), String> {
        if self.dirs.contains(path) {
            return Err(format!("is a directory: {path}"));
        }
        self.files
            .remove(path)
            .map(|_| ())
            .ok_or_else(|| format!("file does not exist: {path}"))
    }

    fn mkdir(&mut self, path: &str) -> Result<(), String> {
        let Some(parent) = fake_parent(path) else {
            return Err(String::from("path names the root directory"));
        };
        if !self.dirs.contains(parent) {
            return Err(format!("parent directory does not exist: {parent}"));
        }
        if self.exists(path) {
            return Err(format!("name already exists: {path}"));
        }
        self.dirs.insert(path.to_string());
        Ok(())
    }

    fn rmdir(&mut self, path: &str) -> Result<(), String> {
        if !self.dirs.contains(path) {
            return Err(format!("directory does not exist: {path}"));
        }
        let prefix = format!("{path}/");
        if self.files.keys().any(|file| file.starts_with(&prefix))
            || self.dirs.iter().any(|dir| dir.starts_with(&prefix))
        {
            return Err(format!("directory is not empty: {path}"));
        }
        self.dirs.remove(path);
        Ok(())
    }

    fn list(&mut self, path: &str) -> Result<Vec<VolumeEntry>, String> {
        if !self.dirs.contains(path) {
            return Err(format!("directory does not exist: {path}"));
        }
        let mut entries: BTreeMap<String, bool> = BTreeMap::new();
        for file in self.files.keys() {
            if fake_parent(file) == Some(path) {
                if let Some(name) = file.rsplit('/').next() {
                    entries.insert(name.to_string(), false);
                }
            }
        }
        for dir in &self.dirs {
            if dir != path && fake_parent(dir) == Some(path) {
                if let Some(name) = dir.rsplit('/').next() {
                    entries.insert(name.to_string(), true);
                }
            }
        }
        Ok(entries
            .into_iter()
            .map(|(name, is_dir)| VolumeEntry { name, is_dir })
            .collect())
    }

    fn exists(&mut self, path: &str) -> bool {
        self.dirs.contains(path) || self.files.contains_key(path)
    }

    fn is_dir(&mut self, path: &str) -> bool {
        self.dirs.contains(path)
    }

    fn rename(&mut self, from: &str, to: &str) -> Result<(), String> {
        if !self.exists(from) {
            return Err(format!("source does not exist: {from}"));
        }
        if self.exists(to) {
            return Err(format!("destination already exists: {to}"));
        }
        let Some(parent) = fake_parent(to) else {
            return Err(String::from("path names the root directory"));
        };
        if !self.dirs.contains(parent) {
            return Err(format!("destination parent does not exist: {parent}"));
        }
        if self.dirs.contains(from) {
            let prefix = format!("{from}/");
            let dirs: Vec<String> = self
                .dirs
                .iter()
                .filter(|dir| *dir == from || dir.starts_with(&prefix))
                .cloned()
                .collect();
            let files: Vec<String> = self
                .files
                .keys()
                .filter(|file| file.starts_with(&prefix))
                .cloned()
                .collect();
            for dir in dirs {
                let moved = format!("{to}{}", &dir[from.len()..]);
                self.dirs.remove(&dir);
                self.dirs.insert(moved);
            }
            for file in files {
                let moved = format!("{to}{}", &file[from.len()..]);
                if let Some(data) = self.files.remove(&file) {
                    self.files.insert(moved, data);
                }
            }
            Ok(())
        } else {
            let data = self.files.remove(from).unwrap();
            self.files.insert(to.to_string(), data);
            Ok(())
        }
    }

    fn max_file_bytes(&self) -> usize {
        self.max_file_bytes
    }
}

fn tar_header(name: &str, size: usize, mode: u32, typeflag: u8) -> [u8; 512] {
    let mut header = [0u8; 512];
    let encoded = name.as_bytes();
    header[..encoded.len()].copy_from_slice(encoded);
    let mode_text = format!("{mode:07o}\0");
    header[100..108].copy_from_slice(mode_text.as_bytes());
    header[108..116].copy_from_slice(b"0000000\0");
    header[116..124].copy_from_slice(b"0000000\0");
    let size_text = format!("{size:011o}\0");
    header[124..136].copy_from_slice(size_text.as_bytes());
    header[136..148].copy_from_slice(b"00000000000\0");
    header[148..156].copy_from_slice(b"        ");
    header[156] = typeflag;
    header[257..263].copy_from_slice(b"ustar\0");
    header[263..265].copy_from_slice(b"00");
    let sum: u32 = header.iter().map(|byte| *byte as u32).sum();
    let sum_text = format!("{sum:06o}\0 ");
    header[148..156].copy_from_slice(sum_text.as_bytes());
    header
}

fn build_tar(entries: &[(&str, &[u8], u32)]) -> Vec<u8> {
    let mut archive = Vec::new();
    for (name, data, mode) in entries {
        archive.extend_from_slice(&tar_header(name, data.len(), *mode, b'0'));
        archive.extend_from_slice(data);
        let pad = (512 - (data.len() % 512)) % 512;
        archive.extend(std::iter::repeat(0u8).take(pad));
    }
    archive.extend(std::iter::repeat(0u8).take(1024));
    archive
}

fn manifest_text(name: &str, version: &str, depends: &[&str], files: &[&str]) -> String {
    format!(
        "# AngelOS package manifest\nname={name}\nversion={version}\ndepends={}\nfiles={}\n",
        depends.join(","),
        files.join(",")
    )
}

#[derive(Clone)]
struct Published {
    name: String,
    version: String,
    sha256: String,
    size: u64,
}

fn publish(
    volume: &mut FakeVolume,
    name: &str,
    version: &str,
    depends: &[&str],
    files: &[(&str, &[u8])],
) -> Published {
    let names: Vec<&str> = files.iter().map(|(file, _)| *file).collect();
    let manifest = manifest_text(name, version, depends, &names);
    let mut entries: Vec<(&str, &[u8], u32)> = vec![(MANIFEST_NAME, manifest.as_bytes(), 0o644)];
    for (file, data) in files {
        entries.push((file, data, 0o755));
    }
    let archive = build_tar(&entries);
    let digest = sha256_hex(&archive);
    let archive_path = format!("{}/{}-{}.tar", PACKAGE_ROOT, name, version);
    volume.preload(&archive_path, &archive);
    let sidecar = format!("{digest}  {name}-{version}.tar\n");
    volume.preload(&format!("{archive_path}.sha256"), sidecar.as_bytes());
    Published {
        name: name.to_string(),
        version: version.to_string(),
        sha256: digest,
        size: archive.len() as u64,
    }
}

fn write_index(volume: &mut FakeVolume, entries: &[Published]) {
    let mut text = String::from("# test index\n\n");
    for entry in entries {
        text.push_str(&format!(
            "{} {} {} {}\n",
            entry.name, entry.version, entry.sha256, entry.size
        ));
    }
    volume.preload(INDEX_PATH, text.as_bytes());
}

fn find_archive_path(name: &str, version: &str) -> String {
    format!("{}/{}-{}.tar", PACKAGE_ROOT, name, version)
}

#[test]
fn index_parser_skips_comments_and_blank_lines() {
    let text = format!(
        "# package index\n\n   \nhello 1.0.0 {ZERO_HASH} 3584\n# another comment\n  id\t2.0.0\t{ZERO_HASH}\t4096  \n\n"
    );
    let entries = parse_index(&text).expect("valid index");
    assert_eq!(entries.len(), 2);
    assert_eq!(entries[0].name, "hello");
    assert_eq!(entries[0].version, "1.0.0");
    assert_eq!(entries[0].sha256, ZERO_HASH);
    assert_eq!(entries[0].size, 3584);
    assert_eq!(entries[1].name, "id");
    assert_eq!(entries[1].version, "2.0.0");
    assert_eq!(entries[1].size, 4096);
}

#[test]
fn index_parser_rejects_bad_lines() {
    let cases = [
        ("hello 1.0.0\n", "expected four fields"),
        ("hello 1.0.0 deadbeef 10\n", "sha256"),
        ("hello 1.0.0 DEADBEEF 10\n", "sha256"),
        ("hello 1.0.0 deadbeef 12\n", "sha256"),
        ("hello 1.0.0 deadbeef10 -1\n", "sha256"),
        ("hello 1.0.0 deadbeef10 12 extra\n", "expected four fields"),
        ("Hello 1.0.0 aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa 1\n", "invalid package name"),
        ("../evil 1.0.0 aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa 1\n", "invalid package name"),
        ("hello 1.0.0 aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa notanumber\n", "size"),
    ];
    for (text, expected) in cases {
        let error = parse_index(text).expect_err(text);
        assert!(
            error.contains(expected),
            "error for {text:?} was {error:?}, expected {expected:?}"
        );
    }
    let valid = format!("hello 1.0.0 {ZERO_HASH} 10\n");
    let duplicate = format!("{valid}{valid}");
    assert!(parse_index(&duplicate).unwrap_err().contains("duplicate"));
}

#[test]
fn manifest_parser_accepts_dependencies_and_files() {
    let text = "# comment\nname=app\nversion=2.1.0\ndepends=lib,base\nfiles=app,bin/helper\n\n";
    let manifest = parse_manifest(text).expect("valid manifest");
    assert_eq!(manifest.name, "app");
    assert_eq!(manifest.version, "2.1.0");
    assert_eq!(manifest.depends, vec!["lib", "base"]);
    assert_eq!(manifest.files, vec!["app", "bin/helper"]);

    let minimal = parse_manifest("name=hello\nversion=1.0.0\nfiles=hello\n").unwrap();
    assert!(minimal.depends.is_empty());
    assert_eq!(minimal.files, vec!["hello"]);
}

#[test]
fn manifest_parser_rejects_bad_fields() {
    let cases = [
        ("no equals sign\n", "key=value"),
        ("name=hello\nversion=1.0.0\n", "missing field 'files'"),
        ("version=1.0.0\nfiles=hello\n", "missing field 'name'"),
        ("name=hello\nfiles=hello\n", "missing field 'version'"),
        ("name=hello\nversion=1.0.0\nfiles=\n", "at least one file"),
        ("name=hello\nversion=1.0.0\nfiles=../evil\n", "invalid file path"),
        ("name=hello\nversion=1.0.0\nfiles=/etc/passwd\n", "invalid file path"),
        ("name=hello\nversion=1.0.0\nfiles=manifest\n", "manifest itself"),
        ("name=hello\nversion=1.0.0\nfiles=hello\ncolor=red\n", "unknown field"),
        ("name=hello\nversion=1.0.0\ndepends=hello\nfiles=hello\n", "depends on itself"),
        ("name=hello\nname=other\nversion=1.0.0\nfiles=hello\n", "duplicate field"),
    ];
    for (text, expected) in cases {
        let error = parse_manifest(text).expect_err(text);
        assert!(
            error.contains(expected),
            "error for {text:?} was {error:?}, expected {expected:?}"
        );
    }
}

#[test]
fn sha256_matches_standard_vectors_and_a_real_archive() {
    assert_eq!(
        sha256_hex(b""),
        "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
    );
    assert_eq!(
        sha256_hex(b"abc"),
        "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
    );
    let manifest = manifest_text("hello", "1.0.0", &[], &["hello"]);
    let archive = build_tar(&[
        (MANIFEST_NAME, manifest.as_bytes(), 0o644),
        ("hello", b"hello package program", 0o755),
    ]);
    assert_eq!(
        sha256_hex(&archive),
        "c8591e5e6780c5e6fd46e71be9ed57da04c1eaae6d13dea90333e59cdbcbddda"
    );
    assert_eq!(parse_sha256_file(&format!("{}  hello-1.0.0.tar\n", sha256_hex(&archive))).unwrap(), sha256_hex(&archive));
    assert!(parse_sha256_file("not-a-digest").is_err());
}

#[test]
fn sha256_streaming_matches_standard_vectors() {
    let vectors: &[(&[u8], &str)] = &[
        (b"", "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"),
        (b"abc", "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"),
    ];
    for (data, expected) in vectors {
        let mut state = Sha256::new();
        for byte in *data {
            state.update(&[*byte]);
        }
        let digest = state.finish();
        let actual: String = digest.iter().map(|byte| format!("{byte:02x}")).collect();
        assert_eq!(&actual, expected);
    }
    let payload = vec![0x5au8; 8193];
    let mut state = Sha256::new();
    for chunk in payload.chunks(4096) {
        state.update(chunk);
    }
    let actual: String = state.finish().iter().map(|byte| format!("{byte:02x}")).collect();
    assert_eq!(actual, sha256_hex(&payload));
}

#[test]
fn tar_parser_accepts_files_and_rejects_unsafe_or_corrupt_input() {
    let archive = build_tar(&[
        (MANIFEST_NAME, b"name=hello\nversion=1.0.0\nfiles=hello\n", 0o644),
        ("hello", b"\x7fELF-data", 0o755),
    ]);
    let entries = parse_tar(&archive).expect("valid tar");
    assert_eq!(entries.len(), 2);
    assert_eq!(entries[0].path, "manifest");
    assert_eq!(entries[1].path, "hello");
    assert_eq!(entries[1].mode, 0o755);
    assert_eq!(entries[1].data, b"\x7fELF-data");

    let mut bad_checksum = archive.clone();
    bad_checksum[150] ^= 0x01;
    assert!(parse_tar(&bad_checksum).unwrap_err().contains("checksum"));

    let traversal = build_tar(&[("../evil", b"x", 0o644)]);
    assert!(parse_tar(&traversal).unwrap_err().contains("unsafe path"));

    let absolute = build_tar(&[("/etc/passwd", b"x", 0o644)]);
    assert!(parse_tar(&absolute).unwrap_err().contains("unsafe path"));

    let mut symlink = archive.clone();
    symlink[156] = b'2';
    let sum: u32 = symlink[..512]
        .iter()
        .enumerate()
        .map(|(index, byte)| if (148..156).contains(&index) { b' ' as u32 } else { *byte as u32 })
        .sum();
    let sum_text = format!("{sum:06o}\0 ");
    symlink[148..156].copy_from_slice(sum_text.as_bytes());
    assert!(parse_tar(&symlink).unwrap_err().contains("unsupported type"));

    let truncated = &archive[..archive.len() - 1024];
    assert!(parse_tar(truncated).unwrap_err().contains("end-of-archive"));
}

#[test]
fn versions_compare_numerically_and_newest_is_selected() {
    assert_eq!(compare_versions("1.0.0", "1.0.0"), Ordering::Equal);
    assert_eq!(compare_versions("1.0.0", "1.0"), Ordering::Equal);
    assert_eq!(compare_versions("1.0.0", "2.0.0"), Ordering::Less);
    assert_eq!(compare_versions("1.10.0", "1.2.0"), Ordering::Greater);
    assert_eq!(compare_versions("0.9.9", "1.0.0"), Ordering::Less);
    assert_eq!(compare_versions("1.0.0", "1.0.0-rc1"), Ordering::Less);

    let mut volume = FakeVolume::new();
    let old = publish(&mut volume, "hello", "1.2.0", &[], &[("hello", b"old")]);
    let new = publish(&mut volume, "hello", "1.10.0", &[], &[("hello", b"new")]);
    write_index(&mut volume, &[old, new.clone()]);
    let installed = install(&mut volume, "hello", None, true).expect("install newest");
    assert_eq!(installed.version, "1.10.0");
    assert_eq!(
        volume.read("/usr/pkgs/hello/1.10.0/hello").unwrap(),
        b"new"
    );
}

#[test]
fn large_archive_is_installed_without_whole_archive_reads() {
    let mut volume = FakeVolume::new();
    volume.max_file_bytes = 2 * 1024 * 1024;
    let program = vec![0x5au8; 1024 * 1024 + 17];
    let entry = publish(&mut volume, "large", "1.0.0", &[], &[("large", &program)]);
    write_index(&mut volume, &[entry]);
    volume.deny_archive_read = true;
    let installed = install(&mut volume, "large", None, true).expect("install large archive");
    assert_eq!(installed.files, vec!["large"]);
    assert_eq!(volume.read("/usr/pkgs/large/1.0.0/large").unwrap(), program);
}

#[test]
fn install_hello_into_fake_volume_and_find_program() {
    let mut volume = FakeVolume::new();
    let hello = publish(&mut volume, "hello", "1.0.0", &[], &[("hello", b"\x7fELFhello")]);
    write_index(&mut volume, &[hello.clone()]);

    let index = available(&mut volume).expect("index");
    assert_eq!(index.len(), 1);
    assert_eq!(index[0].name, "hello");
    assert_eq!(index[0].sha256, hello.sha256);

    let installed = install(&mut volume, "hello", None, true).expect("install");
    assert_eq!(installed.name, "hello");
    assert_eq!(installed.version, "1.0.0");
    assert_eq!(installed.files, vec!["hello"]);

    let list = installed_packages(&mut volume).expect("installed list");
    assert_eq!(list.len(), 1);
    assert_eq!(list[0].name, "hello");
    assert_eq!(list[0].version, "1.0.0");
    assert_eq!(
        volume.read("/usr/pkgs/hello/1.0.0/hello").unwrap(),
        b"\x7fELFhello"
    );
    assert!(volume
        .read("/usr/pkgs/hello/1.0.0/manifest")
        .unwrap()
        .starts_with(b"# AngelOS package manifest"));
    assert!(volume
        .read("/system/packages/hello/1.0.0/manifest")
        .unwrap()
        .starts_with(b"# AngelOS package manifest"));

    assert_eq!(SEARCH_PATH, &[INSTALL_ROOT]);
    let hit = find_program(&mut volume, "hello")
        .expect("search")
        .expect("installed program");
    assert_eq!(hit.path, "/usr/pkgs/hello/1.0.0/hello");
    assert_eq!(hit.package, "hello");
    assert_eq!(hit.version, "1.0.0");
    assert!(find_program(&mut volume, "missing").unwrap().is_none());

    let report = info(&mut volume, "hello").expect("info");
    assert_eq!(report.index.len(), 1);
    assert_eq!(report.installed.len(), 1);

    let again = install(&mut volume, "hello", None, true).expect_err("already installed");
    assert!(again.contains("already installed"));
}

#[test]
fn install_refuses_missing_index_entry_and_missing_index() {
    let mut volume = FakeVolume::new();
    let hello = publish(&mut volume, "hello", "1.0.0", &[], &[("hello", b"data")]);
    let error = install(&mut volume, "hello", None, true).expect_err("no index yet");
    assert!(error.contains("no package index"));
    write_index(&mut volume, &[hello]);
    let error = install(&mut volume, "ghost", None, true).expect_err("no entry");
    assert!(error.contains("not in the index"));
    let error = install(&mut volume, "hello", Some("9.9.9"), true).expect_err("no version");
    assert!(error.contains("is not in the index"));
    assert!(installed_packages(&mut volume).unwrap().is_empty());
    assert!(volume.staged_entries().is_empty());
}

#[test]
fn install_refuses_wrong_sha256_and_size_mismatch() {
    let mut volume = FakeVolume::new();
    let hello = publish(&mut volume, "hello", "1.0.0", &[], &[("hello", b"data")]);
    write_index(&mut volume, &[hello.clone()]);
    let path = find_archive_path("hello", "1.0.0");
    let mut archive = volume.read(&path).unwrap();
    let last = archive.len() / 2;
    archive[last] ^= 0x01;
    volume.preload(&path, &archive);
    let error = install(&mut volume, "hello", None, true).expect_err("wrong hash");
    assert!(error.contains("sha256 mismatch"), "error was {error}");
    assert!(error.contains("refusing to install"), "error was {error}");
    assert!(installed_packages(&mut volume).unwrap().is_empty());
    assert!(!volume.exists("/usr/pkgs/hello"));
    assert!(volume.staged_entries().is_empty());

    let mut volume = FakeVolume::new();
    let hello = publish(&mut volume, "hello", "1.0.0", &[], &[("hello", b"data")]);
    let archive = volume.read(&find_archive_path("hello", "1.0.0")).unwrap();
    volume.preload(&find_archive_path("hello", "1.0.0"), &archive[..archive.len() - 1]);
    let mut entry = hello.clone();
    entry.size = archive.len() as u64;
    write_index(&mut volume, &[entry]);
    let error = install(&mut volume, "hello", None, true).expect_err("size mismatch");
    assert!(error.contains("size mismatch"), "error was {error}");
    assert!(!volume.exists("/usr/pkgs/hello"));

    let mut volume = FakeVolume::new();
    let hello = publish(&mut volume, "hello", "1.0.0", &[], &[("hello", b"data")]);
    let sidecar = format!("{}/{}-1.0.0.tar.sha256", PACKAGE_ROOT, "hello");
    volume.preload(&sidecar, format!("{ZERO_HASH}  hello-1.0.0.tar\n").as_bytes());
    write_index(&mut volume, &[hello]);
    let error = install(&mut volume, "hello", None, true).expect_err("sidecar mismatch");
    assert!(error.contains("does not match the index entry"), "error was {error}");
    assert!(installed_packages(&mut volume).unwrap().is_empty());
}

#[test]
fn atomic_failure_in_middle_of_unpacking_leaves_nothing() {
    let mut volume = FakeVolume::new();
    let base = publish(&mut volume, "base", "1.0.0", &[], &[("base", b"\x7fELFbase")]);
    write_index(&mut volume, &[base]);
    install(&mut volume, "base", None, true).expect("install base");
    let base_file = volume.read("/usr/pkgs/base/1.0.0/base").unwrap();

    let hello = publish(
        &mut volume,
        "hello",
        "1.0.0",
        &[],
        &[("hello", b"\x7fELFhello"), ("helper", b"helper")],
    );
    write_index(&mut volume, &[hello]);
    volume.fail_write_at = Some(volume.write_count + 2);
    let error = install(&mut volume, "hello", None, true).expect_err("write fails mid-unpack");
    assert!(error.contains("while unpacking"), "error was {error}");
    assert!(error.contains("nothing was installed"), "error was {error}");
    assert!(volume.staged_entries().is_empty(), "{:?}", volume.staged_entries());
    assert!(!volume.exists("/usr/pkgs/hello"));
    assert!(!volume.exists("/usr/pkgs/.staging-hello-1.0.0"));
    assert!(!volume.exists("/system/packages/hello"));
    let installed = installed_packages(&mut volume).unwrap();
    assert_eq!(installed.len(), 1);
    assert_eq!(installed[0].name, "base");
    assert_eq!(volume.read("/usr/pkgs/base/1.0.0/base").unwrap(), base_file);
}

#[test]
fn remove_refuses_with_dependents_and_succeeds_without_them() {
    let mut volume = FakeVolume::new();
    let lib = publish(&mut volume, "lib", "1.0.0", &[], &[("lib", b"lib")]);
    let app = publish(&mut volume, "app", "1.0.0", &["lib"], &[("app", b"app")]);
    write_index(&mut volume, &[lib.clone(), app.clone()]);

    let missing_dep = install(&mut volume, "app", None, true).expect_err("dependency missing");
    assert!(missing_dep.contains("depends on 'lib'"), "error was {missing_dep}");
    assert!(!volume.exists("/usr/pkgs/app"));

    install(&mut volume, "lib", None, true).expect("install lib");
    install(&mut volume, "app", None, true).expect("install app");

    let refused = remove(&mut volume, "lib", true).expect_err("app still depends on lib");
    assert!(refused.contains("cannot remove 'lib'"), "error was {refused}");
    assert!(refused.contains("'app' 1.0.0 depends on it"), "error was {refused}");
    assert!(volume.exists("/usr/pkgs/lib/1.0.0/lib"));
    assert_eq!(installed_packages(&mut volume).unwrap().len(), 2);

    let removed_app = remove(&mut volume, "app", true).expect("remove app");
    assert_eq!(removed_app.len(), 1);
    assert!(!volume.exists("/usr/pkgs/app"));
    assert!(!volume.exists("/system/packages/app"));
    let removed_lib = remove(&mut volume, "lib", true).expect("remove lib");
    assert_eq!(removed_lib.len(), 1);
    assert!(!volume.exists("/usr/pkgs/lib"));
    assert!(!volume.exists("/system/packages/lib"));
    assert!(installed_packages(&mut volume).unwrap().is_empty());
    let again = remove(&mut volume, "lib", true).expect_err("already removed");
    assert!(again.contains("not installed"));
}

#[test]
fn two_installed_versions_select_the_newest_program() {
    let mut volume = FakeVolume::new();
    let one = publish(&mut volume, "hello", "1.0.0", &[], &[("hello", b"one")]);
    let two = publish(&mut volume, "hello", "2.0.0", &[], &[("hello", b"two")]);
    write_index(&mut volume, &[one, two]);

    install(&mut volume, "hello", Some("1.0.0"), true).expect("install 1.0.0");
    let hit = find_program(&mut volume, "hello").unwrap().expect("1.0.0 program");
    assert_eq!(hit.path, "/usr/pkgs/hello/1.0.0/hello");

    install(&mut volume, "hello", Some("2.0.0"), true).expect("install 2.0.0");
    let list = installed_packages(&mut volume).unwrap();
    assert_eq!(list.len(), 2);
    assert_eq!(list[0].version, "1.0.0");
    assert_eq!(list[1].version, "2.0.0");
    let hit = find_program(&mut volume, "hello").unwrap().expect("2.0.0 program");
    assert_eq!(hit.path, "/usr/pkgs/hello/2.0.0/hello");
    assert_eq!(hit.version, "2.0.0");
    assert_eq!(volume.read(&hit.path).unwrap(), b"two");

    let removed = remove(&mut volume, "hello", true).expect("remove all versions");
    assert_eq!(removed.len(), 2);
    assert!(installed_packages(&mut volume).unwrap().is_empty());
    assert!(find_program(&mut volume, "hello").unwrap().is_none());
}

#[test]
fn root_check_refuses_non_root_before_any_change() {
    let install_error = authorize(false, "install").expect_err("non-root install");
    assert!(install_error.contains("requires root"), "error was {install_error}");
    assert!(install_error.contains("pkg install"), "error was {install_error}");
    let remove_error = authorize(false, "remove").expect_err("non-root remove");
    assert!(remove_error.contains("requires root"), "error was {remove_error}");
    assert!(authorize(true, "install").is_ok());
    assert!(authorize(true, "remove").is_ok());

    let mut volume = FakeVolume::new();
    let hello = publish(&mut volume, "hello", "1.0.0", &[], &[("hello", b"data")]);
    write_index(&mut volume, &[hello]);
    let error = install(&mut volume, "hello", None, false).expect_err("non-root install");
    assert!(error.contains("requires root"), "error was {error}");
    assert!(installed_packages(&mut volume).unwrap().is_empty());
    assert!(!volume.exists("/usr/pkgs/hello"));

    install(&mut volume, "hello", None, true).expect("root install");
    let error = remove(&mut volume, "hello", false).expect_err("non-root remove");
    assert!(error.contains("requires root"), "error was {error}");
    assert!(volume.exists("/usr/pkgs/hello/1.0.0/hello"));
}

#[test]
fn build_artifacts_support_the_full_workflow() {
    let Ok(directory) = std::env::var("ANGEL_PACKAGE_DIR") else {
        return;
    };
    let directory = Path::new(&directory);
    let mut volume = FakeVolume::new();
    for entry in std::fs::read_dir(directory).expect("build/packages directory") {
        let entry = entry.expect("directory entry");
        if !entry.path().is_file() {
            continue;
        }
        let name = entry.file_name().to_string_lossy().to_string();
        let target = format!("{}/{}", PACKAGE_ROOT, name);
        volume.preload(&target, &std::fs::read(entry.path()).expect("read artifact"));
    }
    let entries = available(&mut volume).expect("built index");
    let names: Vec<&str> = entries.iter().map(|entry| entry.name.as_str()).collect();
    assert!(names.contains(&"hello"));
    assert!(names.contains(&"id"));
    assert!(names.contains(&"broken"));
    for entry in &entries {
        assert!(entry.size <= 4096, "{} archive over VFS limit", entry.name);
        let archive = volume
            .read(&format!("{}/{}-{}.tar", PACKAGE_ROOT, entry.name, entry.version))
            .expect("archive");
        assert!(archive.len() <= 4096);
    }

    let installed = install(&mut volume, "hello", None, true).expect("install hello");
    assert_eq!(installed.name, "hello");
    let hit = find_program(&mut volume, "hello")
        .expect("search hello")
        .expect("installed hello");
    assert_eq!(hit.path, "/usr/pkgs/hello/1.0.0/hello");
    let program = volume.read(&hit.path).unwrap();
    assert!(program.len() <= 4096);
    assert_eq!(&program[..4], b"\x7fELF");
    remove(&mut volume, "hello", true).expect("remove hello");
    assert!(find_program(&mut volume, "hello").unwrap().is_none());

    install(&mut volume, "id", None, true).expect("install id");
    assert!(find_program(&mut volume, "id").unwrap().is_some());
    remove(&mut volume, "id", true).expect("remove id");

    let error = install(&mut volume, "broken", None, true).expect_err("broken package refused");
    assert!(error.contains("sha256 mismatch"), "error was {error}");
    assert!(installed_packages(&mut volume).unwrap().is_empty());
    assert!(!volume.exists("/usr/pkgs/broken"));
}

#[test]
fn install_refuses_manifest_and_archive_content_mismatch() {
    let mut volume = FakeVolume::new();
    let manifest = manifest_text("other", "1.0.0", &[], &["hello"]);
    let archive = build_tar(&[
        (MANIFEST_NAME, manifest.as_bytes(), 0o644),
        ("hello", b"data", 0o755),
    ]);
    let digest = sha256_hex(&archive);
    let path = find_archive_path("hello", "1.0.0");
    volume.preload(&path, &archive);
    volume.preload(&format!("{path}.sha256"), format!("{digest}  hello-1.0.0.tar\n").as_bytes());
    write_index(
        &mut volume,
        &[Published {
            name: "hello".to_string(),
            version: "1.0.0".to_string(),
            sha256: digest,
            size: archive.len() as u64,
        }],
    );
    let error = install(&mut volume, "hello", None, true).expect_err("manifest name differs");
    assert!(error.contains("manifest"), "error was {error}");
    assert!(error.contains("refusing to install"), "error was {error}");
    assert!(!volume.exists("/usr/pkgs/hello"));

    let mut volume = FakeVolume::new();
    let manifest = manifest_text("hello", "1.0.0", &[], &["hello"]);
    let extra = build_tar(&[
        (MANIFEST_NAME, manifest.as_bytes(), 0o644),
        ("hello", b"data", 0o755),
        ("extra", b"not listed", 0o755),
    ]);
    let digest = sha256_hex(&extra);
    let path = find_archive_path("hello", "1.0.0");
    volume.preload(&path, &extra);
    volume.preload(&format!("{path}.sha256"), format!("{digest}  hello-1.0.0.tar\n").as_bytes());
    write_index(
        &mut volume,
        &[Published {
            name: "hello".to_string(),
            version: "1.0.0".to_string(),
            sha256: digest,
            size: extra.len() as u64,
        }],
    );
    let error = install(&mut volume, "hello", None, true).expect_err("unlisted file");
    assert!(error.contains("manifest does not list"), "error was {error}");
    assert!(!volume.exists("/usr/pkgs/hello"));
}
