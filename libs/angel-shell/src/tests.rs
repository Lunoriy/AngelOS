//! Host tests: an in-memory filesystem with directories, and a recording
//! console. Every test drives the same `run_line` the kernel shell calls.

use super::*;
use alloc::collections::{BTreeMap, BTreeSet};
use angel_fd::Files;
use alloc::string::ToString;
use alloc::vec;

const FILE_LIMIT: usize = 4096;

fn parent_of(path: &str) -> &str {
    match path.rfind('/') {
        Some(0) | None => "/",
        Some(index) => &path[..index],
    }
}

fn name_of(path: &str) -> &str {
    path.rsplit('/').next().unwrap_or(path)
}

#[derive(Default)]
struct Memory {
    files: BTreeMap<String, Vec<u8>>,
    dirs: BTreeSet<String>,
    inodes: BTreeMap<String, u64>,
    next_inode: u64,
}

impl Memory {
    fn new() -> Self {
        let mut memory = Memory::default();
        memory.dirs.insert("/".to_string());
        memory.dirs.insert("/tmp".to_string());
        memory.next_inode = 1;
        memory
    }

    fn content(&self, path: &str) -> &[u8] {
        self.files
            .get(path)
            .map(|data| data.as_slice())
            .unwrap_or(&[])
    }

    fn has_children(&self, path: &str) -> bool {
        self.files.keys().any(|key| parent_of(key) == path)
            || self
                .dirs
                .iter()
                .any(|key| key != path && parent_of(key) == path)
    }

    fn node_kind(&self, path: &str) -> Option<bool> {
        if self.dirs.contains(path) {
            Some(true)
        } else if self.files.contains_key(path) {
            Some(false)
        } else {
            None
        }
    }
}

impl Files for Memory {
    fn stat(&mut self, path: &str) -> Result<angel_fd::Stat, Errno> {
        match self.node_kind(path) {
            Some(is_dir) => Ok(angel_fd::Stat {
                ino: *self.inodes.get(path).unwrap_or(&0),
                size: self.files.get(path).map(|data| data.len() as u64).unwrap_or(0),
                mode: if is_dir { 0o755 } else { 0o644 },
                uid: 0,
                gid: 0,
                kind: if is_dir {
                    angel_fd::KIND_DIR
                } else {
                    angel_fd::KIND_FILE
                },
            }),
            None => Err(Errno::NoEnt),
        }
    }

    fn read_at(&mut self, path: &str, offset: u64, buffer: &mut [u8]) -> Result<usize, Errno> {
        let Some(content) = self.files.get(path) else {
            return Err(match self.node_kind(path) {
                Some(true) => Errno::IsDir,
                _ => Errno::NoEnt,
            });
        };
        let start = usize::try_from(offset).unwrap_or(usize::MAX);
        if start >= content.len() {
            return Ok(0);
        }
        let count = (content.len() - start).min(buffer.len());
        buffer[..count].copy_from_slice(&content[start..start + count]);
        Ok(count)
    }

    fn write_at(&mut self, path: &str, offset: u64, data: &[u8]) -> Result<usize, Errno> {
        let start = usize::try_from(offset).unwrap_or(usize::MAX);
        if start >= FILE_LIMIT {
            return Err(Errno::NoSpc);
        }
        let Some(content) = self.files.get_mut(path) else {
            return Err(Errno::NoEnt);
        };
        let count = data.len().min(FILE_LIMIT - start);
        let end = start + count;
        if content.len() < end {
            content.resize(end, 0);
        }
        content[start..end].copy_from_slice(&data[..count]);
        Ok(count)
    }

    fn create(&mut self, path: &str) -> Result<(), Errno> {
        if self.node_kind(path).is_some() {
            return Err(Errno::Exists);
        }
        if !self.dirs.contains(parent_of(path)) {
            return Err(Errno::NoEnt);
        }
        self.files.insert(path.to_string(), Vec::new());
        let inode = self.next_inode;
        self.next_inode += 1;
        self.inodes.insert(path.to_string(), inode);
        Ok(())
    }

    fn truncate(&mut self, path: &str) -> Result<(), Errno> {
        match self.files.get_mut(path) {
            Some(content) => {
                content.clear();
                Ok(())
            }
            None => Err(Errno::NoEnt),
        }
    }
}

