//! Host-side tests for mirror downloads in `kernel/src/pkg_net.rs`.
//!
//! The tests use the same in-memory volume as `tests/packages.rs` and a fake
//! fetcher that returns recorded HTTP responses. No network is needed.

#![allow(dead_code)]

extern crate alloc;

#[path = "../kernel/src/pkg.rs"]
mod pkg;
#[path = "../kernel/src/pkg_sig.rs"]
mod pkg_sig;
#[path = "../kernel/src/pkg_net.rs"]
mod pkg_net;

use std::collections::{BTreeMap, BTreeSet};

use pkg::{sha256_hex, Volume, VolumeEntry, INDEX_PATH, MANIFEST_NAME, PACKAGE_ROOT};

const ZERO_HASH: &str = "0000000000000000000000000000000000000000000000000000000000000000";

struct FakeVolume {
    dirs: BTreeSet<String>,
    files: BTreeMap<String, Vec<u8>>,
    max_file_bytes: usize,
    write_count: usize,
    fail_write_at: Option<usize>,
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
        self.files
            .get(path)
            .cloned()
            .ok_or_else(|| format!("file does not exist: {path}"))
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


// ---------------------------------------------------------------------------
// Mirror downloads, checks and signatures.
// ---------------------------------------------------------------------------

const TEST_PUBLIC_KEY: &str = "untrusted comment: minisign public key 5374C69BEA489213\nRWQTkkjqm8Z0UxdGYa3YFVh8KT4cwlRwuBYxoWQOGUqxtU6wyXmUrFJ4\n";
const TEST_INDEX: &str = "# signed test index\nhello 1.0.0 0000000000000000000000000000000000000000000000000000000000000000 0\n";
const TEST_INDEX_SIGNATURE: &str = "untrusted comment: signature from minisign secret key\nRUQTkkjqm8Z0U8vMp9eDQemZKs1n5xImcRvmuCtUubjl1T8w2YsX+RSYYVk1eLNnZaqkKT/6+HPbKISwXAGQ5ejgZ41QSEdgjAE=\ntrusted comment: signed test index\nDG/+g+usqtU1c38zBkZX1xMd8f5Yr47u+zZSCxCm+0V+w7L6AMt3CzaYOiNCRn4EAc6yjub4jvPLNp9LgcSeCA==\n";

fn test_key() -> pkg_sig::PublicKey {
    pkg_sig::parse_public_key(TEST_PUBLIC_KEY).expect("test public key")
}

fn test_mirror() -> pkg_net::Mirror {
    pkg_net::Mirror::from_url("http://10.0.2.2:8000/repo/").expect("test mirror")
}

fn http_ok(body: &[u8]) -> Vec<u8> {
    let mut response = format!(
        "HTTP/1.0 200 OK\r\nContent-Length: {}\r\n\r\n",
        body.len()
    )
    .into_bytes();
    response.extend_from_slice(body);
    response
}

fn http_404() -> Vec<u8> {
    b"HTTP/1.0 404 Not Found\r\nContent-Length: 0\r\n\r\n".to_vec()
}

struct FakeFetcher {
    responses: std::collections::VecDeque<Result<Vec<u8>, pkg_net::FetchError>>,
    calls: Vec<String>,
    now: u64,
}

impl FakeFetcher {
    fn new(responses: Vec<Result<Vec<u8>, pkg_net::FetchError>>) -> Self {
        FakeFetcher {
            responses: responses.into(),
            calls: Vec::new(),
            now: 0,
        }
    }
}

impl pkg_net::Fetcher for FakeFetcher {
    fn fetch(
        &mut self,
        url: &pkg_net::Url,
        _max_bytes: usize,
        timeout_ms: u64,
    ) -> Result<Vec<u8>, pkg_net::FetchError> {
        assert_eq!(timeout_ms, pkg_net::ATTEMPT_TIMEOUT_MS);
        self.calls.push(url.text());
        self.now += 7;
        self.responses
            .pop_front()
            .unwrap_or_else(|| panic!("unexpected fetch for {}", url.text()))
    }

