//! ANGEL SYS UPDATE SHELL — `update` commands and boot confirmation.
//!
//! `update check` reports the update marker and the files on the ESP.
//! `update apply <url>` downloads a kernel image and its `.minisig`, verifies
//! size, ELF layout and the Ed25519 signature with the key built into this
//! image, stages the image as `EFI/BOOT/KERNEL.NEW`, reads it back, and only
//! then writes the pending marker `EFI/BOOT/UPDATE.STA`.
//!
//! The loader reads that marker on the next start and picks `KERNEL.NEW` or
//! falls back to `KERNEL.ELF` after a failed load or too many unconfirmed
//! starts. On a successful start this module confirms the marker.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use angel_update::{Marker, State};
use crate::installer::plan::{self, SectorReader, SectorSink};
use crate::pkg;
use crate::{block, pkg_net, pkg_shell::KernelFetcher, sys_update, users};

/// A kernel image over the local test network can take longer than a package
/// download; one attempt gets this budget.
const UPDATE_TIMEOUT_MS: u64 = 60_000;
const MARKER_LIMIT: usize = 512;

struct BootIo {
    device: block::Device,
}

impl BootIo {
    fn new() -> Self {
        Self {
            device: block::boot_device(),
        }
    }
}

impl SectorReader for BootIo {
    fn read(&mut self, lba: u64, out: &mut [u8; plan::SECTOR_BYTES]) -> bool {
        block::read_sector(self.device, lba, out)
    }
}

impl SectorSink for BootIo {
    fn write(&mut self, lba: u64, data: &[u8]) -> bool {
        if data.is_empty() || data.len() % plan::SECTOR_BYTES != 0 || data.len() > 4096 {
            return false;
        }
        for (index, chunk) in data.chunks(plan::SECTOR_BYTES).enumerate() {
            let mut sector = [0u8; plan::SECTOR_BYTES];
            sector.copy_from_slice(chunk);
            if block::write(self.device, lba + index as u64, &sector).is_err() {
                return false;
            }
        }
        true
    }
}

/// Locate the ESP through the primary GPT and parse its FAT32 BPB.
fn open_esp(io: &mut BootIo) -> Result<plan::FatVolume, String> {
    let mut header = [0u8; plan::SECTOR_BYTES];
    if !io.read(1, &mut header) {
        return Err(String::from("the GPT header sector is unreadable"));
    }
    let table_bytes = plan::gpt_table_bytes(&header)
        .ok_or_else(|| String::from("the GPT header is invalid"))?;
    let table_lba = plan::gpt_entries_lba(&header)
        .ok_or_else(|| String::from("the GPT entry table address is invalid"))?;
    let table_sectors = (table_bytes + plan::SECTOR_BYTES - 1) / plan::SECTOR_BYTES;
    let mut table = Vec::new();
    table.resize(table_sectors * plan::SECTOR_BYTES, 0u8);
    for sector in 0..table_sectors {
        let mut data = [0u8; plan::SECTOR_BYTES];
        if !io.read(table_lba + sector as u64, &mut data) {
            return Err(String::from("the GPT partition table is unreadable"));
        }
        let offset = sector * plan::SECTOR_BYTES;
        table[offset..offset + plan::SECTOR_BYTES].copy_from_slice(&data);
    }
    let esp = plan::esp_partition(&header, &table).map_err(|error| String::from(error.reason()))?;
    let mut bpb = [0u8; plan::SECTOR_BYTES];
    if !io.read(esp.first_lba, &mut bpb) {
        return Err(String::from("the ESP boot sector is unreadable"));
    }
    plan::parse_fat(&bpb, esp.first_lba)
        .ok_or_else(|| String::from("the ESP does not hold a FAT volume"))
}

fn read_esp_file(
    volume: &plan::FatVolume,
    io: &mut BootIo,
    path: &str,
    limit: usize,
) -> Result<Option<Vec<u8>>, String> {
    let Some(entry) = plan::open_path(volume, io, path) else {
        return Ok(None);
    };
    if entry.size as usize > limit {
        return Err(format!("{} is {} bytes, above the {} byte limit", path, entry.size, limit));
    }
    let mut data = Vec::new();
    data.resize(entry.size as usize, 0u8);
    plan::read_file(volume, io, &entry, &mut data)
        .map_err(|_| format!("cannot read {}", path))?;
    Ok(Some(data))
}

