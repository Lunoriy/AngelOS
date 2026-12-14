//! Offline checker for AngelFS images.
//!
//! The tool opens an image file, verifies every metadata checksum, walks every
//! directory from the root, and compares the free-space bitmap with the blocks
//! that are actually referenced. It never writes to the image and needs no
//! kernel and no QEMU.
//!
//! Exit codes:
//!   0  no findings
//!   1  at least one finding
//!   2  the image could not be read, or the arguments are wrong
//!
//! `--consistent` exits 0 when a generation was walked with no findings of its
//! own and every finding names the slot the checker did not mount. That is what
//! an interrupted commit or a damaged older copy leaves behind.

use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::process::ExitCode;

use angelfs::{check, BlockDevice, CheckReport, Error, Volume, SECTOR_SIZE};

const USAGE: &str = "\
usage: angelfs-fsck [options] <image>

  --list         also print every path the checker walked
  --consistent   exit 0 when the mounted generation is sound and every finding
                 is about a slot the checker did not mount
  -h, --help     print this text

exit status: 0 clean, 1 findings, 2 image or arguments unusable";

/// Read-only view of one image file.
struct ImageDisk {
    file: File,
    sectors: u64,
}

impl ImageDisk {
    fn open(path: &str) -> std::io::Result<Self> {
        let file = File::open(path)?;
        let length = file.metadata()?.len();
        Ok(Self {
            file,
            sectors: length / SECTOR_SIZE as u64,
        })
    }
}

impl BlockDevice for ImageDisk {
    fn sector_count(&self) -> u64 {
        self.sectors
    }

    fn read_sector(&mut self, lba: u64, out: &mut [u8]) -> Result<(), Error> {
        if out.len() != SECTOR_SIZE || lba >= self.sectors {
            return Err(Error::Io);
        }
        self.file
            .seek(SeekFrom::Start(lba * SECTOR_SIZE as u64))
            .map_err(|_| Error::Io)?;
        self.file.read_exact(out).map_err(|_| Error::Io)
    }

    fn write_sector(&mut self, _lba: u64, _data: &[u8]) -> Result<(), Error> {
        // The checker is read-only. Mount does not write either, so this can
        // only fire if a future change starts repairing behind the operator.
        Err(Error::Io)
    }

    fn flush(&mut self) -> Result<(), Error> {
        Ok(())
    }
}

struct Options {
    path: String,
    list: bool,
    consistent: bool,
}

/// What the checker found, from the point of view of the mounted generation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Verdict {
    /// No finding at all.
    Clean,
    /// The mounted generation is sound; every finding is about the slot the
    /// checker did not mount. A commit that did not finish leaves this.
    Consistent,
    /// The mounted generation is not sound, or no generation could be read.
    Failed,
}

fn verdict(report: &CheckReport) -> Verdict {
    if report.clean() {
        return Verdict::Clean;
    }
    // Mount falls back to the previous generation, so a rolled-back volume has
    // a walked generation and findings that name the rejected one.
    let walked = report.generation > 0;
    let others_only = report.issues.iter().all(|issue| {
        issue.kind == "metadata snapshot unreadable" || issue.kind.starts_with("superblock slot ")
    });
    if walked && others_only {
        Verdict::Consistent
    } else {
        Verdict::Failed
    }
}

fn main() -> ExitCode {
    let options = match parse_args() {
        Ok(options) => options,
        Err(()) => return ExitCode::from(2),
    };
    match run(&options) {
        Ok(report) => match verdict(&report) {
            Verdict::Clean => ExitCode::SUCCESS,
            Verdict::Consistent if options.consistent => ExitCode::SUCCESS,
            _ => ExitCode::from(1),
        },
        Err(message) => {
            eprintln!("angelfs-fsck: {}", message);
            ExitCode::from(2)
        }
    }
}

