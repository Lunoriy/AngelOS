fn manager_list(class: u8, subclass: Option<u8>, label: &str) {
    let mut found = false;
    for index in 0..pci::info().devices {
        let Some(device) = pci::device(index) else {
            break;
        };
        if device.class != class || !subclass.map_or(true, |value| device.subclass == value) {
            continue;
        }
        found = true;
        crate::kprintln!(
            "[pm] {:<10} {:02x}:{:02x}.{} {:04x}:{:04x} | driver: none",
            label,
            device.bus,
            device.device,
            device.function,
            device.vendor,
            device.device_id
        );
    }
    if !found {
        crate::kprintln!("[pm] {:<10} no controller", label);
    }
}

fn print_manager() {
    let pci_report = pci::info();
    let disk = ahci::info();
    let bt = bluetooth::info();
    let screen = splash::info();
    crate::kprintln!("\x1b[1mANGEL PORT MANAGER\x1b[0m  inventory + driver boundaries");
    crate::kprintln!(
        "[pm] pci        {} devices | {} functions | read-only ECAM",
        pci_report.devices, pci_report.functions
    );
    crate::kprintln!(
        "[pm] network    {} controller | e1000 driver: {} | TCP/UDP sockets: yes | IPv6: no",
        manager_count(0x02, None),
        if net::ready() { "up" } else { "not ready" }
    );
    crate::kprintln!(
        "[pm] bluetooth  HCI COM2 initialized={} | radio: no",
        yes(bt.initialized)
    );
    if disk.found {
        crate::kprintln!(
            "[pm] disk       AHCI read/write | port {} | sector0={}",
            disk.port,
            yes(disk.sector_read)
        );
    } else {
        crate::kprintln!("[pm] disk       unavailable | {}", disk.error);
    }
    let nvme = nvme::info();
    if nvme.initialized {
        crate::kprintln!(
            "[pm] nvme       read/write | namespace {} blocks x {} B | read0={}",
            nvme.namespace_size, nvme.lba_size, yes(nvme.read_ok)
        );
    } else {
        crate::kprintln!("[pm] nvme       unavailable | {}", nvme.error);
    }
    let usb = xhci::info();
    crate::kprintln!(
        "[pm] usb        {} controller | xHCI driver: {} | keyboard: {} | hot-plug: yes | hubs: no",
        manager_count(0x0C, Some(0x03)),
        if usb.running {
            "running"
        } else if usb.found {
            "found, not running"
        } else {
            "none found"
        },
        yes(usb.keyboard)
    );
    if screen.valid {
        crate::kprintln!(
            "[pm] display    GOP {}x{} {} | {} PCI controller | GPU: none",
            screen.width,
            screen.height,
            screen.format_name(),
            manager_count(0x03, None)
        );
    } else {
        crate::kprintln!("[pm] display    GOP unavailable | GPU: none");
    }
    crate::kprintln!("[pm] hdmi/dp    no connector manager | no EDID | GOP framebuffer only");
    crate::kprintln!(
        "[pm] boundary   e1000 and xHCI are implemented; missing: USB hubs, HDMI/DP connector managers, GPU driver"
    );
}

fn manager_network() {
    crate::kprintln!("\x1b[1mANGEL PORT MANAGER\x1b[0m — NETWORK");
    manager_list(0x02, None, "network");
    crate::kprintln!(
        "[pm] boundary   e1000 driver: RX/TX, ARP, IPv4, ICMP, UDP, DNS, DHCP, TCP, sockets | missing: IPv6"
    );
}

fn manager_usb() {
    crate::kprintln!("\x1b[1mANGEL PORT MANAGER\x1b[0m — USB");
    manager_list(0x0C, Some(0x03), "usb");
    crate::kprintln!(
        "[pm] boundary   xHCI driver: root port hot-plug, HID boot keyboard/mouse and mass storage, polled | missing: USB hubs, SuperSpeed streams, suspend"
    );
}

fn manager_display() {
    let screen = splash::info();
    crate::kprintln!("\x1b[1mANGEL PORT MANAGER\x1b[0m — DISPLAY / HDMI / DISPLAYPORT");
    manager_list(0x03, None, "display");
    if screen.valid {
        crate::kprintln!(
            "[pm] output     GOP {}x{} stride {} | {}",
            screen.width,
            screen.height,
            screen.stride,
            screen.format_name()
        );
    } else {
        crate::kprintln!("[pm] output     GOP unavailable");
    }
    crate::kprintln!("[pm] hdmi/dp    no connector manager | no EDID/DDC | no DP AUX/HDMI infoframe path");
    crate::kprintln!("[pm] boundary   no GPU/modesetting driver; firmware GOP remains the only output");
}