impl ShellFs for Memory {
    fn list(&mut self, path: &str) -> Result<Vec<Entry>, Errno> {
        if !self.dirs.contains(path) {
            return Err(Errno::NoEnt);
        }
        let mut entries = Vec::new();
        for (key, content) in &self.files {
            if parent_of(key) == path {
                entries.push(Entry {
                    name: name_of(key).to_string(),
                    size: content.len() as u64,
                    mode: 0o644,
                    uid: 0,
                    gid: 0,
                    is_dir: false,
                });
            }
        }
        for key in &self.dirs {
            if key != path && parent_of(key) == path {
                entries.push(Entry {
                    name: name_of(key).to_string(),
                    size: 0,
                    mode: 0o755,
                    uid: 0,
                    gid: 0,
                    is_dir: true,
                });
            }
        }
        entries.sort_by(|left, right| left.name.cmp(&right.name));
        Ok(entries)
    }

    fn mkdir(&mut self, path: &str) -> Result<(), Errno> {
        if self.node_kind(path).is_some() {
            return Err(Errno::Exists);
        }
        if !self.dirs.contains(parent_of(path)) {
            return Err(Errno::NoEnt);
        }
        self.dirs.insert(path.to_string());
        Ok(())
    }

    fn rmdir(&mut self, path: &str) -> Result<(), Errno> {
        if !self.dirs.contains(path) {
            return Err(if self.files.contains_key(path) {
                Errno::NotDir
            } else {
                Errno::NoEnt
            });
        }
        if path == "/" {
            return Err(Errno::Access);
        }
        if self.has_children(path) {
            return Err(Errno::Inval);
        }
        self.dirs.remove(path);
        Ok(())
    }

    fn unlink(&mut self, path: &str) -> Result<(), Errno> {
        if self.dirs.contains(path) {
            return Err(Errno::IsDir);
        }
        self.files.remove(path).map(|_| ()).ok_or(Errno::NoEnt)
    }

    fn rename(&mut self, from: &str, to: &str) -> Result<(), Errno> {
        if self.node_kind(to).is_some() {
            return Err(Errno::Exists);
        }
        let content = self.files.remove(from).ok_or(Errno::NoEnt)?;
        if !self.dirs.contains(parent_of(to)) {
            self.files.insert(from.to_string(), content);
            return Err(Errno::NoEnt);
        }
        self.files.insert(to.to_string(), content);
        Ok(())
    }
}

#[derive(Default)]
struct TestConsole {
    output: Vec<u8>,
    input: Vec<u8>,
}

impl Console for TestConsole {
    fn write(&mut self, data: &[u8]) {
        self.output.extend_from_slice(data);
    }

    fn read(&mut self, buffer: &mut [u8]) -> usize {
        if self.input.is_empty() {
            return 0;
        }
        let count = buffer.len().min(self.input.len());
        buffer[..count].copy_from_slice(&self.input[..count]);
        self.input.drain(..count);
        count
    }
}

fn line(memory: &mut Memory, console: &mut TestConsole, text: &str) -> Outcome {
    run_line(text, memory, console)
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).to_string()
}

#[test]
fn parse_reads_redirections_and_pipes() {
    let pipeline = parse("ls /tmp | cat > /tmp/out 2> /tmp/err").unwrap();
    assert_eq!(pipeline.stages.len(), 2);
    assert_eq!(pipeline.stages[0].words, vec!["ls", "/tmp"]);
    assert_eq!(pipeline.stages[1].words, vec!["cat"]);
    assert_eq!(
        pipeline.stages[1].stdout,
        Some(("/tmp/out".to_string(), false))
    );
    assert_eq!(pipeline.stages[1].stderr, Some("/tmp/err".to_string()));
}

#[test]
fn parse_reads_attached_operators() {
    let pipeline = parse("cat</tmp/in").unwrap();
    assert_eq!(pipeline.stages[0].stdin, Some("/tmp/in".to_string()));
    let pipeline = parse("echo hi>>/tmp/out").unwrap();
    assert_eq!(pipeline.stages[0].words, vec!["echo", "hi"]);
    assert_eq!(
        pipeline.stages[0].stdout,
        Some(("/tmp/out".to_string(), true))
    );
}

#[test]
fn parse_rejects_a_missing_target() {
    assert_eq!(parse("cat >"), Err(ParseError::MissingTarget));
    assert_eq!(parse("| cat"), Err(ParseError::MissingCommand));
    assert_eq!(parse("cat > a > b"), Err(ParseError::DuplicateRedirect));
}

