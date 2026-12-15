//! ANGEL PKG SHELL — `pkg` commands and the program search path.
//!
//! The package core in `pkg.rs` knows the format and the safety rules. This
//! module connects it to the persistent VFS, prints the command output, and
//! resolves an unknown shell command through the installed package
//! directories under `/usr/pkgs/<name>/<version>/`.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use crate::{pkg, user, users, vfs};

struct VfsVolume {
    uid: u32,
    gid: u32,
}

impl VfsVolume {
    fn for_shell() -> Self {
        Self {
            uid: users::shell_uid(),
            gid: users::shell_gid(),
        }
    }
}

impl pkg::Volume for VfsVolume {
    fn read(&mut self, path: &str) -> Result<Vec<u8>, String> {
        vfs::read_file(path, self.uid, self.gid).map_err(String::from)
    }

    fn write(&mut self, path: &str, data: &[u8]) -> Result<(), String> {
        let result = if vfs::stat(path).is_some() {
            vfs::write_file(path, data, self.uid, self.gid)
        } else {
            vfs::create_file(path, data, self.uid, self.gid)
        };
        result.map(|_| ()).map_err(String::from)
    }

    fn remove(&mut self, path: &str) -> Result<(), String> {
        vfs::unlink(path, self.uid, self.gid).map_err(String::from)
    }

    fn mkdir(&mut self, path: &str) -> Result<(), String> {
        vfs::mkdir(path, self.uid, self.gid)
            .map(|_| ())
            .map_err(String::from)
    }

    fn rmdir(&mut self, path: &str) -> Result<(), String> {
        vfs::rmdir(path, self.uid, self.gid).map_err(String::from)
    }

    fn list(&mut self, path: &str) -> Result<Vec<pkg::VolumeEntry>, String> {
        vfs::list(path, self.uid, self.gid)
            .map(|entries| {
                entries
                    .into_iter()
                    .map(|entry| {
                        let is_dir = entry.is_dir();
                        pkg::VolumeEntry {
                            name: entry.name,
                            is_dir,
                        }
                    })
                    .collect()
            })
            .map_err(String::from)
    }

    fn exists(&mut self, path: &str) -> bool {
        vfs::stat(path).is_some()
    }

    fn is_dir(&mut self, path: &str) -> bool {
        vfs::stat(path).map(|entry| entry.is_dir()).unwrap_or(false)
    }

    fn rename(&mut self, from: &str, to: &str) -> Result<(), String> {
        vfs::rename(from, to, self.uid, self.gid).map_err(String::from)
    }

    fn max_file_bytes(&self) -> usize {
        vfs::FILE_CONTENT_MAX
    }
}

fn print_error(error: &str) {
    crate::kprintln!("\x1b[38;5;203m[pkg] error      {}\x1b[0m", error);
}

fn print_usage() {
    crate::kprintln!(
        "[pkg] usage      pkg [list|available|install <name> [version]|remove <name>|info <name>]"
    );
}

fn join_list(items: &[String]) -> String {
    if items.is_empty() {
        return String::from("none");
    }
    let mut text = String::new();
    for (index, item) in items.iter().enumerate() {
        if index > 0 {
            text.push_str(", ");
        }
        text.push_str(item);
    }
    text
}