fn manager_hdmi() {
    crate::kprintln!("\x1b[1mANGEL PORT MANAGER\x1b[0m — HDMI / DISPLAYPORT");
    crate::kprintln!("[pm] hdmi/dp    no connector manager | no EDID/DDC | no DP AUX/HDMI infoframe path");
    crate::kprintln!("[pm] boundary   no GPU driver, no connector discovery, no hotplug or mode change");
}

fn command_manager(args: &[&str]) {
    match args.first().copied().unwrap_or("") {
        "" | "info" | "ports" => print_manager(),
        "network" | "net" => manager_network(),
        "bluetooth" | "bt" => {
            print_bluetooth();
            crate::kprintln!("[pm] radio      no (HCI transport only)");
        }
        "disk" | "storage" => {
            print_ahci();
            print_nvme();
            crate::kprintln!("[pm] boundary   AHCI+NVMe sector I/O via block layer; no AngelFS yet");
        }
        "nvme" => {
            print_nvme();
            crate::kprintln!("[pm] boundary   NVMe 512-byte read/write/flush; explicit write test only");
        }
        "usb" => manager_usb(),
        "display" => manager_display(),
        "hdmi" | "displayport" | "dp" => manager_hdmi(),
        other => crate::kprintln!("[pm] usage       manager [info|network|bluetooth|disk|nvme|usb|display|hdmi|displayport]  (got '{}')", other),
    }
}

fn nvme_text(bytes: &[u8]) -> &str {
    core::str::from_utf8(bytes).unwrap_or("?").trim_end()
}

fn print_nvme() {
    let report = nvme::info();
    crate::kprintln!("\x1b[1mANGEL NVME\x1b[0m  controller/namespace block path");
    if !report.found {
        crate::kprintln!("[nvme] controller  unavailable: {}", report.error);
        return;
    }
    crate::kprintln!(
        "[nvme] controller  BAR0={:#x} | version {:#x} | CAP={:#x} | maxq {} | dstrd {}",
        report.bar, report.version, report.cap, report.max_queue, report.dstrd
    );
    if !report.initialized {
        crate::kprintln!("[nvme] state       not initialised: {}", report.error);
        if report.status != 0 {
            crate::kprintln!("[nvme] status      {:#06x}", report.status);
        }
        return;
    }
    crate::kprintln!(
        "[nvme] model       '{}' | serial '{}'",
        nvme_text(&report.model),
        nvme_text(&report.serial)
    );
    crate::kprintln!(
        "[nvme] namespace   {} blocks x {} B | {} MiB",
        report.namespace_size,
        report.lba_size,
        report.namespace_size.saturating_mul(report.lba_size as u64) / (1024 * 1024)
    );
    if report.read_ok {
        crate::kprintln!(
            "[nvme] read        LBA 0 | {} bytes | status {:#06x} | first {:02x} {:02x} {:02x} {:02x} ({})",
            report.read_bytes,
            report.read_status,
            report.first_bytes[0],
            report.first_bytes[1],
            report.first_bytes[2],
            report.first_bytes[3],
            nvme_text(&report.first_bytes)
        );
    } else {
        crate::kprintln!("[nvme] read        FAILED: {}", report.error);
    }
}