#[test]
fn has_operators_detects_every_form() {
    assert!(has_operators("cat a > b"));
    assert!(has_operators("cat a>>b"));
    assert!(has_operators("ls | cat"));
    assert!(has_operators("cat x 2>/dev/null"));
    assert!(!has_operators("ls -l /tmp"));
}

#[test]
fn write_then_read_back_byte_for_byte() {
    let mut memory = Memory::new();
    let mut console = TestConsole::default();
    let outcome = line(&mut memory, &mut console, "write /tmp/data alpha beta");
    assert!(outcome.ok(), "{:?}", outcome.error);
    assert_eq!(memory.content("/tmp/data"), b"alpha beta");

    let outcome = line(&mut memory, &mut console, "cat /tmp/data");
    assert!(outcome.ok(), "{:?}", outcome.error);
    assert_eq!(console.output, b"alpha beta");
}

#[test]
fn append_keeps_the_old_bytes() {
    let mut memory = Memory::new();
    let mut console = TestConsole::default();
    assert!(line(&mut memory, &mut console, "write /tmp/log one").ok());
    assert!(line(&mut memory, &mut console, "echo two >> /tmp/log").ok());
    assert_eq!(memory.content("/tmp/log"), b"onetwo\n");
}

#[test]
fn copy_creates_an_independent_file() {
    let mut memory = Memory::new();
    let mut console = TestConsole::default();
    assert!(line(&mut memory, &mut console, "write /tmp/a first").ok());
    let outcome = line(&mut memory, &mut console, "cp /tmp/a /tmp/b");
    assert!(outcome.ok(), "{:?}", outcome.error);
    assert_eq!(memory.content("/tmp/b"), b"first");
    assert!(line(&mut memory, &mut console, "write /tmp/a changed").ok());
    assert_eq!(memory.content("/tmp/b"), b"first");
}

#[test]
fn move_removes_the_source() {
    let mut memory = Memory::new();
    let mut console = TestConsole::default();
    assert!(line(&mut memory, &mut console, "write /tmp/a payload").ok());
    let outcome = line(&mut memory, &mut console, "mv /tmp/a /tmp/b");
    assert!(outcome.ok(), "{:?}", outcome.error);
    assert_eq!(memory.content("/tmp/b"), b"payload");
    assert!(memory.node_kind("/tmp/a").is_none());
}

#[test]
fn remove_reports_and_the_file_is_gone() {
    let mut memory = Memory::new();
    let mut console = TestConsole::default();
    assert!(line(&mut memory, &mut console, "write /tmp/a gone").ok());
    let outcome = line(&mut memory, &mut console, "rm /tmp/a");
    assert!(outcome.ok(), "{:?}", outcome.error);
    assert!(memory.node_kind("/tmp/a").is_none());
    let outcome = line(&mut memory, &mut console, "cat /tmp/a");
    assert_eq!(outcome.error, Some(failed(Errno::NoEnt, "/tmp/a")));
    assert_eq!(
        outcome.error.unwrap().text(),
        "/tmp/a: file does not exist"
    );
}

#[test]
fn ls_prints_names_and_detail_after_each_change() {
    let mut memory = Memory::new();
    let mut console = TestConsole::default();
    assert!(line(&mut memory, &mut console, "write /tmp/one 1").ok());
    assert!(line(&mut memory, &mut console, "write /tmp/two 22").ok());
    console.output.clear();
    let outcome = line(&mut memory, &mut console, "ls /tmp");
    assert!(outcome.ok(), "{:?}", outcome.error);
    assert_eq!(text(&console.output), "one\ntwo\n");

    console.output.clear();
    let outcome = line(&mut memory, &mut console, "ls -l /tmp");
    assert!(outcome.ok(), "{:?}", outcome.error);
    let listing = text(&console.output);
    assert!(listing.contains("one"));
    assert!(listing.contains("size=1"));
    assert!(listing.contains("mode=0o644"));

    assert!(line(&mut memory, &mut console, "rm /tmp/one").ok());
    console.output.clear();
    let outcome = line(&mut memory, &mut console, "ls /tmp");
    assert!(outcome.ok(), "{:?}", outcome.error);
    assert_eq!(text(&console.output), "two\n");
}

