//! Execution of one parsed command line: redirection, pipes and commands.
//!
//! One `Session` runs one line. It owns a fresh `FdTable`, so the file
//! descriptors of a line are closed when the line ends, and the three slots
//! 0, 1 and 2 that a command reads and writes.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use angel_fd::{
    open, read as fd_read, write as fd_write, Errno, FdTable, O_APPEND, O_CREAT, O_RDONLY,
    O_TRUNC, O_WRONLY,
};

use crate::parse::parse as parse_line;
use crate::{
    failed, CommandError, Console, Outcome, ParseError, Pipeline, ShellFs, Stage, StageOutcome,
    PIPE_CAPACITY,
};

/// How many file descriptors one command context can hold at once.
const CONTEXT_FDS: usize = 8;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Sink {
    ConsoleIn,
    ConsoleOut,
    File(u64),
    PipeRead(usize),
    PipeWrite(usize),
}

struct Pipe {
    data: Vec<u8>,
    writer_open: bool,
    capacity: usize,
    spilled: usize,
}

impl Pipe {
    fn new() -> Self {
        Self {
            data: Vec::new(),
            writer_open: true,
            capacity: PIPE_CAPACITY,
            spilled: 0,
        }
    }
}

/// Run one command line. Returns what each stage did and the first error.
pub fn run_line<F: ShellFs, C: Console>(line: &str, fs: &mut F, console: &mut C) -> Outcome {
    let pipeline = match parse_line(line) {
        Ok(pipeline) => pipeline,
        Err(error) => {
            return Outcome {
                stages: Vec::new(),
                error: Some(CommandError::Parse(error)),
                spilled: 0,
            }
        }
    };
    run_pipeline(&pipeline, fs, console)
}

fn run_pipeline<F: ShellFs, C: Console>(
    pipeline: &Pipeline,
    fs: &mut F,
    console: &mut C,
) -> Outcome {
    let mut session = Session::new(fs, console);
    let mut outcome = Outcome {
        stages: Vec::new(),
        error: None,
        spilled: 0,
    };
    let last = pipeline.stages.len() - 1;
    let mut reader: Option<usize> = None;
    for (index, stage) in pipeline.stages.iter().enumerate() {
        session.reset();
        if let Some(pipe) = reader.take() {
            session.fd0 = Sink::PipeRead(pipe);
        }
        let mut writer: Option<usize> = None;
        if index < last {
            let pipe = session.new_pipe();
            writer = Some(pipe);
            session.fd1 = Sink::PipeWrite(pipe);
        }
        let result = match session.redirect(stage) {
            Ok(()) => session.command(stage),
            Err(error) => Err(error),
        };
        if let Some(pipe) = writer {
            session.close_writer(pipe);
            reader = Some(pipe);
        }
        let (command, argument) = split_words(stage);
        match result {
            Ok(bytes) => outcome.stages.push(StageOutcome {
                command,
                argument,
                words: stage.words.clone(),
                bytes,
                error: None,
            }),
            Err(error) => {
                // `2>` owns the error text. The outcome still carries the
                // error, so a caller can tell that the command failed.
                if stage.stderr.is_some() {
                    let stderr = session.fd2;
                    let note = format!("{}: {}\n", command, error.text());
                    let _ = session.write_slot(stderr, note.as_bytes());
                }
                outcome.stages.push(StageOutcome {
                    command,
                    argument,
                    words: stage.words.clone(),
                    bytes: 0,
                    error: Some(error.clone()),
                });
                outcome.error = Some(error);
                session.release();
                break;
            }
        }
        session.release();
    }
    outcome.spilled = session.pipes.iter().map(|pipe| pipe.spilled).sum();
    outcome
}

fn split_words(stage: &Stage) -> (String, String) {
    let command = stage.words.first().cloned().unwrap_or_default();
    let argument = stage.words.get(1).cloned().unwrap_or_default();
    (command, argument)
}

struct Session<'a, F: ShellFs, C: Console> {
    fs: &'a mut F,
    console: &'a mut C,
    table: FdTable,
    pipes: Vec<Pipe>,
    fd0: Sink,
    fd1: Sink,
    fd2: Sink,
    opened: Vec<u64>,
}

impl<'a, F: ShellFs, C: Console> Session<'a, F, C> {
    fn new(fs: &'a mut F, console: &'a mut C) -> Self {
        Self {
            fs,
            console,
            table: FdTable::new(),
            pipes: Vec::new(),
            fd0: Sink::ConsoleIn,
            fd1: Sink::ConsoleOut,
            fd2: Sink::ConsoleOut,
            opened: Vec::new(),
        }
    }

    /// Reset the three slots for the next stage.
    fn reset(&mut self) {
        self.fd0 = Sink::ConsoleIn;
        self.fd1 = Sink::ConsoleOut;
        self.fd2 = Sink::ConsoleOut;
    }

    /// Close every descriptor this stage opened.
    fn release(&mut self) {
        let opened = core::mem::take(&mut self.opened);
        for fd in opened {
            let _ = self.table.close(fd);
        }
    }

