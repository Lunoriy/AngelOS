//! Host tool: write an empty, formatted AngelFS volume (current format version) to an image file.
//!
//!   angelfs-format <output.img> <blocks> [offset_sectors]
//!
//! The image is zero-filled below and after the volume. The volume starts at
//! `offset_sectors` (default 0); the kernel keeps the first 2048 sectors of the
//! AngelData partition for the legacy store and places AngelFS after them.

use std::env;
use std::fs;
use std::process::ExitCode;

use angelfs::{BlockDevice, Error, Volume, BLOCK_SIZE, SECTOR_SIZE};

struct Image {
    data: Vec<u8>,
    offset_sectors: u64,
}

impl Image {
    fn new(blocks: u32, offset_sectors: u64) -> Self {
        let bytes = offset_sectors as usize * SECTOR_SIZE + blocks as usize * BLOCK_SIZE;
        Self {
            data: vec![0u8; bytes],
            offset_sectors,
        }
    }
}

impl BlockDevice for Image {
    fn sector_count(&self) -> u64 {
        self.data.len() as u64 / SECTOR_SIZE as u64 - self.offset_sectors
    }

    fn read_sector(&mut self, lba: u64, out: &mut [u8]) -> Result<(), Error> {
        if out.len() != SECTOR_SIZE || lba >= self.sector_count() {
            return Err(Error::Io);
        }
        let start = (self.offset_sectors + lba) as usize * SECTOR_SIZE;
        let end = start + SECTOR_SIZE;
        out.copy_from_slice(&self.data[start..end]);
        Ok(())
    }

    fn write_sector(&mut self, lba: u64, data: &[u8]) -> Result<(), Error> {
        if data.len() != SECTOR_SIZE || lba >= self.sector_count() {
            return Err(Error::Io);
        }
        let start = (self.offset_sectors + lba) as usize * SECTOR_SIZE;
        let end = start + SECTOR_SIZE;
        self.data[start..end].copy_from_slice(data);
        Ok(())
    }

    fn flush(&mut self) -> Result<(), Error> {
        Ok(())
    }
}

fn main() -> ExitCode {
    let args: Vec<String> = env::args().collect();
    if args.len() != 3 && args.len() != 4 {
        eprintln!("usage: angelfs-format <output.img> <blocks> [offset_sectors]");
        return ExitCode::from(2);
    }
    let path = &args[1];
    let Ok(blocks) = args[2].parse::<u32>() else {
        eprintln!("[angelfs-format] blocks must be a positive integer");
        return ExitCode::from(2);
    };
    let offset_sectors = if args.len() == 4 {
        match args[3].parse::<u64>() {
            Ok(value) => value,
            Err(_) => {
                eprintln!("[angelfs-format] offset must be a sector count");
                return ExitCode::from(2);
            }
        }
    } else {
        0
    };
    let mut image = Image::new(blocks, offset_sectors);
    if let Err(error) = Volume::format(&mut image, blocks) {
        eprintln!("[angelfs-format] format failed: {:?}", error);
        return ExitCode::from(1);
    }
    let volume = match Volume::mount(&mut image) {
        Ok(volume) => volume,
        Err(error) => {
            eprintln!("[angelfs-format] verify mount failed: {:?}", error);
            return ExitCode::from(1);
        }
    };
    let info = volume.info();
    if info.files != 0 || info.dirs != 1 || info.free_blocks == 0 {
        eprintln!(
            "[angelfs-format] unexpected fresh volume: files={} dirs={} free={}",
            info.files, info.dirs, info.free_blocks
        );
        return ExitCode::from(1);
    }
    if let Err(error) = fs::write(path, &image.data) {
        eprintln!("[angelfs-format] write {} failed: {}", path, error);
        return ExitCode::from(1);
    }
    println!(
        "[angelfs-format] {} blocks at sector {} ({} bytes) | generation {} | free {} blocks | empty root",
        info.total_blocks,
        image.offset_sectors,
        image.data.len(),
        info.generation,
        info.free_blocks
    );
    ExitCode::SUCCESS
}