fn boot_dir(volume: &plan::FatVolume, io: &mut BootIo) -> Result<u32, String> {
    plan::open_dir(volume, io, "EFI/BOOT")
        .ok_or_else(|| String::from("the ESP has no EFI/BOOT directory"))
}

fn dir_name(path: &str) -> Result<[u8; 11], String> {
    let last = path.rsplit('/').next().unwrap_or(path);
    plan::short_name(last.as_bytes()).ok_or_else(|| format!("'{}' is not an 8.3 FAT name", last))
}

fn write_esp_file(
    volume: &plan::FatVolume,
    io: &mut BootIo,
    path: &str,
    data: &[u8],
) -> Result<(), String> {
    let dir = boot_dir(volume, io)?;
    let name = dir_name(path)?;
    plan::write_file(volume, io, dir, &name, data).map_err(|error| String::from(error.text()))
}

fn write_marker(volume: &plan::FatVolume, io: &mut BootIo, marker: &Marker) -> Result<(), String> {
    let mut buffer = [0u8; 256];
    let text = marker
        .encode_text(&mut buffer)
        .ok_or_else(|| String::from("the update marker does not fit its buffer"))?;
    write_esp_file(volume, io, angel_update::MARKER_PATH, text.as_bytes())
}

fn read_marker(
    volume: &plan::FatVolume,
    io: &mut BootIo,
) -> Result<Option<Vec<u8>>, String> {
    read_esp_file(volume, io, angel_update::MARKER_PATH, MARKER_LIMIT)
}

fn flush_boot_device(io: &BootIo) -> Result<(), String> {
    block::flush(io.device).map_err(|error| {
        format!(
            "cannot flush the boot device ({}); the update may not be durable",
            error.as_str()
        )
    })
}

/// Called once during a successful kernel start. A pending marker becomes
/// confirmed; the loader then keeps using KERNEL.NEW on later starts.
pub fn confirm_boot() {
    if block::boot_read_only() {
        return;
    }
    let mut io = BootIo::new();
    let volume = match open_esp(&mut io) {
        Ok(volume) => volume,
        Err(_) => return,
    };
    let Some(bytes) = (match read_marker(&volume, &mut io) {
        Ok(bytes) => bytes,
        Err(error) => {
            crate::kprintln!("[update] boot error   {}", error);
            return;
        }
    }) else {
        return;
    };
    let Some(marker) = Marker::parse(&bytes) else {
        crate::kprintln!("[update] boot warning the update marker is malformed; the loader ignored it");
        return;
    };
    if marker.state == State::Pending {
        let Some(confirmed) = angel_update::confirm_boot(Some(&bytes)) else {
            return;
        };
        match write_marker(&volume, &mut io, &confirmed) {
            Ok(()) => match flush_boot_device(&io) {
                Ok(()) => crate::kprintln!(
                    "[update] boot confirmed  KERNEL.NEW started and confirmed | key {} | sha256 {}... | attempts {}",
                    key_id_text(),
                    short_hex(&confirmed.sha256),
                    confirmed.attempts
                ),
                Err(error) => crate::kprintln!("[update] boot error   {}", error),
            },
            Err(error) => crate::kprintln!("[update] boot error   {}", error),
        }
    } else if marker.state == State::Confirmed {
        crate::kprintln!(
            "[update] boot active  KERNEL.NEW confirmed | sha256 {}...",
            short_hex(&marker.sha256)
        );
    }
}

fn short_hex(digest: &[u8; 32]) -> String {
    let full = sys_update::sha256_hex(digest);
    String::from(&full[..16])
}

fn key_id_text() -> String {
    match sys_update::update_public_key() {
        Ok(key) => key.key_id_text(),
        Err(_) => String::from("invalid"),
    }
}

fn print_usage() {
    crate::kprintln!(
        "[update] usage      update [check|status] | update apply <url>"
    );
}