    fn new_pipe(&mut self) -> usize {
        self.pipes.push(Pipe::new());
        self.pipes.len() - 1
    }

    fn close_writer(&mut self, index: usize) {
        if let Some(pipe) = self.pipes.get_mut(index) {
            pipe.writer_open = false;
        }
    }

    fn open_file(&mut self, path: &str, flags: u32) -> Result<u64, Errno> {
        if self.opened.len() >= CONTEXT_FDS {
            return Err(Errno::MFile);
        }
        let fd = open(&mut *self.fs, &mut self.table, path, flags)?;
        self.opened.push(fd);
        Ok(fd)
    }

    fn read_file(&mut self, fd: u64, buffer: &mut [u8]) -> Result<usize, Errno> {
        let file = self.table.fd(fd)?;
        fd_read(&mut *self.fs, &file, buffer)
    }

    fn write_file(&mut self, fd: u64, data: &[u8]) -> Result<usize, Errno> {
        let file = self.table.fd(fd)?;
        fd_write(&mut *self.fs, &file, data)
    }

    /// Apply `<`, `>`, `>>` and `2>` of one stage.
    fn redirect(&mut self, stage: &Stage) -> Result<(), CommandError> {
        if let Some(path) = &stage.stdin {
            let fd = self
                .open_file(path, O_RDONLY)
                .map_err(|error| failed(error, path))?;
            self.fd0 = Sink::File(fd);
        }
        if let Some((path, append)) = &stage.stdout {
            let flags = O_WRONLY | O_CREAT | if *append { O_APPEND } else { O_TRUNC };
            let fd = self
                .open_file(path, flags)
                .map_err(|error| failed(error, path))?;
            self.fd1 = Sink::File(fd);
        }
        if let Some(path) = &stage.stderr {
            let fd = self
                .open_file(path, O_WRONLY | O_CREAT | O_TRUNC)
                .map_err(|error| failed(error, path))?;
            self.fd2 = Sink::File(fd);
        }
        Ok(())
    }

    fn read_stdin(&mut self, buffer: &mut [u8]) -> Result<usize, Errno> {
        match self.fd0 {
            Sink::ConsoleIn => Ok(self.console.read(buffer)),
            Sink::File(fd) => self.read_file(fd, buffer),
            Sink::PipeRead(index) => {
                let Some(pipe) = self.pipes.get_mut(index) else {
                    return Err(Errno::BadF);
                };
                if pipe.data.is_empty() {
                    return Ok(0);
                }
                let count = buffer.len().min(pipe.data.len());
                buffer[..count].copy_from_slice(&pipe.data[..count]);
                pipe.data.drain(..count);
                Ok(count)
            }
            _ => Err(Errno::BadF),
        }
    }

    fn write_out(&mut self, data: &[u8]) -> Result<usize, Errno> {
        self.write_slot(self.fd1, data)
    }

    fn write_slot(&mut self, slot: Sink, data: &[u8]) -> Result<usize, Errno> {
        match slot {
            Sink::ConsoleOut => {
                self.console.write(data);
                Ok(data.len())
            }
            Sink::File(fd) => self.write_file(fd, data),
            Sink::PipeWrite(index) => {
                let Some(pipe) = self.pipes.get_mut(index) else {
                    return Err(Errno::BadF);
                };
                if !pipe.writer_open {
                    return Err(Errno::SPipe);
                }
                let room = pipe.capacity.saturating_sub(pipe.data.len());
                if data.len() > room {
                    pipe.spilled += data.len() - room;
                }
                pipe.data.extend_from_slice(data);
                Ok(data.len())
            }
            _ => Err(Errno::BadF),
        }
    }

    fn write_all(&mut self, data: &[u8]) -> Result<usize, CommandError> {
        let mut done = 0usize;
        while done < data.len() {
            let count = self
                .write_out(&data[done..])
                .map_err(|error| failed(error, "output"))?;
            if count == 0 {
                return Err(failed(Errno::NoSpc, "output"));
            }
            done += count;
        }
        Ok(done)
    }

    fn command(&mut self, stage: &Stage) -> Result<usize, CommandError> {
        let name = stage
            .words
            .first()
            .ok_or(CommandError::Parse(ParseError::MissingCommand))?
            .clone();
        let args = &stage.words[1..];
        match name.as_str() {
            "ls" | "list" => self.cmd_ls(args),
            "cat" => self.cmd_cat(args),
            "cp" => self.cmd_cp(args),
            "mv" => self.cmd_mv(args),
            "rm" => self.cmd_rm(args),
            "mkdir" => self.cmd_mkdir(args),
            "rmdir" => self.cmd_rmdir(args),
            "write" => self.cmd_write(args),
            "echo" => self.cmd_echo(args),
            _ => Err(CommandError::Unknown(name)),
        }
    }

