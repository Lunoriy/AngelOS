//! ANGEL PKG SHELL — `pkg` commands and the program search path.
//!
//! The package core in `pkg.rs` knows the format and the safety rules. This
//! module connects it to the persistent VFS, prints the command output, and
//! resolves an unknown shell command through the installed package
//! directories under `/usr/pkgs/<name>/<version>/`.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use crate::browser::tcp::Wire;
use crate::{browser, pkg, pkg_net, user, users, vfs};

struct VfsVolume {
    creds: crate::permissions::Credentials,
}

impl VfsVolume {
    fn for_shell() -> Self {
        Self {
            creds: users::shell_credentials(),
        }
    }
}

impl pkg::Volume for VfsVolume {
    fn read(&mut self, path: &str) -> Result<Vec<u8>, String> {
        vfs::read_file_as(path, self.creds).map_err(|error| String::from(error.message))
    }

    fn write(&mut self, path: &str, data: &[u8]) -> Result<(), String> {
        let mode = if path.ends_with("/manifest") {
            0o644
        } else if path.contains("/.staging-") {
            0o755
        } else {
            0o644
        };
        let result = if vfs::stat_as(path, self.creds).is_ok() {
            vfs::write_file_as(path, data, self.creds)
        } else {
            vfs::create_file_mode_as(path, data, self.creds, mode)
        };
        result.map(|_| ()).map_err(|error| String::from(error.message))
    }

    fn remove(&mut self, path: &str) -> Result<(), String> {
        vfs::unlink_as(path, self.creds).map_err(|error| String::from(error.message))
    }

    fn mkdir(&mut self, path: &str) -> Result<(), String> {
        vfs::mkdir_as(path, self.creds)
            .map(|_| ())
            .map_err(|error| String::from(error.message))
    }

    fn rmdir(&mut self, path: &str) -> Result<(), String> {
        vfs::rmdir_as(path, self.creds).map_err(|error| String::from(error.message))
    }

    fn list(&mut self, path: &str) -> Result<Vec<pkg::VolumeEntry>, String> {
        vfs::list_as(path, self.creds)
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
            .map_err(|error| String::from(error.message))
    }

    fn exists(&mut self, path: &str) -> bool {
        vfs::stat_as(path, self.creds).is_ok()
    }

    fn is_dir(&mut self, path: &str) -> bool {
        vfs::stat_as(path, self.creds)
            .map(|entry| entry.is_dir())
            .unwrap_or(false)
    }

    fn rename(&mut self, from: &str, to: &str) -> Result<(), String> {
        vfs::rename_as(from, to, self.creds).map_err(|error| String::from(error.message))
    }

    fn max_file_bytes(&self) -> usize {
        vfs::FILE_CONTENT_MAX
    }
}

const ARP_BUDGET_MS: u64 = 1_500;
const LOCAL_PORT_BASE: u16 = 49152;

fn tcp_error_text(error: browser::tcp::TcpError) -> &'static str {
    match error {
        browser::tcp::TcpError::SendFailed => "the NIC refused the frame",
        browser::tcp::TcpError::Reset => "the peer reset the connection",
        browser::tcp::TcpError::ConnectTimeout => "no answer to the TCP handshake",
        browser::tcp::TcpError::Timeout => "the peer stopped sending",
        browser::tcp::TcpError::TooLarge => "the response is larger than the TCP client keeps",
    }
}

struct KernelFetcher;