/// Handle the `pkg` shell command.
pub fn command(args: &[&str]) {
    let mut volume = VfsVolume::for_shell();
    let subcommand = args.first().copied().unwrap_or("");
    let rest = if args.is_empty() { args } else { &args[1..] };
    match subcommand {
        "" | "help" => print_usage(),
        "list" => match pkg::installed_packages(&mut volume) {
            Ok(packages) => {
                if packages.is_empty() {
                    crate::kprintln!("[pkg] list       no packages installed");
                } else {
                    crate::kprintln!("[pkg] list       {} installed package(s)", packages.len());
                    for package in &packages {
                        crate::kprintln!(
                            "[pkg] package    {} {}",
                            package.name,
                            package.version
                        );
                    }
                }
            }
            Err(error) => print_error(&error),
        },
        "available" => match pkg::available(&mut volume) {
            Ok(entries) => {
                if entries.is_empty() {
                    crate::kprintln!(
                        "[pkg] available  no packages offered by {}",
                        pkg::INDEX_PATH
                    );
                } else {
                    crate::kprintln!(
                        "[pkg] available  {} package(s) in {}",
                        entries.len(),
                        pkg::INDEX_PATH
                    );
                    for entry in &entries {
                        crate::kprintln!(
                            "[pkg] package    {} {} | {} bytes | sha256 {}",
                            entry.name,
                            entry.version,
                            entry.size,
                            entry.sha256
                        );
                    }
                }
            }
            Err(error) => print_error(&error),
        },
        "install" => {
            let Some(name) = rest.first().copied() else {
                print_usage();
                return;
            };
            let version = rest.get(1).copied();
            match pkg::install(&mut volume, name, version, users::shell_is_root()) {
                Ok(installed) => {
                    let directory = format!(
                        "{}/{}/{}",
                        pkg::INSTALL_ROOT,
                        installed.name,
                        installed.version
                    );
                    crate::kprintln!(
                        "[pkg] install    {} {} | files: {} | installed in {}",
                        installed.name,
                        installed.version,
                        join_list(&installed.files),
                        directory
                    );
                    if let Some(program) = installed.files.first() {
                        crate::kprintln!(
                            "[pkg] path       {} added to the program search path (run '{}')",
                            directory,
                            program
                        );
                    }
                }
                Err(error) => print_error(&error),
            }
        }
        "remove" => {
            let Some(name) = rest.first().copied() else {
                print_usage();
                return;
            };
            match pkg::remove(&mut volume, name, users::shell_is_root()) {
                Ok(removed) => {
                    for package in &removed {
                        crate::kprintln!(
                            "[pkg] remove     {} {} | removed from {}/{}/{}",
                            package.name,
                            package.version,
                            pkg::INSTALL_ROOT,
                            package.name,
                            package.version
                        );
                    }
                }
                Err(error) => print_error(&error),
            }
        }
        "info" => {
            let Some(name) = rest.first().copied() else {
                print_usage();
                return;
            };
            match pkg::info(&mut volume, name) {
                Ok(report) => {
                    crate::kprintln!("[pkg] info       {}", name);
                    for entry in &report.index {
                        crate::kprintln!(
                            "[pkg] index      {} {} | {} bytes | sha256 {}",
                            entry.name,
                            entry.version,
                            entry.size,
                            entry.sha256
                        );
                    }
                    for package in &report.installed {
                        crate::kprintln!(
                            "[pkg] installed  {} {} | depends: {} | files: {} | path {}/{}/{}",
                            package.name,
                            package.version,
                            join_list(&package.depends),
                            join_list(&package.files),
                            pkg::INSTALL_ROOT,
                            package.name,
                            package.version
                        );
                    }
                }
                Err(error) => print_error(&error),
            }
        }
        other => {
            crate::kprintln!("[pkg] error      unknown subcommand '{}'", other);
            print_usage();
        }
    }
}

/// Resolve an unknown shell command through the program search path and run
/// it. Returns `true` when an installed package provides the command, so the
/// shell does not print "command not found".
pub fn run_if_installed(command: &str, args: &[&str]) -> bool {
    let mut volume = VfsVolume::for_shell();
    match pkg::find_program(&mut volume, command) {
        Ok(Some(hit)) => {
            let mut argv: Vec<&[u8]> = Vec::with_capacity(args.len() + 1);
            argv.push(command.as_bytes());
            for argument in args {
                argv.push(argument.as_bytes());
            }
            let _ = user::run_file_as(
                &hit.path,
                command,
                users::shell_uid(),
                users::shell_gid(),
                &argv,
                &[],
            );
            true
        }
        Ok(None) => false,
        Err(error) => {
            print_error(&error);
            true
        }
    }
}