#[test]
fn stdout_redirects_into_a_file_and_back_with_stdin() {
    let mut memory = Memory::new();
    let mut console = TestConsole::default();
    let outcome = line(&mut memory, &mut console, "echo hello world > /tmp/out");
    assert!(outcome.ok(), "{:?}", outcome.error);
    assert_eq!(memory.content("/tmp/out"), b"hello world\n");
    assert!(
        console.output.is_empty(),
        "redirected output must not reach the console"
    );

    let outcome = line(&mut memory, &mut console, "cat < /tmp/out");
    assert!(outcome.ok(), "{:?}", outcome.error);
    assert_eq!(console.output, b"hello world\n");
}

#[test]
fn append_redirect_grows_the_file() {
    let mut memory = Memory::new();
    let mut console = TestConsole::default();
    assert!(line(&mut memory, &mut console, "echo first > /tmp/out").ok());
    assert!(line(&mut memory, &mut console, "echo second >> /tmp/out").ok());
    assert_eq!(memory.content("/tmp/out"), b"first\nsecond\n");
}

#[test]
fn stderr_redirect_receives_the_reason() {
    let mut memory = Memory::new();
    let mut console = TestConsole::default();
    let outcome = line(&mut memory, &mut console, "cat /tmp/missing 2> /tmp/err");
    assert!(!outcome.ok(), "a missing file is an error even with 2>");
    assert_eq!(
        memory.content("/tmp/err"),
        b"cat: /tmp/missing: file does not exist\n"
    );
    assert!(console.output.is_empty(), "the reason went to the file");
}

#[test]
fn a_pipe_carries_more_data_than_its_buffer() {
    let mut memory = Memory::new();
    let mut console = TestConsole::default();
    let payload = "x".repeat(PIPE_CAPACITY + 200);
    let outcome = line(&mut memory, &mut console, &format!("echo {} | cat", payload));
    assert!(outcome.ok(), "{:?}", outcome.error);
    assert_eq!(outcome.stages.len(), 2);
    assert_eq!(console.output.len(), payload.len() + 1);
    assert_eq!(text(&console.output), format!("{}\n", payload));
    assert!(
        outcome.spilled > 0,
        "the test must push data past the {} byte cap",
        PIPE_CAPACITY
    );
}

#[test]
fn the_reader_sees_eof_after_the_writer_closes() {
    let mut memory = Memory::new();
    let mut console = TestConsole::default();
    assert!(line(&mut memory, &mut console, "write /tmp/one only").ok());
    let outcome = line(&mut memory, &mut console, "cat /tmp/one | cat");
    assert!(outcome.ok(), "{:?}", outcome.error);
    assert_eq!(console.output, b"only");
    assert_eq!(outcome.stages[1].bytes, 4);
}

#[test]
fn a_pipe_feeds_a_two_stage_file_written_read_back() {
    let mut memory = Memory::new();
    let mut console = TestConsole::default();
    assert!(line(&mut memory, &mut console, "write /tmp/in body").ok());
    let outcome = line(&mut memory, &mut console, "cat /tmp/in | cat > /tmp/out");
    assert!(outcome.ok(), "{:?}", outcome.error);
    assert_eq!(memory.content("/tmp/out"), b"body");
    console.output.clear();
    let outcome = line(&mut memory, &mut console, "cat /tmp/out");
    assert!(outcome.ok(), "{:?}", outcome.error);
    assert_eq!(console.output, b"body");
}

#[test]
fn mkdir_rmdir_and_unknown_command() {
    let mut memory = Memory::new();
    let mut console = TestConsole::default();
    assert!(line(&mut memory, &mut console, "mkdir /tmp/work").ok());
    assert!(memory.node_kind("/tmp/work").is_some());
    assert!(line(&mut memory, &mut console, "rmdir /tmp/work").ok());
    assert!(memory.node_kind("/tmp/work").is_none());

    let outcome = line(&mut memory, &mut console, "frobnicate");
    assert_eq!(
        outcome.error,
        Some(CommandError::Unknown("frobnicate".to_string()))
    );
}

#[test]
fn a_failed_command_keeps_the_console_usable() {
    let mut memory = Memory::new();
    let mut console = TestConsole::default();
    let outcome = line(&mut memory, &mut console, "cat /tmp/missing");
    assert!(!outcome.ok());
    assert_eq!(
        outcome.error.unwrap().text(),
        "/tmp/missing: file does not exist"
    );
    let outcome = line(&mut memory, &mut console, "write /tmp/after ok");
    assert!(outcome.ok(), "{:?}", outcome.error);
    assert_eq!(memory.content("/tmp/after"), b"ok");
}