impl pkg_net::Fetcher for KernelFetcher {
    fn fetch(
        &mut self,
        url: &pkg_net::Url,
        max_bytes: usize,
        timeout_ms: u64,
    ) -> Result<Vec<u8>, pkg_net::FetchError> {
        if !crate::net::ready() {
            return Err(pkg_net::FetchError::NoNetwork);
        }
        let peer = browser::netwire::resolve(&url.host).map_err(|error| {
            pkg_net::FetchError::Network(format!(
                "cannot resolve '{}': {}; nothing was downloaded",
                url.host,
                error.as_str()
            ))
        })?;
        let next_hop = crate::net::route(peer);
        let Some(mac) = crate::net::resolve(next_hop, ARP_BUDGET_MS) else {
            return Err(pkg_net::FetchError::Network(format!(
                "next hop {} did not answer ARP within {} ms; nothing was downloaded",
                crate::net::ip_text(next_hop),
                ARP_BUDGET_MS
            )));
        };
        let mut wire = browser::netwire::KernelWire::new(peer, mac);
        let local_port = LOCAL_PORT_BASE.wrapping_add((wire.now_ms() & 0x3FFF) as u16);
        if url.secure {
            let mut connection =
                browser::tcp::Connection::open(wire, peer, url.port, local_port, timeout_ms)
                    .map_err(|error| {
                        pkg_net::FetchError::Network(format!(
                            "cannot open {}: {}; nothing was downloaded",
                            url.text(),
                            tcp_error_text(error)
                        ))
                    })?;
            let mut random = [0u8; 32];
            let mut private = [0u8; 32];
            if !browser::entropy(&mut random) || !browser::entropy(&mut private) {
                return Err(pkg_net::FetchError::Network(String::from(
                    "the CPU refused to produce random bytes for the TLS handshake; nothing was downloaded",
                )));
            }
            let now = crate::clock::trusted_now();
            let mut client = browser::tls::Client::new(&url.host, random, private);
            client
                .connect(
                    &mut connection,
                    now.map(|time| time.unix()),
                    browser::trust_store::ROOTS,
                )
                .map_err(|error| match error {
                    browser::tls::TlsError::Io => pkg_net::FetchError::Stall,
                    other => pkg_net::FetchError::Network(format!(
                        "TLS to {} failed: {}; nothing was downloaded",
                        url.text(),
                        other.text()
                    )),
                })?;
            let response = client
                .get(
                    &mut connection,
                    &url.path,
                    &|bytes| pkg_net::response_complete(bytes, max_bytes),
                    max_bytes,
                )
                .map_err(|error| match error {
                    browser::tls::TlsError::Io => pkg_net::FetchError::Stall,
                    other => pkg_net::FetchError::Network(format!(
                        "TLS to {} failed: {}; nothing was downloaded",
                        url.text(),
                        other.text()
                    )),
                })?;
            connection.close();
            Ok(response)
        } else {
            let request = format!(
                "GET {} HTTP/1.0\r\nHost: {}\r\nUser-Agent: AngelOS-Pkg/0.1\r\nAccept: */*\r\nConnection: close\r\n\r\n",
                url.path,
                url.host_header()
            );
            browser::tcp::get(
                &mut wire,
                peer,
                url.port,
                local_port,
                request.as_bytes(),
                timeout_ms,
                &|bytes| pkg_net::response_complete(bytes, max_bytes),
            )
            .map_err(|error| match error {
                browser::tcp::TcpError::Timeout | browser::tcp::TcpError::ConnectTimeout => {
                    pkg_net::FetchError::Timeout
                }
                browser::tcp::TcpError::TooLarge => {
                    pkg_net::FetchError::TooLarge { limit: max_bytes }
                }
                other => pkg_net::FetchError::Network(format!(
                    "cannot fetch {}: {}; nothing was downloaded",
                    url.text(),
                    tcp_error_text(other)
                )),
            })
        }
    }

    fn now_ms(&mut self) -> u64 {
        crate::net::now_ms()
    }
}

fn read_yes() -> bool {
    let mut line = String::new();
    loop {
        let byte = crate::input::read_byte();
        match byte {
            b'\r' | b'\n' => {
                crate::kprintln!();
                break;
            }
            8 | 127 => {
                if line.pop().is_some() {
                    crate::kprint!("\x08 \x08");
                }
            }
            byte if (0x20..0x7f).contains(&byte) => {
                if line.len() < 16 {
                    line.push(byte as char);
                    crate::kprint!("{}", byte as char);
                }
            }
            _ => {}
        }
    }
    line.trim() == "yes"
}

struct ShellConfirmer;

impl pkg_net::Prompter for ShellConfirmer {
    fn confirm_unsigned_index(&mut self, mirror: &pkg_net::Mirror, key_id: &str) -> bool {
        crate::kprintln!(
            "[pkg] warning    the index at {} is not signed (no index.minisig on the mirror)",
            mirror.index_url().text()
        );
        crate::kprintln!(
            "[pkg] warning    the release key in this image is {}; an unsigned index cannot be checked against it",
            key_id
        );
        crate::kprintln!(
            "[pkg] warning    the key is compiled into the kernel image; without a signed boot chain the machine cannot prove the image itself was not replaced"
        );
        crate::kprint!("[pkg] confirm    type yes and press Enter to accept this unsigned index: ");
        let accepted = read_yes();
        if accepted {
            crate::kprintln!(
                "[pkg] warning    accepted an UNSIGNED index after confirmation; this is not a verified download"
            );
        } else {
            crate::kprintln!(
                "[pkg] refused    the unsigned index was not confirmed; nothing was written"
            );
        }
        accepted
    }
}