    fn now_ms(&mut self) -> u64 {
        self.now
    }
}

struct FakePrompter {
    answer: bool,
    prompts: usize,
}

impl FakePrompter {
    fn new(answer: bool) -> Self {
        FakePrompter {
            answer,
            prompts: 0,
        }
    }
}

impl pkg_net::Prompter for FakePrompter {
    fn confirm_unsigned_index(&mut self, _mirror: &pkg_net::Mirror, _key_id: &str) -> bool {
        self.prompts += 1;
        self.answer
    }
}

fn package_archive(name: &str, version: &str, files: &[(&str, &[u8])]) -> (Vec<u8>, String) {
    let names: Vec<&str> = files.iter().map(|(file, _)| *file).collect();
    let manifest = manifest_text(name, version, &[], &names);
    let mut entries: Vec<(&str, &[u8], u32)> = vec![(MANIFEST_NAME, manifest.as_bytes(), 0o644)];
    for (file, data) in files {
        entries.push((file, data, 0o755));
    }
    let archive = build_tar(&entries);
    let digest = sha256_hex(&archive);
    (archive, digest)
}

#[test]
fn mirror_config_accepts_trailing_slash_and_comment() {
    let mirror = pkg_net::parse_config(
        "# local mirror\nmirror=http://10.0.2.2:8000/repo/   # trailing slash and comment\n",
    )
    .expect("valid config")
    .expect("mirror present");
    assert_eq!(mirror.host, "10.0.2.2");
    assert_eq!(mirror.port, 8000);
    assert_eq!(mirror.base_path, "/repo");
    assert_eq!(
        mirror.index_url().text(),
        "http://10.0.2.2:8000/repo/index"
    );
    assert_eq!(
        mirror.package_url("hello", "1.0.0").text(),
        "http://10.0.2.2:8000/repo/hello-1.0.0.tar"
    );

    let bare = pkg_net::parse_config("http://mirror.local/\n")
        .expect("bare URL")
        .expect("mirror present");
    assert_eq!(bare.base_path, "");
    assert_eq!(bare.index_url().text(), "http://mirror.local/index");

    let error = pkg_net::parse_config("mirror=http://a/\nmirror=http://b/\n").unwrap_err();
    assert!(error.contains("more than one mirror"), "error was {error}");
}

#[test]
fn index_download_uses_recorded_response_and_marks_unsigned() {
    let mut volume = FakeVolume::new();
    let mut fetcher = FakeFetcher::new(vec![
        Ok(http_ok(TEST_INDEX.as_bytes())),
        Ok(http_404()),
    ]);
    let mut prompter = FakePrompter::new(true);
    let outcome = pkg_net::update(
        &mut volume,
        &mut fetcher,
        &test_mirror(),
        &test_key(),
        &mut prompter,
    )
    .expect("unsigned index accepted");
    assert_eq!(outcome.entries, 1);
    assert!(!outcome.index_signed);
    assert!(outcome.warning.as_deref().unwrap().contains("UNSIGNED"));
    assert_eq!(prompter.prompts, 1);
    assert_eq!(volume.read(INDEX_PATH).unwrap(), TEST_INDEX.as_bytes());
    assert!(outcome.transfer.summary().contains("bytes in"));
    assert!(outcome.transfer.summary().contains("/s"));
}

#[test]
fn signed_index_is_verified() {
    let mut volume = FakeVolume::new();
    let mut fetcher = FakeFetcher::new(vec![
        Ok(http_ok(TEST_INDEX.as_bytes())),
        Ok(http_ok(TEST_INDEX_SIGNATURE.as_bytes())),
    ]);
    let mut prompter = FakePrompter::new(false);
    let outcome = pkg_net::update(
        &mut volume,
        &mut fetcher,
        &test_mirror(),
        &test_key(),
        &mut prompter,
    )
    .expect("signed index accepted");
    assert!(outcome.index_signed);
    assert!(outcome.warning.is_none());
    assert_eq!(prompter.prompts, 0);
    assert_eq!(volume.read(INDEX_PATH).unwrap(), TEST_INDEX.as_bytes());
}

#[test]
fn bad_index_signature_is_refused() {
    let mut volume = FakeVolume::new();
    let changed = format!("{}# changed after signing\n", TEST_INDEX);
    let mut fetcher = FakeFetcher::new(vec![
        Ok(http_ok(changed.as_bytes())),
        Ok(http_ok(TEST_INDEX_SIGNATURE.as_bytes())),
    ]);
    let mut prompter = FakePrompter::new(true);
    let error = pkg_net::update(
        &mut volume,
        &mut fetcher,
        &test_mirror(),
        &test_key(),
        &mut prompter,
    )
    .expect_err("changed index must fail");
    assert!(error.text().contains("index signature"), "error was {}", error.text());
    assert!(!volume.exists(INDEX_PATH));
    assert_eq!(prompter.prompts, 0);
}

#[test]
fn unsigned_index_needs_yes() {
    let mut volume = FakeVolume::new();
    let mut fetcher = FakeFetcher::new(vec![
        Ok(http_ok(TEST_INDEX.as_bytes())),
        Ok(http_404()),
    ]);
    let mut prompter = FakePrompter::new(false);
    let error = pkg_net::update(
        &mut volume,
        &mut fetcher,
        &test_mirror(),
        &test_key(),
        &mut prompter,
    )
    .expect_err("unsigned index without yes must fail");
    assert!(error.text().contains("not signed"), "error was {}", error.text());
    assert!(error.text().contains("yes"), "error was {}", error.text());
    assert!(!volume.exists(INDEX_PATH));
    assert_eq!(prompter.prompts, 1);
}

#[test]
fn truncated_index_body_is_retried_and_reported() {
    let truncated = b"HTTP/1.0 200 OK\r\nContent-Length: 100\r\n\r\nshort".to_vec();
    let mut volume = FakeVolume::new();
    let mut fetcher = FakeFetcher::new(vec![
        Ok(truncated.clone()),
        Ok(truncated.clone()),
        Ok(truncated),
    ]);
    let mut prompter = FakePrompter::new(true);
    let error = pkg_net::update(
        &mut volume,
        &mut fetcher,
        &test_mirror(),
        &test_key(),
        &mut prompter,
    )
    .expect_err("truncated index must fail");
    assert!(error.text().contains("truncated"), "error was {}", error.text());
    assert_eq!(fetcher.calls.len(), 3);
    assert!(!volume.exists(INDEX_PATH));
}

#[test]
fn stall_is_retried_twice_then_succeeds() {
    let mut volume = FakeVolume::new();
    let mut fetcher = FakeFetcher::new(vec![
        Err(pkg_net::FetchError::Stall),
        Err(pkg_net::FetchError::Stall),
        Ok(http_ok(TEST_INDEX.as_bytes())),
        Ok(http_404()),
    ]);
    let mut prompter = FakePrompter::new(true);
    let outcome = pkg_net::update(
        &mut volume,
        &mut fetcher,
        &test_mirror(),
        &test_key(),
        &mut prompter,
    )
    .expect("third attempt succeeds");
    assert_eq!(outcome.entries, 1);
    assert_eq!(fetcher.calls.len(), 4);
}

#[test]
fn stall_gives_up_after_two_retries() {
    let mut volume = FakeVolume::new();
    let mut fetcher = FakeFetcher::new(vec![
        Err(pkg_net::FetchError::Stall),
        Err(pkg_net::FetchError::Stall),
        Err(pkg_net::FetchError::Stall),
    ]);
    let mut prompter = FakePrompter::new(true);
    let error = pkg_net::update(
        &mut volume,
        &mut fetcher,
        &test_mirror(),
        &test_key(),
        &mut prompter,
    )
    .expect_err("stall must give up");
    assert!(error.text().contains("stalled"), "error was {}", error.text());
    assert!(error.text().contains("3 attempts"), "error was {}", error.text());
    assert_eq!(fetcher.calls.len(), 3);
}

#[test]
fn wrong_size_is_refused_before_writing() {
    let (archive, digest) = package_archive("hello", "1.0.0", &[("hello", b"data")]);
    let index = format!("hello 1.0.0 {} {}\n", digest, archive.len() + 1);
    let mut volume = FakeVolume::new();
    let mut fetcher = FakeFetcher::new(vec![
        Ok(http_ok(index.as_bytes())),
        Ok(http_404()),
        Ok(http_ok(&archive)),
    ]);
    let mut prompter = FakePrompter::new(true);
    let error = pkg_net::install(
        &mut volume,
        &mut fetcher,
        &test_mirror(),
        &test_key(),
        &mut prompter,
        "hello",
        None,
        true,
    )
    .expect_err("wrong size must fail");
    assert!(error.text().contains("size mismatch"), "error was {}", error.text());
    assert!(!volume.exists("/system/packages/hello-1.0.0.tar"));
    assert!(!volume.exists(INDEX_PATH));
}

#[test]
fn wrong_sha256_is_refused_before_writing() {
    let (archive, _digest) = package_archive("hello", "1.0.0", &[("hello", b"data")]);
    let index = format!("hello 1.0.0 {} {}\n", ZERO_HASH, archive.len());
    let mut volume = FakeVolume::new();
    let mut fetcher = FakeFetcher::new(vec![
        Ok(http_ok(index.as_bytes())),
        Ok(http_404()),
        Ok(http_ok(&archive)),
    ]);
    let mut prompter = FakePrompter::new(true);
    let error = pkg_net::install(
        &mut volume,
        &mut fetcher,
        &test_mirror(),
        &test_key(),
        &mut prompter,
        "hello",
        None,
        true,
    )
    .expect_err("wrong sha256 must fail");
    assert!(error.text().contains("sha256 mismatch"), "error was {}", error.text());
    assert!(!volume.exists("/system/packages/hello-1.0.0.tar"));
    assert!(!volume.exists(INDEX_PATH));
}

#[test]
fn missing_package_on_mirror_reports_404() {
    let (archive, digest) = package_archive("hello", "1.0.0", &[("hello", b"data")]);
    let index = format!("hello 1.0.0 {} {}\n", digest, archive.len());
    let mut volume = FakeVolume::new();
    let mut fetcher = FakeFetcher::new(vec![
        Ok(http_ok(index.as_bytes())),
        Ok(http_404()),
        Ok(http_404()),
    ]);
    let mut prompter = FakePrompter::new(true);
    let error = pkg_net::install(
        &mut volume,
        &mut fetcher,
        &test_mirror(),
        &test_key(),
        &mut prompter,
        "hello",
        None,
        true,
    )
    .expect_err("404 must fail");
    assert!(error.text().contains("not on the mirror"), "error was {}", error.text());
    assert!(!volume.exists("/system/packages/hello-1.0.0.tar"));
}

#[test]
fn bad_package_signature_is_refused() {
    let (archive, digest) = package_archive("hello", "1.0.0", &[("hello", b"data")]);
    let index = format!("hello 1.0.0 {} {}\n", digest, archive.len());
    let mut volume = FakeVolume::new();
    let mut fetcher = FakeFetcher::new(vec![
        Ok(http_ok(index.as_bytes())),
        Ok(http_404()),
        Ok(http_ok(&archive)),
        Ok(http_ok(TEST_INDEX_SIGNATURE.as_bytes())),
    ]);
    let mut prompter = FakePrompter::new(true);
    let error = pkg_net::install(
        &mut volume,
        &mut fetcher,
        &test_mirror(),
        &test_key(),
        &mut prompter,
        "hello",
        None,
        true,
    )
    .expect_err("bad package signature must fail");
    assert!(
        error.text().contains("package signature"),
        "error was {}",
        error.text()
    );
    assert!(!volume.exists("/system/packages/hello-1.0.0.tar"));
}

#[test]
fn mirror_install_downloads_and_installs() {
    let (archive, digest) = package_archive("hello", "1.0.0", &[("hello", b"data")]);
    let index = format!("hello 1.0.0 {} {}\n", digest, archive.len());
    let mut volume = FakeVolume::new();
    let mut fetcher = FakeFetcher::new(vec![
        Ok(http_ok(index.as_bytes())),
        Ok(http_404()),
        Ok(http_ok(&archive)),
        Ok(http_404()),
    ]);
    let mut prompter = FakePrompter::new(true);
    let outcome = pkg_net::install(
        &mut volume,
        &mut fetcher,
        &test_mirror(),
        &test_key(),
        &mut prompter,
        "hello",
        None,
        true,
    )
    .expect("mirror install");
    assert!(outcome.from_mirror);
    assert!(!outcome.index_signed);
    assert!(!outcome.package_signed);
    assert!(outcome.warning.is_some());
    assert_eq!(
        outcome.transfer.bytes,
        index.len() as u64 + archive.len() as u64
    );
    assert!(volume.exists("/system/packages/hello-1.0.0.tar"));
    assert!(volume.exists("/system/packages/hello-1.0.0.tar.sha256"));
    assert!(volume.exists("/usr/pkgs/hello/1.0.0/hello"));
}

#[test]
fn local_volume_is_used_before_the_mirror() {
    let mut volume = FakeVolume::new();
    let published = publish(&mut volume, "hello", "1.0.0", &[], &[("hello", b"data")]);
    write_index(&mut volume, &[published]);
    let mut fetcher = FakeFetcher::new(vec![]);
    let mut prompter = FakePrompter::new(false);
    let outcome = pkg_net::install(
        &mut volume,
        &mut fetcher,
        &test_mirror(),
        &test_key(),
        &mut prompter,
        "hello",
        None,
        true,
    )
    .expect("local install");
    assert!(!outcome.from_mirror);
    assert_eq!(fetcher.calls.len(), 0);
    assert_eq!(prompter.prompts, 0);
    assert!(volume.exists("/usr/pkgs/hello/1.0.0/hello"));
}