fn parse_args() -> Result<Options, ()> {
    let mut path = None;
    let mut list = false;
    let mut consistent = false;
    for argument in std::env::args().skip(1) {
        match argument.as_str() {
            "--list" => list = true,
            "--consistent" => consistent = true,
            "-h" | "--help" => {
                println!("{}", USAGE);
                std::process::exit(0);
            }
            other if other.starts_with('-') => {
                eprintln!("angelfs-fsck: unknown option {}\n\n{}", other, USAGE);
                return Err(());
            }
            other => {
                if path.is_some() {
                    eprintln!("angelfs-fsck: only one image at a time\n\n{}", USAGE);
                    return Err(());
                }
                path = Some(String::from(other));
            }
        }
    }
    let Some(path) = path else {
        eprintln!("angelfs-fsck: no image given\n\n{}", USAGE);
        return Err(());
    };
    Ok(Options {
        path,
        list,
        consistent,
    })
}

fn run(options: &Options) -> Result<CheckReport, String> {
    let mut disk = ImageDisk::open(&options.path)
        .map_err(|error| format!("cannot open {}: {}", options.path, error))?;
    if disk.sectors == 0 {
        return Err(format!("{} holds no whole sector", options.path));
    }
    let sectors = disk.sectors;
    let report = check(&mut disk);
    println!("angelfs-fsck: {}", options.path);
    println!(
        "  device: {} sectors, {} KiB",
        sectors,
        sectors * SECTOR_SIZE as u64 / 1024
    );
    println!("  superblock slot A: {}", describe_slot(report.slot_a));
    println!("  superblock slot B: {}", describe_slot(report.slot_b));
    if report.generation > 0 {
        println!(
            "  mounted state: slot {}, generation {}",
            report.active_slot, report.generation
        );
        println!(
            "  files {}, directories {}, inodes {} used of {}, {} reachable, depth {}",
            report.files,
            report.dirs,
            report.inodes_used,
            angelfs::INODE_COUNT,
            report.reachable_inodes,
            report.max_depth
        );
        println!(
            "  blocks: {} total, {} metadata, {} data, {} free declared, {} free in bitmap",
            report.total_blocks,
            report.blocks_used_by_metadata,
            report.blocks_used_by_data,
            report.blocks_free_declared,
            report.blocks_free_in_bitmap
        );
    } else {
        println!("  mounted state: none, no generation could be read");
    }
    if report.recovered_from_previous {
        println!("  mount fell back to an older generation");
    }
    if options.list && report.generation > 0 {
        match ImageDisk::open(&options.path) {
            Ok(fresh) => match Volume::mount(fresh) {
                Ok(volume) => {
                    println!("  tree:");
                    for (path, entry) in volume.tree() {
                        if entry.is_dir {
                            println!("    {}/", path);
                        } else {
                            println!("    {} ({} bytes)", path, entry.size);
                        }
                    }
                }
                Err(error) => println!("  tree: volume does not mount: {}", error.reason()),
            },
            Err(error) => println!("  tree: cannot reopen image: {}", error),
        }
    }
    let noun = if report.issues.len() == 1 {
        "finding"
    } else {
        "findings"
    };
    for issue in &report.issues {
        println!(
            "  finding: {} block {} inode {}: {}",
            issue.kind, issue.block, issue.ino, issue.detail
        );
    }
    match verdict(&report) {
        Verdict::Clean => println!("  result: PASS (0 findings)"),
        Verdict::Consistent => println!(
            "  result: PASS WITH FINDINGS ({} {}, the mounted generation is sound, the findings are about the slot it did not use; --consistent accepts this)",
            report.issues.len(),
            noun
        ),
        Verdict::Failed => println!(
            "  result: FAIL ({} {}, the mounted generation is not sound)",
            report.issues.len(),
            noun
        ),
    }
    Ok(report)
}

fn describe_slot(slot: Option<angelfs::Superblock>) -> String {
    match slot {
        Some(superblock) => format!(
            "valid, generation {}, {} blocks, {} free, {} inodes used",
            superblock.generation,
            superblock.total_blocks,
            superblock.free_blocks,
            superblock.used_inodes
        ),
        None => String::from("not valid"),
    }
}