fn load_mirror() -> Result<Option<pkg_net::Mirror>, String> {
    let bytes = match vfs::read_file_as(pkg_net::CONFIG_PATH, users::shell_credentials()) {
        Ok(bytes) => bytes,
        Err(error) => {
            if vfs::stat_as(pkg_net::CONFIG_PATH, users::shell_credentials()).is_ok() {
                return Err(format!(
                    "cannot read {}: {}",
                    pkg_net::CONFIG_PATH, error.message
                ));
            }
            return Ok(None);
        }
    };
    let text = core::str::from_utf8(&bytes)
        .map_err(|_| format!("{} is not valid UTF-8", pkg_net::CONFIG_PATH))?;
    pkg_net::parse_config(text)
}

fn print_install(outcome: &pkg_net::InstallOutcome) {
    let installed = &outcome.installed;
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
    if outcome.from_mirror {
        if let Some(mirror) = &outcome.mirror {
            crate::kprintln!("[pkg] mirror     {}", mirror);
        }
        if outcome.index_signed {
            crate::kprintln!(
                "[pkg] signed     index signature verified with the release key in this image"
            );
        }
        if outcome.package_signed {
            crate::kprintln!("[pkg] signed     package signature verified");
        } else {
            crate::kprintln!(
                "[pkg] signature  no package signature on the mirror (the signed index still pins its sha256)"
            );
        }
        if let Some(warning) = &outcome.warning {
            crate::kprintln!("[pkg] warning    {}", warning);
        }
        crate::kprintln!("[pkg] transfer   {}", outcome.transfer.summary());
    }
}

fn print_error(error: &str) {
    crate::kprintln!("[pkg] error      {}", error);
}

fn print_usage() {
    crate::kprintln!(
        "[pkg] usage      pkg [list|available|update|install <name> [version]|remove <name>|info <name>]"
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
                        crate::kprintln!("[pkg] package    {} {}", package.name, package.version);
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
        "update" => {
            if let Err(error) = pkg::authorize(users::shell_is_root(), "update") {
                print_error(&error);
                return;
            }
            let mirror = match load_mirror() {
                Ok(Some(mirror)) => mirror,
                Ok(None) => {
                    print_error(&pkg_net::NetError::NoMirror.text());
                    return;
                }
                Err(error) => {
                    print_error(&error);
                    return;
                }
            };
            let key = match pkg_net::release_public_key() {
                Ok(key) => key,
                Err(error) => {
                    print_error(&format!(
                        "the release public key in this image is invalid: {}",
                        error.text()
                    ));
                    return;
                }
            };
            let mut fetcher = KernelFetcher;
            let mut confirmer = ShellConfirmer;
            match pkg_net::update(&mut volume, &mut fetcher, &mirror, &key, &mut confirmer) {
                Ok(outcome) => {
                    crate::kprintln!(
                        "[pkg] index      {} package(s) from {} written to {}",
                        outcome.entries,
                        outcome.index_url,
                        pkg::INDEX_PATH
                    );
                    if outcome.index_signed {
                        crate::kprintln!(
                            "[pkg] signed     index verified with release key {}",
                            key.key_id_text()
                        );
                    }
                    if let Some(warning) = &outcome.warning {
                        crate::kprintln!("[pkg] warning    {}", warning);
                    }
                    crate::kprintln!("[pkg] transfer   {}", outcome.transfer.summary());
                }
                Err(error) => print_error(&error.text()),
            }
        }
        "install" => {
            let Some(name) = rest.first().copied() else {
                print_usage();
                return;
            };
            let version = rest.get(1).copied();
            let mirror = match load_mirror() {
                Ok(mirror) => mirror,
                Err(error) => {
                    print_error(&error);
                    return;
                }
            };
            let result = match mirror {
                Some(mirror) => {
                    let key = match pkg_net::release_public_key() {
                        Ok(key) => key,
                        Err(error) => {
                            print_error(&format!(
                                "the release public key in this image is invalid: {}",
                                error.text()
                            ));
                            return;
                        }
                    };
                    let mut fetcher = KernelFetcher;
                    let mut confirmer = ShellConfirmer;
                    pkg_net::install(
                        &mut volume,
                        &mut fetcher,
                        &mirror,
                        &key,
                        &mut confirmer,
                        name,
                        version,
                        users::shell_is_root(),
                    )
                    .map_err(|error| error.text())
                }
                None => pkg::install(&mut volume, name, version, users::shell_is_root()).map(
                    |installed| pkg_net::InstallOutcome {
                        installed,
                        from_mirror: false,
                        mirror: None,
                        index_signed: false,
                        package_signed: false,
                        warning: None,
                        transfer: pkg_net::Transfer::new(0, 0),
                    },
                ),
            };
            match result {
                Ok(outcome) => print_install(&outcome),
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