fn command_nvme(args: &[&str]) {
    match args.first().copied().unwrap_or("") {
        "" | "info" => print_nvme(),
        "test" | "read" => {
            let ok = nvme::init();
            crate::block::invalidate(crate::block::Device::Nvme);
            print_nvme();
            crate::kprintln!(
                "[nvme] self-test  read-only LBA-0 path: {}",
                status(ok.read_ok)
            );
            let mut sector = [0u8; crate::block::SECTOR_BYTES];
            match crate::block::read(crate::block::Device::Nvme, 0, &mut sector) {
                Ok(()) => crate::kprintln!(
                    "[block] nvme read  LBA 0 | {} bytes | first {:02x} {:02x} {:02x} {:02x}",
                    crate::block::SECTOR_BYTES,
                    sector[0],
                    sector[1],
                    sector[2],
                    sector[3]
                ),
                Err(error) => crate::kprintln!(
                    "[block] nvme read  LBA 0 FAILED: {}",
                    error.as_str()
                ),
            }
        }
        "write" => {
            let ok = nvme::init();
            crate::block::invalidate(crate::block::Device::Nvme);
            print_nvme();
            let report = nvme::write_test();
            crate::block::invalidate(crate::block::Device::Nvme);
            crate::kprintln!(
                "[nvme] write      LBA 1 | 512 bytes | write {:#06x} flush {:#06x} read {:#06x} | mismatches {}",
                report.write_status,
                report.flush_status,
                report.read_status,
                report.mismatches
            );
            crate::kprintln!(
                "[nvme] self-test  write/readback LBA 1: {} ({})",
                status(report.ok),
                report.error
            );
            let mut sector = [0u8; crate::block::SECTOR_BYTES];
            let verified = crate::block::read(crate::block::Device::Nvme, 1, &mut sector).is_ok()
                && sector.starts_with(b"ANGEL-BLOCK-WRITE");
            crate::block::invalidate(crate::block::Device::Nvme);
            crate::kprintln!(
                "[block] nvme write LBA 1 | 512 bytes | readback {}",
                status(verified)
            );
            let _ = ok;
        }
        other => crate::kprintln!("[nvme] usage       nvme [info|test|write]  (got '{}')", other),
    }
}

fn block_device_name(device: crate::block::Device) -> &'static str {
    match device {
        crate::block::Device::Ahci => "ahci",
        crate::block::Device::Nvme => "nvme",
        crate::block::Device::Cd => "cd",
        crate::block::Device::Usb => "usb",
    }
}

fn command_block(args: &[&str]) {
    match args.first().copied().unwrap_or("") {
        "" | "info" => {
            crate::kprintln!("\x1b[1mANGEL BLOCK\x1b[0m  synchronous 512-byte sector layer");
            for device in [
                crate::block::Device::Ahci,
                crate::block::Device::Nvme,
                crate::block::Device::Cd,
                crate::block::Device::Usb,
            ] {
                let report = crate::block::info(device);
                if report.available {
                    if report.sectors == 0 {
                        crate::kprintln!(
                            "[block] device    {} | available yes | sector {} B | sectors unknown | {}",
                            block_device_name(device),
                            report.sector_size,
                            report.error
                        );
                    } else {
                        crate::kprintln!(
                            "[block] device    {} | available yes | sector {} B | sectors {} | {}",
                            block_device_name(device),
                            report.sector_size,
                            report.sectors,
                            report.error
                        );
                    }
                } else {
                    crate::kprintln!(
                        "[block] device    {} | available no | sector {} B | {}",
                        block_device_name(device),
                        report.sector_size,
                        report.error
                    );
                }
            }
        }
        "stats" => {
            let stats = crate::block::stats();
            let dma = crate::dma::stats();
            crate::kprintln!(
                "[block] stats      reads {} | writes {} | flushes {} | cache hit {} miss {} evict {}",
                stats.reads,
                stats.writes,
                stats.flushes,
                stats.cache_hits,
                stats.cache_misses,
                stats.cache_evictions
            );
            crate::kprintln!(
                "[block] stats      errors {} | invalidations {} | last '{}' | dma used {}/{}",
                stats.errors,
                stats.invalidations,
                crate::block::last_error().as_str(),
                dma.used,
                crate::dma::SLOTS
            );
        }
        "queue" => {
            let queue = crate::block::queue_info();
            crate::kprintln!(
                "[block] queue      software depth {} | nvme io depth {} | async no",
                queue.software_depth,
                queue.nvme_io_depth
            );
            crate::kprintln!(
                "[block] boundary   synchronous polling; one request gate; no retry/queue manager"
            );
        }
        "test" => {
            let (checks, failures) = crate::block::self_test();
            let dma = crate::dma::stats();
            crate::kprintln!(
                "[block] cache      invalidate/read/read hit/miss path; {} DMA pages",
                crate::dma::SLOTS
            );
            crate::kprintln!(
                "[block] dma        acquires {} releases {} exhausted {} used {}/{}",
                dma.acquires,
                dma.releases,
                dma.exhausted,
                dma.used,
                crate::dma::SLOTS
            );
            crate::kprintln!(
                "[block] self-test  {} checks, {} failures: {}",
                checks,
                failures,
                status(failures == 0)
            );
        }
        other => crate::kprintln!("[block] usage     block [info|stats|queue|test]  (got '{}')", other),
    }
}