    fn cmd_ls(&mut self, args: &[String]) -> Result<usize, CommandError> {
        let mut verbose = false;
        let mut path = ".";
        for arg in args {
            if arg == "-l" {
                verbose = true;
            } else {
                path = arg.as_str();
            }
        }
        let entries = self.fs.list(path).map_err(|error| failed(error, path))?;
        let mut total = 0usize;
        if verbose {
            let header = format!("[vfs] list      {} ({} entries)\n", path, entries.len());
            total += self.write_all(header.as_bytes())?;
            for entry in entries {
                let kind = if entry.is_dir { "dir" } else { "file" };
                let line = format!(
                    "[vfs] entry     {:<16} uid={} gid={} mode={:#o} {} size={}\n",
                    entry.name, entry.uid, entry.gid, entry.mode, kind, entry.size
                );
                total += self.write_all(line.as_bytes())?;
            }
        } else {
            for entry in entries {
                let mut line = entry.name;
                line.push('\n');
                total += self.write_all(line.as_bytes())?;
            }
        }
        Ok(total)
    }

    fn cmd_cat(&mut self, args: &[String]) -> Result<usize, CommandError> {
        let mut total = 0usize;
        if args.is_empty() {
            let mut buffer = [0u8; 512];
            loop {
                let count = self
                    .read_stdin(&mut buffer)
                    .map_err(|error| failed(error, "standard input"))?;
                if count == 0 {
                    break;
                }
                total += self.write_all(&buffer[..count])?;
            }
            return Ok(total);
        }
        for path in args {
            let fd = self
                .open_file(path, O_RDONLY)
                .map_err(|error| failed(error, path))?;
            let mut buffer = [0u8; 512];
            loop {
                let count = self
                    .read_file(fd, &mut buffer)
                    .map_err(|error| failed(error, path))?;
                if count == 0 {
                    break;
                }
                total += self.write_all(&buffer[..count])?;
            }
        }
        Ok(total)
    }

    fn cmd_cp(&mut self, args: &[String]) -> Result<usize, CommandError> {
        let (source, destination) = match args {
            [source, destination, ..] => (source, destination),
            _ => return Err(CommandError::Usage("usage: cp <source> <destination>")),
        };
        let source_fd = self
            .open_file(source, O_RDONLY)
            .map_err(|error| failed(error, source))?;
        let destination_fd = self
            .open_file(destination, O_WRONLY | O_CREAT | O_TRUNC)
            .map_err(|error| failed(error, destination))?;
        let mut total = 0usize;
        let mut buffer = [0u8; 512];
        loop {
            let count = self
                .read_file(source_fd, &mut buffer)
                .map_err(|error| failed(error, source))?;
            if count == 0 {
                break;
            }
            let mut done = 0usize;
            while done < count {
                let wrote = self
                    .write_file(destination_fd, &buffer[done..count])
                    .map_err(|error| failed(error, destination))?;
                if wrote == 0 {
                    return Err(failed(Errno::NoSpc, destination));
                }
                done += wrote;
            }
            total += count;
        }
        Ok(total)
    }

    fn cmd_mv(&mut self, args: &[String]) -> Result<usize, CommandError> {
        let (source, destination) = match args {
            [source, destination, ..] => (source, destination),
            _ => return Err(CommandError::Usage("usage: mv <source> <destination>")),
        };
        self.fs
            .rename(source, destination)
            .map_err(|error| failed(error, source))?;
        Ok(0)
    }

    fn cmd_rm(&mut self, args: &[String]) -> Result<usize, CommandError> {
        let Some(path) = args.first() else {
            return Err(CommandError::Usage("usage: rm <path>"));
        };
        self.fs.unlink(path).map_err(|error| failed(error, path))?;
        Ok(0)
    }

    fn cmd_mkdir(&mut self, args: &[String]) -> Result<usize, CommandError> {
        let Some(path) = args.first() else {
            return Err(CommandError::Usage("usage: mkdir <path>"));
        };
        self.fs.mkdir(path).map_err(|error| failed(error, path))?;
        Ok(0)
    }

    fn cmd_rmdir(&mut self, args: &[String]) -> Result<usize, CommandError> {
        let Some(path) = args.first() else {
            return Err(CommandError::Usage("usage: rmdir <path>"));
        };
        self.fs.rmdir(path).map_err(|error| failed(error, path))?;
        Ok(0)
    }

    fn cmd_write(&mut self, args: &[String]) -> Result<usize, CommandError> {
        let Some(path) = args.first() else {
            return Err(CommandError::Usage("usage: write <path> [text...]"));
        };
        let text = args[1..].join(" ");
        let fd = self
            .open_file(path, O_WRONLY | O_CREAT | O_TRUNC)
            .map_err(|error| failed(error, path))?;
        let mut done = 0usize;
        while done < text.len() {
            let wrote = self
                .write_file(fd, &text.as_bytes()[done..])
                .map_err(|error| failed(error, path))?;
            if wrote == 0 {
                return Err(failed(Errno::NoSpc, path));
            }
            done += wrote;
        }
        Ok(done)
    }

    fn cmd_echo(&mut self, args: &[String]) -> Result<usize, CommandError> {
        let mut text = args.join(" ");
        text.push('\n');
        self.write_all(text.as_bytes())
    }
}