fn print_status() {
    crate::kprintln!(
        "[update] key        Ed25519 minisign release key {}",
        key_id_text()
    );
    crate::kprintln!("[update] media      {}", block::media_name());
    let read_only = block::boot_read_only();
    if read_only {
        crate::kprintln!("[update] writable   no (read-only media)");
    }
    let mut io = BootIo::new();
    let volume = match open_esp(&mut io) {
        Ok(volume) => volume,
        Err(error) => {
            crate::kprintln!("[update] esp        unavailable: {}", error);
            return;
        }
    };
    if !read_only && volume.fat16 {
        crate::kprintln!("[update] writable   no (ESP is FAT16, updates need FAT32)");
    } else if !read_only {
        crate::kprintln!("[update] writable   yes");
    }
    match read_esp_file(&volume, &mut io, angel_update::KERNEL_OLD_PATH, 64 * 1024 * 1024) {
        Ok(Some(old)) => crate::kprintln!(
            "[update] current    {} | {} bytes | sha256 {}",
            angel_update::KERNEL_OLD_PATH,
            old.len(),
            short_hex(&pkg::sha256(&old))
        ),
        Ok(None) => crate::kprintln!(
            "[update] current    {} is not on the ESP",
            angel_update::KERNEL_OLD_PATH
        ),
        Err(error) => crate::kprintln!("[update] current    {}", error),
    }
    match read_esp_file(&volume, &mut io, angel_update::KERNEL_NEW_PATH, 64 * 1024 * 1024) {
        Ok(Some(new)) => crate::kprintln!(
            "[update] staged     {} | {} bytes | sha256 {}",
            angel_update::KERNEL_NEW_PATH,
            new.len(),
            short_hex(&pkg::sha256(&new))
        ),
        Ok(None) => crate::kprintln!("[update] staged     none ({} absent)", angel_update::KERNEL_NEW_PATH),
        Err(error) => crate::kprintln!("[update] staged     {}", error),
    }
    match read_marker(&volume, &mut io) {
        Ok(Some(bytes)) => match Marker::parse(&bytes) {
            Some(marker) => {
                crate::kprintln!(
                    "[update] marker     {} | attempts {}/{} | size {} | sha256 {}",
                    marker.state.text(),
                    marker.attempts,
                    angel_update::MAX_ATTEMPTS,
                    marker.size,
                    short_hex(&marker.sha256)
                );
                match marker.state {
                    State::Pending => crate::kprintln!(
                        "[update] state      update staged for the next start; reboot to apply"
                    ),
                    State::Confirmed => crate::kprintln!(
                        "[update] state      updated image confirmed and active"
                    ),
                    State::Failed => crate::kprintln!(
                        "[update] state      last update failed; the loader uses {}",
                        angel_update::KERNEL_OLD_PATH
                    ),
                }
            }
            None => crate::kprintln!(
                "[update] marker     malformed (the loader ignores it and boots {})",
                angel_update::KERNEL_OLD_PATH
            ),
        },
        Ok(None) => crate::kprintln!(
            "[update] marker     none | active image is {}",
            angel_update::KERNEL_OLD_PATH
        ),
        Err(error) => crate::kprintln!("[update] marker     {}", error),
    }
}