fn print_usb_devices() {
    let devices = crate::xhci::devices();
    let mut found = 0usize;
    let mut index = 0usize;
    while index < devices.len() {
        let device = devices[index];
        if device.used {
            found += 1;
            crate::kprintln!(
                "[usb] dev {}        port {} | slot {} | class {} | state {}",
                device.device,
                device.port,
                device.slot,
                device.class,
                device.state
            );
        }
        index += 1;
    }
    if found == 0 {
        crate::kprintln!("[usb] devices     no USB device tracked");
    }
}

fn command_usbdev(args: &[&str]) {
    match args.first().copied().unwrap_or("") {
        "" | "info" => print_usb_devices(),
        other => crate::kprintln!("[usb] usage       usbdev [info]  (got '{}')", other),
    }
}

fn command_usb(args: &[&str]) {
    match args.first().copied().unwrap_or("") {
        "" | "info" => {
            print_usb_devices();
            let sticks = crate::xhci::usb_storage::all();
            let mut found = 0usize;
            let mut index = 0usize;
            while index < sticks.len() {
                let stick = sticks[index];
                if stick.present {
                    found += 1;
                    let vendor =
                        core::str::from_utf8(crate::xhci::usb_msc::trimmed(&stick.vendor)).unwrap_or("?");
                    let product =
                        core::str::from_utf8(crate::xhci::usb_msc::trimmed(&stick.product)).unwrap_or("?");
                    let revision = core::str::from_utf8(crate::xhci::usb_msc::trimmed(&stick.revision))
                        .unwrap_or("?");
                    crate::kprintln!(
                        "[usb] stick {}     {} {} rev {} | port {} | slot {} | state {} ({})",
                        index,
                        vendor,
                        product,
                        revision,
                        stick.port,
                        stick.slot,
                        stick.state,
                        stick.error
                    );
                    if stick.ready {
                        crate::kprintln!(
                            "[usb] size  {}     {} MiB | {} sectors x {} bytes | LUN {} of {} | device {}",
                            index,
                            stick.sectors * stick.block_bytes as u64 / (1024 * 1024),
                            stick.sectors,
                            stick.block_bytes,
                            stick.lun,
                            stick.max_lun,
                            index
                        );
                    }
                }
                index += 1;
            }
            if found == 0 {
                crate::kprintln!("[usb] storage     no USB mass storage device found");
                return;
            }
            match crate::xhci::usb_mount::info() {
                Some(mount) => crate::kprintln!(
                    "[usb] mount       first entry LBA {}..{} | {} | FAT32 at LBA {} | {} clusters of {} sectors | mounted at {}",
                    mount.first_lba,
                    mount.last_lba,
                    mount.kind,
                    mount.fat_lba,
                    mount.clusters,
                    mount.sectors_per_cluster,
                    crate::xhci::usb_mount::MOUNT_POINT
                ),
                None => crate::kprintln!(
                    "[usb] mount       {} (run 'mount usb' for the first partition at {})",
                    crate::xhci::usb_mount::last_error(),
                    crate::xhci::usb_mount::MOUNT_POINT
                ),
            }
        }
        other => crate::kprintln!("[usb] usage       usb [info]  (got '{}')", other),
    }
}


fn command_mount(args: &[&str]) {
    match args.first().copied().unwrap_or("") {
        "usb" => match crate::xhci::usb_mount::mount() {
            Ok(info) => {
                crate::kprintln!(
                    "[ mount ] usb       partition LBA {}..{} | {} | FAT32 at {} | {} clusters of {} sectors",
                    info.first_lba,
                    info.last_lba,
                    info.kind,
                    info.fat_lba,
                    info.clusters,
                    info.sectors_per_cluster
                );
                crate::kprintln!(
                    "[ mount ] usb       readable at {} (read only): try 'ls {}' and 'cat {}/NAME.TXT'",
                    crate::xhci::usb_mount::MOUNT_POINT,
                    crate::xhci::usb_mount::MOUNT_POINT,
                    crate::xhci::usb_mount::MOUNT_POINT
                );
            }
            Err(error) => crate::kprintln!("[ mount ] error     mount usb: {}", error),
        },
        "" => crate::kprintln!("[ mount ] usage     mount usb  (read-only FAT32 at /usb)"),
        other => crate::kprintln!("[ mount ] usage     mount usb  (got '{}')", other),
    }
}