fn apply(url_text: &str) {
    if !users::shell_is_root() {
        crate::kprintln!(
            "[update] error      permission denied: 'update apply' requires root (try fly update apply {})",
            url_text
        );
        return;
    }
    if block::boot_read_only() {
        crate::kprintln!(
            "[update] error      read-only media ({}) cannot hold a staged update; nothing was written",
            block::media_name()
        );
        return;
    }
    let url = match pkg_net::parse_url(url_text) {
        Ok(url) => url,
        Err(error) => {
            crate::kprintln!("[update] error      {}", error);
            return;
        }
    };
    if url.path.is_empty() || url.path.ends_with('/') {
        crate::kprintln!(
            "[update] error      the URL must name a kernel image file; nothing was downloaded"
        );
        return;
    }
    let signature_url = pkg_net::Url {
        secure: url.secure,
        host: url.host.clone(),
        port: url.port,
        path: format!("{}{}", url.path, sys_update::SIGNATURE_SUFFIX),
    };
    let key = match sys_update::update_public_key() {
        Ok(key) => key,
        Err(error) => {
            crate::kprintln!(
                "[update] error      the update public key in this image is invalid: {}",
                error.text()
            );
            return;
        }
    };

    let mut fetcher = KernelFetcher;
    crate::kprintln!("[update] download   {}", url.text());
    let image = match pkg_net::download(
        &mut fetcher,
        &url,
        sys_update::MAX_IMAGE_BYTES,
        UPDATE_TIMEOUT_MS,
    ) {
        Ok(body) => body,
        Err(error) => {
            crate::kprintln!("[update] error      {}", error.text());
            return;
        }
    };
    let signature = match pkg_net::download(
        &mut fetcher,
        &signature_url,
        pkg_net::MAX_SIGNATURE_BYTES,
        UPDATE_TIMEOUT_MS,
    ) {
        Ok(body) => body,
        Err(error) => {
            crate::kprintln!("[update] refused    no usable signature at {}: {}", signature_url.text(), error.text());
            return;
        }
    };
    let signature_text = match core::str::from_utf8(&signature) {
        Ok(text) => text,
        Err(_) => {
            crate::kprintln!(
                "[update] refused    the signature from {} is not valid UTF-8; nothing was written",
                signature_url.text()
            );
            return;
        }
    };
    let verified = match sys_update::verify_image(&key, &image, signature_text) {
        Ok(verified) => verified,
        Err(error) => {
            crate::kprintln!("[update] refused    {}", error.text());
            return;
        }
    };
    crate::kprintln!(
        "[update] verified   {} | {} bytes | sha256 {} | signature {} verified | entry {:#x} | load {:#x}+{}",
        url.text(),
        verified.size,
        sys_update::sha256_hex(&verified.sha256),
        key.key_id_text(),
        verified.entry,
        verified.load_base,
        verified.load_size
    );

    let mut io = BootIo::new();
    let volume = match open_esp(&mut io) {
        Ok(volume) => volume,
        Err(error) => {
            crate::kprintln!("[update] error      {}; nothing was written", error);
            return;
        }
    };
    if volume.fat16 {
        crate::kprintln!(
            "[update] error      the ESP is FAT16; only FAT32 can hold KERNEL.NEW; nothing was written"
        );
        return;
    }
    if plan::open_dir(&volume, &mut io, "EFI/BOOT").is_none() {
        crate::kprintln!(
            "[update] error      the ESP has no EFI/BOOT directory; nothing was written"
        );
        return;
    }
    crate::kprintln!("[update] stage      writing {} ({} bytes)", angel_update::KERNEL_NEW_PATH, image.len());
    if let Err(error) = write_esp_file(&volume, &mut io, angel_update::KERNEL_NEW_PATH, &image) {
        crate::kprintln!("[update] error      {}; marker not set", error);
        return;
    }
    // Read the staged file back before the marker can point the loader at it.
    let readback = match read_esp_file(
        &volume,
        &mut io,
        angel_update::KERNEL_NEW_PATH,
        sys_update::MAX_IMAGE_BYTES,
    ) {
        Ok(Some(data)) => data,
        Ok(None) => {
            crate::kprintln!("[update] error      {} vanished after writing; marker not set", angel_update::KERNEL_NEW_PATH);
            return;
        }
        Err(error) => {
            crate::kprintln!("[update] error      readback failed: {}; marker not set", error);
            return;
        }
    };
    if readback.len() != image.len() || pkg::sha256(&readback) != verified.sha256 {
        crate::kprintln!(
            "[update] error      readback sha256 {} does not match the verified image; marker not set",
            sys_update::sha256_hex(&pkg::sha256(&readback))
        );
        return;
    }
    let marker = Marker::new_pending(verified.size as u64, verified.sha256);
    if let Err(error) = write_marker(&volume, &mut io, &marker) {
        crate::kprintln!("[update] error      cannot write {}: {}; marker not set", angel_update::MARKER_PATH, error);
        return;
    }
    if let Err(error) = flush_boot_device(&io) {
        crate::kprintln!("[update] error      {}", error);
        return;
    }
    crate::kprintln!(
        "[update] staged     {} | readback sha256 matches | {} bytes",
        angel_update::KERNEL_NEW_PATH,
        verified.size
    );
    crate::kprintln!(
        "[update] marker     pending | attempts 0/{} | sha256 {} | key {}",
        angel_update::MAX_ATTEMPTS,
        sys_update::sha256_hex(&verified.sha256),
        key.key_id_text()
    );
    crate::kprintln!(
        "[update] state      reboot to start the new image; the loader rolls back to {} if it fails",
        angel_update::KERNEL_OLD_PATH
    );
}

/// Handle the `update` shell command.
pub fn command(args: &[&str]) {
    match args {
        [] | ["check"] | ["status"] => print_status(),
        ["apply", url] => apply(url),
        ["apply"] => print_usage(),
        other => {
            crate::kprintln!("[update] error      unknown subcommand '{}'", other.first().copied().unwrap_or(""));
            print_usage();
        }
    }
}
