fn print_history() {
    let shell = shell_ref();
    if shell.history_count == 0 {
        crate::kprintln!("[angel] history is empty");
        return;
    }
    for slot in 0..shell.history_count {
        let text = core::str::from_utf8(&shell.history[slot][..shell.history_len[slot]]).unwrap_or("");
        crate::kprintln!("  {:>2}  {}", slot + 1, text);
    }
}

fn parse_usize(text: &str, fallback: usize) -> usize {
    let mut value = 0usize;
    let mut seen = false;
    for byte in text.bytes() {
        if !byte.is_ascii_digit() {
            return fallback;
        }
        value = value.saturating_mul(10).saturating_add((byte - b'0') as usize);
        seen = true;
    }
    if seen {
        value
    } else {
        fallback
    }
}

fn parse_hex(text: &str, fallback: u64) -> u64 {
    let digits = text.strip_prefix("0x").unwrap_or(text);
    let mut value = 0u64;
    let mut seen = false;
    for byte in digits.bytes() {
        let digit = match byte {
            b'0'..=b'9' => byte - b'0',
            b'a'..=b'f' => byte - b'a' + 10,
            b'A'..=b'F' => byte - b'A' + 10,
            _ => return fallback,
        };
        value = value.saturating_mul(16).saturating_add(digit as u64);
        seen = true;
    }
    if seen {
        value
    } else {
        fallback
    }
}

fn command_date(args: &[&str]) {
    match args.first().copied() {
        None => print_clock_now(),
        Some("rtc") => print_rtc_reading(),
        Some("set") => command_date_set(&args[1..]),
        Some("offset") => command_date_offset(&args[1..]),
        Some(other) => crate::kprintln!(
            "[clock] usage      date | date rtc | date set <yyyy-mm-dd> <hh:mm:ss> | date offset <minutes> (got '{}')",
            other
        ),
    }
}

/// The steady clock: anchored to the boot reading and advanced by the timer
/// ticks. The printed UTC and local times come from the same timestamp, so the
/// offset never moves the stored clock.
fn print_clock_now() {
    if !clock::anchored() {
        crate::kprintln!("[clock] date       no clock: the CMOS real-time clock did not answer at boot");
        return;
    }
    let stamp = clock::now();
    let local = clock::format(stamp);
    let utc = clock::format_with_offset(stamp, 0);
    crate::kprintln!(
        "[clock] date       {} {} ({:+} min) | {} UTC",
        core::str::from_utf8(&local).unwrap_or("?"),
        clock::settings::zone_name(),
        clock::settings::offset_minutes_at(stamp),
        core::str::from_utf8(&utc).unwrap_or("?")
    );
}

/// A fresh hardware reading, printed next to the tick clock so the two can be
/// compared without trusting either one.
fn print_rtc_reading() {
    match clock::read_rtc() {
        Some(stamp) => {
            let text = clock::format_with_offset(stamp, 0);
            let difference = stamp.unix().saturating_sub(clock::now().unix());
            crate::kprintln!(
                "[clock] rtc        {} UTC | tick clock differs by {:+} s",
                core::str::from_utf8(&text).unwrap_or("?"),
                difference
            );
        }
        None => crate::kprintln!("[clock] rtc        CMOS real-time clock did not answer"),
    }
}

/// `date set <yyyy-mm-dd> <hh:mm:ss>`: root only. The value is UTC, written to
/// the CMOS clock so the next boot keeps it, and the tick clock is re-anchored
/// to the same value.
fn command_date_set(args: &[&str]) {
    if !clock::may_set_clock(users::shell_uid()) {
        crate::kprintln!(
            "angel: permission denied: 'date set' requires root (try fly date set <yyyy-mm-dd> <hh:mm:ss>)"
        );
        return;
    }
    let (Some(date), Some(time)) = (args.first().copied(), args.get(1).copied()) else {
        crate::kprintln!("[clock] usage      date set <yyyy-mm-dd> <hh:mm:ss>   (UTC)");
        return;
    };
    let Some(fields) = clock::parse_date_time(date, time) else {
        crate::kprintln!(
            "[clock] error      {} {} is not a real UTC time in 2000..2099",
            date,
            time
        );
        return;
    };
    let wanted = clock::fields_to_unix(fields);
    match clock::set_rtc(fields) {
        Some(read_back) if clock::fields_to_unix(read_back) == wanted => {
            let text = clock::format_with_offset(wanted, 0);
            crate::kprintln!(
                "[clock] set        {} UTC written to the RTC and read back | tick clock re-anchored",
                core::str::from_utf8(&text).unwrap_or("?")
            );
        }
        Some(read_back) => {
            let text = clock::format_with_offset(clock::fields_to_unix(read_back), 0);
            crate::kprintln!(
                "[clock] error      the RTC read back {} UTC instead of the value written",
                core::str::from_utf8(&text).unwrap_or("?")
            );
        }
        None => crate::kprintln!("[clock] error      the RTC did not answer after the write"),
    }
}

fn parse_signed(text: &str) -> Option<i32> {
    let (negative, digits) = match text.strip_prefix('-') {
        Some(rest) => (true, rest),
        None => (false, text.strip_prefix('+').unwrap_or(text)),
    };
    if digits.is_empty() {
        return None;
    }
    let mut value = 0i32;
    for byte in digits.bytes() {
        if !byte.is_ascii_digit() {
            return None;
        }
        value = value.checked_mul(10)?.checked_add((byte - b'0') as i32)?;
    }
    Some(if negative { -value } else { value })
}

/// `date offset <minutes>`: root only. The value goes into /etc/settings.conf
/// and is applied to the printed time at once; the stored clock stays UTC.
fn command_date_offset(args: &[&str]) {
    if !clock::may_set_clock(users::shell_uid()) {
        crate::kprintln!(
            "angel: permission denied: 'date offset' requires root (try fly date offset <minutes>)"
        );
        return;
    }
    let Some(text) = args.first().copied() else {
        crate::kprintln!(
            "[clock] usage      date offset <minutes>   (manual fixed offset; {} applies DST automatically)",
            clock::settings::DEFAULT_ZONE
        );
        return;
    };
    let Some(minutes) = parse_signed(text) else {
        crate::kprintln!("[clock] error      '{}' is not a whole number of minutes", text);
        return;
    };
    match clock::settings::set_offset_minutes(minutes) {
        Ok(applied) => {
            let local = clock::format(clock::now());
            crate::kprintln!(
                "[clock] offset     {:+} min written to {} | local time now {}",
                applied,
                clock::settings::PATH,
                core::str::from_utf8(&local).unwrap_or("?")
            );
        }
        Err(error) => crate::kprintln!("[clock] error      {}: {}", clock::settings::PATH, error),
    }
}

fn command_time() {
    if !clock::anchored() {
        crate::kprintln!("[clock] time       no clock: the CMOS real-time clock did not answer at boot");
        return;
    }
    let stamp = clock::now();
    let local = clock::format(stamp);
    let text = core::str::from_utf8(&local).unwrap_or("??????????????????");
    crate::kprintln!(
        "[clock] time       {} {} ({:+} min)",
        &text[11..19],
        clock::settings::zone_name(),
        clock::settings::offset_minutes_at(stamp)
    );
}

fn print_dns_cache() {
    let status = net::dns::cache_status();
    crate::kprintln!(
        "[dns] cache      {}/{} entries | hits {} misses {} inserts {} evictions {}",
        status.entries,
        status.capacity,
        status.hits,
        status.misses,
        status.inserts,
        status.evictions
    );
    let entries = net::dns::cache_entries();
    let mut shown = 0usize;
    for slot in entries.iter() {
        if let Some(entry) = slot {
            let seconds = entry.remaining_ms.saturating_add(999) / 1000;
            if let Some(address) = entry.address_v6 {
                crate::kprintln!(
                    "[dns] cache      {}  AAAA {}  ttl {} s remaining",
                    net::dns::name_text(&entry.name),
                    net::ipv6_text(address),
                    seconds
                );
            } else {
                crate::kprintln!(
                    "[dns] cache      {}  A {}  ttl {} s remaining",
                    net::dns::name_text(&entry.name),
                    net::ip_text(entry.address),
                    seconds
                );
            }
            shown += 1;
        }
    }
    if shown == 0 {
        crate::kprintln!("[dns] cache      empty");
    }
}

fn print_dns_servers() {
    let config = net::configuration();
    let source = if config.dns_manual {
        "manual"
    } else {
        config.source
    };
    if config.dns_count == 0 || config.dns == [0, 0, 0, 0] {
        crate::kprintln!("[dns] servers    none | source {}", source);
    } else {
        let mut text = alloc::string::String::new();
        let count = config.dns_count.min(net::config::MAX_DNS as u8) as usize;
        for slot in 0..count {
            if slot > 0 {
                text.push_str(", ");
            }
            text.push_str(&net::ip_text(config.dns_servers[slot]));
        }
        crate::kprintln!(
            "[dns] servers    {} | active {} | source {}",
            text,
            net::ip_text(config.dns),
            source
        );
    }
    crate::kprintln!("[dns] usage      dns <name> | dns cache | dns set <ipv4>");
}

fn command_dns(args: &[&str]) {
    let Some(argument) = args.first() else {
        print_dns_servers();
        return;
    };
    match *argument {
        "cache" => {
            print_dns_cache();
            return;
        }
        "set" => {
            let Some(server) = args.get(1) else {
                crate::kprintln!("[dns] usage      dns set <ipv4>");
                return;
            };
            let Some(address) = net::parse_ip(server) else {
                crate::kprintln!("[dns] error      '{}' is not an IPv4 address", server);
                return;
            };
            let config = net::set_dns_server(address);
            if config.dns == [0, 0, 0, 0] {
                crate::kprintln!("[dns] server     disabled by hand (0.0.0.0)");
            } else {
                crate::kprintln!(
                    "[dns] server     {} set by hand | active",
                    net::ip_text(config.dns)
                );
            }
            return;
        }
        name => {
            let started = net::now_ms();
            let answers = net::dns::lookup_host(name);
            let cache = net::dns::cache_status();
            let elapsed = net::now_ms().saturating_sub(started);
            if answers.v4.is_some() || answers.v6.is_some() {
                let mut families = alloc::string::String::new();
                if let Some(address) = answers.v4 {
                    families.push_str("A ");
                    families.push_str(&net::ip_text(address));
                }
                if let Some(address) = answers.v6 {
                    if !families.is_empty() {
                        families.push_str(" | ");
                    }
                    families.push_str("AAAA ");
                    families.push_str(&net::ipv6_text(address));
                }
                crate::kprintln!(
                    "[dns] {}    {} | {} ms | cache {}/{} | hits {} misses {}",
                    name,
                    families,
                    elapsed,
                    cache.entries,
                    cache.capacity,
                    cache.hits,
                    cache.misses
                );
            } else {
                let error = answers.error.unwrap_or(net::dns::DnsError::Malformed);
                crate::kprintln!(
                    "[dns] {}    {} | {} ms | cache {}/{}",
                    name,
                    error.as_str(),
                    elapsed,
                    cache.entries,
                    cache.capacity
                );
            }
        }
    }
}

fn seconds_from_ms(ms: u64) -> u64 {
    ms.saturating_add(999) / 1000
}

fn mask_from_prefix(prefix: u8) -> [u8; 4] {
    let bits = prefix.min(32) as u32;
    let mask = if bits == 0 { 0 } else { u32::MAX << (32 - bits) };
    mask.to_be_bytes()
}

fn command_ip(args: &[&str]) {
    match args.first().copied() {
        None => print_ip(),
        Some("renew") => command_ip_renew(),
        Some(other) => crate::kprintln!("[ip] usage      ip | ip renew (got '{}')", other),
    }
}

fn print_ip() {
    let config = net::configuration();
    if config.source == "default" {
        crate::kprintln!("[ip] address    pending | DHCP request running in the background");
        return;
    }
    crate::kprintln!(
        "[ip] address    {}/{}",
        net::ip_text(config.address),
        config.prefix
    );
    let mask = mask_from_prefix(config.prefix);
    crate::kprintln!(
        "[ip] netmask    {} (/{})",
        net::ip_text(mask),
        config.prefix
    );
    if config.gateway == [0, 0, 0, 0] {
        crate::kprintln!("[ip] gateway    none");
    } else {
        crate::kprintln!("[ip] gateway    {}", net::ip_text(config.gateway));
    }
    if config.dns_count == 0 || config.dns == [0, 0, 0, 0] {
        crate::kprintln!("[ip] dns        none");
    } else {
        crate::kprintln!("[ip] dns        {}", net::ip_text(config.dns));
    }
    match net::dhcp::lease_info() {
        Some(info) => {
            let remaining = if info.remaining_ms == u64::MAX {
                alloc::string::String::from("infinite")
            } else {
                alloc::format!("{} s", seconds_from_ms(info.remaining_ms))
            };
            let renew = if info.renewal_in_ms == u64::MAX {
                alloc::string::String::from("infinite")
            } else {
                alloc::format!("{} s", seconds_from_ms(info.renewal_in_ms))
            };
            crate::kprintln!(
                "[ip] lease      {} s | remaining {} | renew in {} | server {} | age {} s | source dhcp",
                info.lease_seconds,
                remaining,
                renew,
                net::ip_text(info.server),
                seconds_from_ms(info.age_ms)
            );
        }
        None => crate::kprintln!("[ip] lease      none | source {}", config.source),
    }
    print_ipv6_addresses("ip");
    let mut shown = 0usize;
    for slot in net::arp_table().iter() {
        if let Some(row) = slot {
            let seconds = row.expires_in_ms.saturating_add(999) / 1000;
            crate::kprintln!(
                "[ip] arp        {} -> {} | expires in {} s",
                net::ip_text(row.address),
                net::mac_text(row.mac),
                seconds
            );
            shown += 1;
        }
    }
    if shown == 0 {
        crate::kprintln!("[ip] arp        empty");
    }
}

fn command_ip_renew() {
    let report = net::dhcp::request_now();
    if report.lease.is_some() {
        let config = net::configuration();
        crate::kprintln!(
            "[ip] renew      lease adopted {}/{} gw {} | {} attempt(s) | {} sent, {} received | {} ms",
            net::ip_text(config.address),
            config.prefix,
            net::ip_text(config.gateway),
            report.attempts,
            report.sent,
            report.received,
            report.waited_ms
        );
    } else {
        crate::kprintln!(
            "[ip] renew      failed: {} | {} attempt(s) | {} sent, {} received | {} ms",
            if report.error.is_empty() {
                "no lease"
            } else {
                report.error
            },
            report.attempts,
            report.sent,
            report.received,
            report.waited_ms
        );
    }
}

fn print_ipv6_addresses(prefix: &str) {
    let dad = net::ipv6_dad_text();
    match net::ipv6_link_local_configured() {
        Some(address) => crate::kprintln!(
            "[{}] ipv6 ll   {}/64 | dad {}",
            prefix,
            net::ipv6_text(address),
            dad
        ),
        None => crate::kprintln!("[{}] ipv6 ll   none | dad {}", prefix, dad),
    }
    match net::ipv6_global() {
        Some(address) => crate::kprintln!(
            "[{}] ipv6 gl   {}/{} | {}",
            prefix,
            net::ipv6_text(address),
            net::ipv6_global_prefix().map(|(_, len)| len).unwrap_or(64),
            net::ipv6_global_source()
        ),
        None => crate::kprintln!(
            "[{}] ipv6 gl   none | {}",
            prefix,
            net::ipv6_global_source()
        ),
    }
}

/// `ip6`: link-local and global addresses, neighbor table, default router.
fn command_ip6() {
    print_ipv6_addresses("ip6");
    let mut shown = 0usize;
    for slot in net::ipv6_neighbor_table().iter() {
        if let Some(row) = slot {
            let seconds = row.expires_in_ms.saturating_add(999) / 1000;
            crate::kprintln!(
                "[ip6] neighbor   {} -> {} | expires in {} s",
                net::ipv6_text(row.address),
                net::mac_text(row.mac),
                seconds
            );
            shown += 1;
        }
    }
    if shown == 0 {
        crate::kprintln!("[ip6] neighbor   empty");
    }
    match net::ipv6_router() {
        Some(router) => crate::kprintln!(
            "[ip6] router     {} ({})",
            net::ipv6_text(router),
            net::ipv6_router_source()
        ),
        None => crate::kprintln!("[ip6] router     none"),
    }
}

/// `ping6 <address>`: resolve the next hop and send three echo requests.
fn command_ping6(args: &[&str]) {
    let Some(text) = args.first().copied() else {
        crate::kprintln!("[ping6] usage    ping6 <address>   (sends three echoes)");
        return;
    };
    let Some(target) = net::parse_ip6(text) else {
        crate::kprintln!("[ping6] error    '{}' is not an IPv6 address", text);
        return;
    };
    let report = net::ping6(target, 3, 1000);
    match report.source {
        Some(source) if report.sent > 0 => crate::kprintln!(
            "[ping6] {}    {}/{} replies | rtt {} us | {} timeouts | source {}",
            net::ipv6_text(target),
            report.replies,
            report.sent,
            if report.rtt_us == u64::MAX {
                0
            } else {
                report.rtt_us
            },
            report.timeouts,
            net::ipv6_text(source)
        ),
        Some(source) => crate::kprintln!(
            "[ping6] {}    0/3 replies | 3 timeouts | source {}",
            net::ipv6_text(target),
            net::ipv6_text(source)
        ),
        None => crate::kprintln!(
            "[ping6] {}    neighbor or source address not ready | 0/0 replies",
            net::ipv6_text(target)
        ),
    }
}

fn command_dhcp() {
    command_ip_renew();
}

fn command_ping(args: &[&str]) {
    let Some(text) = args.first().copied() else {
        crate::kprintln!("[ping] usage      ping <ipv4>");
        return;
    };
    let Some(address) = net::parse_ip(text) else {
        crate::kprintln!("[ping] usage      ping <ipv4> (got '{}')", text);
        return;
    };
    let report = net::ping(address, 3, 500);
    match report.resolved {
        Some(mac) => crate::kprintln!(
            "[ping] {} | mac {} | {}/{} replies | rtt {} us | {} timeouts",
            net::ip_text(report.target),
            net::mac_text(mac),
            report.replies,
            report.sent,
            if report.rtt_us == u64::MAX {
                0
            } else {
                report.rtt_us
            },
            report.timeouts
        ),
        None => crate::kprintln!(
            "[ping] {} | arp unresolved | 0/{} replies | {} timeouts",
            net::ip_text(report.target),
            report.sent,
            report.timeouts
        ),
    }
}

/// Ask before a destructive session command. `-y` skips the question; the older
/// `now` spelling stays accepted so existing scripts keep working.
fn confirmed(args: &[&str], action: &str, usage: &str) -> bool {
    match args.first().copied() {
        Some("-y") | Some("now") => return true,
        Some(_) => {
            crate::kprintln!("[angel] usage      {}", usage);
            return false;
        }
        None => {}
    }
    crate::kprint!("[angel] {}? [y/N] ", action);
    let yes = match shell().read_line() {
        Some(len) => matches!(line_text(len).trim(), "y" | "Y" | "yes" | "YES" | "Yes"),
        None => false,
    };
    if !yes {
        crate::kprintln!("[angel] cancelled");
    }
    yes
}

/// `shutdown` and its `poweroff`/`halt` aliases confirm unless given `-y`.
fn command_shutdown(args: &[&str]) {
    if !confirmed(args, "power off", "poweroff [-y] | shutdown [-y | now]") {
        return;
    }
    crate::kprintln!("[angel] shutting down through ACPI S5");
    crate::syscall::request_init_shutdown();
    let mut waited = 0u64;
    while !crate::syscall::init_shutdown_done() && waited < 4000 {
        sched::sleep_ms(50);
        waited += 50;
    }
    if crate::syscall::init_shutdown_done() {
        crate::kprintln!("[angel] shutdown   init stopped all services");
    } else {
        crate::kprintln!("[angel] shutdown   init stop timeout after {} ms", waited);
    }
    if let Err(error) = crate::fs_mount::sync() {
        crate::kprintln!("[angel] flush failed: {}", error);
    }
    power::init();
    power::shutdown()
}

/// `init status`: show the state line published by the ring-3 supervisor.
fn command_init(args: &[&str]) {
    match args.first().copied().unwrap_or("status") {
        "status" => {
            let mut buffer = [0u8; 512];
            let count = crate::syscall::init_status(&mut buffer);
            if count == 0 {
                crate::kprintln!("[init] status     init has not published a status");
            } else {
                let text = core::str::from_utf8(&buffer[..count]).unwrap_or("?");
                crate::kprintln!("[init] status     {}", text);
            }
        }
        other => crate::kprintln!("[init] usage      init status  (got '{}')", other),
    }
}

/// `reboot` confirms unless given `-y`; `now` stays accepted for old scripts.
fn command_reboot(args: &[&str]) {
    if !confirmed(args, "reboot", "reboot [-y | now]") {
        return;
    }
    crate::kprintln!("[angel] resetting the machine");
    if let Err(error) = crate::fs_mount::sync() {
        crate::kprintln!("[angel] flush failed: {}", error);
    }
    power::init();
    power::reboot()
}

/// `settings` and Ctrl+S: the settings window on the compositor.
fn command_settings() {
    if crate::gfx::desktop::open_app(crate::gfx::wm::AppKind::Settings, None) {
        return;
    }
    match crate::settings::window::open() {
        Ok(summary) => crate::kprintln!(
            "[settings] window    closed after {} action(s)",
            summary.actions
        ),
        Err(reason) => crate::kprintln!("[settings] unavailable: {}", reason),
    }
}

/// The password prompt the login work already has. The Account page of the
/// settings window calls this, so there is one prompt, not two.
pub fn password_prompt() {
    command_passwd(&[]);
}

fn command_tone(args: &[&str]) {
    if args.len() != 2 {
        crate::kprintln!("[audio] usage      tone <hz> <ms>  (20..20000 Hz, 1..10000 ms)");
        return;
    }
    let hz = match args[0].parse::<u32>() {
        Ok(value) => value,
        Err(_) => {
            crate::kprintln!("[audio] error      invalid frequency '{}'", args[0]);
            return;
        }
    };
    let ms = match args[1].parse::<u32>() {
        Ok(value) => value,
        Err(_) => {
            crate::kprintln!("[audio] error      invalid duration '{}'", args[1]);
            return;
        }
    };
    match crate::audio::play_tone(hz, ms) {
        Ok(tone) => crate::kprintln!(
            "[audio] tone       {} Hz {} ms | frames {} | refills {} | codec {} dac {} pin {} ({}) | {} ms | ok",
            tone.hz,
            tone.ms,
            tone.frames,
            tone.refills,
            tone.codec_address,
            tone.dac_nid,
            tone.pin_nid,
            tone.pin_name,
            tone.elapsed_ms
        ),
        Err(error) => crate::kprintln!(
            "[audio] tone       {} Hz {} ms | error: {}",
            hz, ms, error
        ),
    }
}

fn command_volume(args: &[&str]) {
    let status = match (crate::audio::volume(), crate::audio::muted()) {
        (Some(volume), muted) => alloc::format!("{}% | mute {}", volume, if muted { "on" } else { "off" }),
        (None, _) => "unavailable | no audio output".into(),
    };
    match args.first().copied() {
        None => crate::kprintln!("[audio] volume     {}", status),
        Some("mute") | Some("unmute") => {
            let mute = args[0] == "mute";
            match crate::audio::set_muted(mute) {
                Ok(applied) => crate::kprintln!(
                    "[audio] volume     {}% | mute {} | ok",
                    crate::audio::volume().unwrap_or(100),
                    if applied { "on" } else { "off" }
                ),
                Err(error) => crate::kprintln!("[audio] volume     error: {}", error),
            }
        }
        Some(value) => match value.parse::<u8>() {
            Ok(percent) if percent <= 100 => match crate::audio::set_volume(percent) {
                Ok(applied) => crate::kprintln!(
                    "[audio] volume     {}% | mute {} | ok",
                    applied,
                    if crate::audio::muted() { "on" } else { "off" }
                ),
                Err(error) => crate::kprintln!("[audio] volume     error: {}", error),
            },
            _ => crate::kprintln!("[audio] usage      volume [0..100|mute|unmute]  (got '{}')", value),
        },
    }
}

fn command_play(args: &[&str]) {
    let Some(path) = args.first().copied() else {
        crate::kprintln!("[audio] usage      play <file.wav>  (PCM 16-bit, 44100 Hz, mono or stereo)");
        return;
    };
    if !crate::audio::ready() {
        crate::kprintln!("[audio] play       {} | error: no audio output", path);
        return;
    }
    let creds = users::shell_credentials();
    let data = match vfs::read_file_as(path, creds) {
        Ok(bytes) => bytes,
        Err(error) => match crate::wallpaper::boot::boot_volume_file_any(path) {
            Some(bytes) => bytes,
            None => {
                crate::kprintln!("[audio] play       {} | error: cannot read file ({})", path, error.message);
                return;
            }
        },
    };
    match crate::audio::play_wav(&data) {
        Ok(report) => crate::kprintln!(
            "[audio] play       {} | {} Hz {} ch 16-bit | source {} frames | stream {} frames | refills {} | {} ms | ok",
            path,
            report.sample_rate,
            report.channels,
            report.source_frames,
            report.frames,
            report.refills,
            report.elapsed_ms
        ),
        Err(error) => crate::kprintln!("[audio] play       {} | error: {}", path, error),
    }
}

fn command_alias(command: &str, text: &str, args: &[&str]) -> i64 {
    let config = shell().config.get_or_insert_with(config::Config::default);
    if command == "unalias" {
        if let [name] = args {
            if let Some(index) = config.aliases.iter().position(|entry| &entry.0 == name) {
                config.aliases.remove(index);
                return 0;
            }
            crate::kprintln!("alias not found: {name}");
            return 1;
        }
        crate::kprintln!("usage: unalias <name>");
        return 2;
    }
    let definition = text.trim_start().strip_prefix("alias").unwrap_or("").trim();
    if definition.is_empty() {
        for (name, expansion) in &config.aliases {
            crate::kprintln!("{name} = {expansion:?}");
        }
        return 0;
    }
    let Some((name, expansion)) = definition.split_once('=') else {
        crate::kprintln!("usage: alias <name>=<command>");
        return 2;
    };
    let expansion = expansion.trim();
    let expansion = expansion.strip_prefix('"').and_then(|value| value.strip_suffix('"'))
        .unwrap_or(expansion);
    match config.set_alias(name.trim(), String::from(expansion)) {
        Ok(()) => 0,
        Err(error) => { crate::kprintln!("alias: {error}"); 2 }
    }
}

fn shell_variables() -> Vec<(String, String)> {
    let mut vars = shell_ref().config.as_ref().map(|config| config.env.clone()).unwrap_or_default();
    let account = users::shell_account();
    let mut cwd = [0; vfs::PATH_MAX];
    let pwd = String::from(vfs::cwd_into(&mut cwd)
        .and_then(|len| core::str::from_utf8(&cwd[..len]).ok()).unwrap_or("/"));
    let clock = clock::format(clock::now());
    let time = if clock::anchored() {
        core::str::from_utf8(&clock[11..16]).unwrap_or("--:--")
    } else { "--:--" };
    let builtins = [
        ("USER", String::from(account.name())),
        ("HOME", String::from(account.home())),
        ("PWD", pwd),
        ("HOST", prompt::hostname()),
        ("TIME", String::from(time)),
    ];
    for (name, value) in builtins {
        if !vars.iter().any(|entry| entry.0 == name) {
            vars.push((String::from(name), value));
        }
    }
    vars
}

fn command_vars(command: &str, args: &[&str]) -> i64 {
    let config = shell().config.get_or_insert_with(config::Config::default);
    if command == "unset" {
        let [name] = args else {
            crate::kprintln!("usage: unset <name>");
            return 2;
        };
        if config.unset_var(name) { return 0; }
        crate::kprintln!("variable not set: {name}");
        return 1;
    }
    if args.is_empty() {
        for (name, value) in &config.env {
            crate::kprintln!("{name}={value}");
        }
        return 0;
    }
    let (name, value) = if args.len() == 1 {
        match args[0].split_once('=') {
            Some((name, value)) => (name, String::from(value)),
            None => {
                crate::kprintln!("usage: {command} <name> [value]");
                return 2;
            }
        }
    } else {
        (args[0], args[1..].join(" "))
    };
    match config.set_var(name, value) {
        Ok(()) => 0,
        Err(error) => { crate::kprintln!("{command}: {error}"); 2 }
    }
}

fn command_source(args: &[&str]) -> i64 {
    let [raw] = args else {
        crate::kprintln!("usage: source <file> | source ~/.angelrc");
        return 2;
    };
    let account = users::shell_account();
    let home = account.home().trim_end_matches('/');
    let rc = alloc::format!("{home}/.angelrc");
    let path = if let Some(rest) = raw.strip_prefix("~/") {
        alloc::format!("{home}/{rest}")
    } else {
        String::from(*raw)
    };
    if *raw == "~/.angelrc" || path == rc {
        if !reload_config(false) { return 1; }
        crate::kprintln!("[shell] config    reloaded");
        return 0;
    }
    if shell_ref().source_depth >= 8 {
        crate::kprintln!("source: nested scripts too deep");
        return 2;
    }
    let mut buffer = alloc::vec![0u8; 32768];
    let count = match vfs::read_at_as(&path, 0, &mut buffer, users::shell_credentials()) {
        Ok(count) => count,
        Err(error) => {
            crate::kprintln!("source: {path}: {}", error.message);
            return 1;
        }
    };
    if count >= buffer.len() {
        crate::kprintln!("source: {path}: file too large");
        return 1;
    }
    let Ok(text) = core::str::from_utf8(&buffer[..count]) else {
        crate::kprintln!("source: {path}: invalid UTF-8");
        return 1;
    };
    shell().source_depth += 1;
    for (index, raw_line) in text.lines().enumerate() {
        let line = config::strip_comment(raw_line).trim();
        if line.is_empty() { continue; }
        match config::split_words(line) {
            Err(error) => crate::kprintln!("[shell] source    {}:{}: {error}", path, index + 1),
            Ok(words) if words.is_empty() => {}
            Ok(_) => { execute(line, true); }
        }
    }
    shell().source_depth -= 1;
    crate::kprintln!("[shell] source    {path} ({count} bytes)");
    0
}

fn execute(text: &str, aliases: bool) -> Option<i64> {
    let expanded;
    let text = if let Some(config) = shell_ref().config.as_ref().filter(|_| aliases) {
        match config::expand_alias(config, text) {
            Ok(value) => { expanded = value; expanded.as_ref() }
            Err(error) => { crate::kprintln!("angel: {error}"); return Some(2); }
        }
    } else { text };
    if aliases {
        let trimmed = text.trim_start();
        let name_end = trimmed.find(char::is_whitespace).unwrap_or(trimmed.len());
        let name = &trimmed[..name_end];
        if let Some(config) = shell_ref().config.as_ref() {
            if let Some((_, body)) = config.functions.iter().find(|entry| entry.0 == name) {
                if shell_ref().fn_depth >= 8 {
                    crate::kprintln!("angel: function recursion too deep");
                    return Some(2);
                }
                let words = match config::split_words(&trimmed[name_end..]) {
                    Ok(words) => words,
                    Err(error) => { crate::kprintln!("angel: {error}"); return Some(2); }
                };
                let refs: Vec<&str> = words.iter().map(String::as_str).collect();
                let call = config::expand_function(body, name, &refs);
                shell().fn_depth += 1;
                let result = execute(&call, true);
                shell().fn_depth -= 1;
                return result;
            }
        }
    }
    let variables = shell_variables();
    let expanded_vars = config::expand_vars(text, &variables);
    let text = expanded_vars.as_str();
    let (line, background) = jobctl::split_background(text);
    if line.is_empty() {
        if background {
            crate::kprintln!("[angel] usage: place a command before '&'");
        }
        return None;
    }
    let words = match config::split_words(line) {
        Ok(words) => words,
        Err(error) => { crate::kprintln!("angel: {error}"); return Some(2); }
    };
    let command = words.first().map(String::as_str).unwrap_or("");
    let arg_refs: Vec<&str> = words.iter().skip(1).take(8).map(String::as_str).collect();
    let args = arg_refs.as_slice();

    // The shell is a kernel service, but its login identity still gates the
    // administrative commands. `fly` (with `sudo` as compatibility alias) is
    // the only elevation path here.
    let root_only = matches!(
        command,
        "useradd" | "userdel" | "reboot" | "shutdown" | "poweroff" | "halt" | "fault"
            | "install"
    );
    if root_only && !users::shell_is_root() {
        crate::kprintln!(
            "{denied}: '{}' requires root (try fly {})",
            command,
            command,
            denied = Ink(ERROR, "angel: permission denied")
        );
        return Some(126);
    }

    match command {
        "" => {}
        "help" | "?" => print_help(),
        "gfx" => {
            let _ = crate::gfx::shell::run(args, &mut crate::gfx::shell::Console);
        }
        "banner" => match args {
            [] => print_welcome(),
            ["on"] => {
                shell().show_banner = true;
                print_welcome();
            }
            ["off"] => {
                shell().show_banner = false;
                serial::write_str("\x1b[2J\x1b[H");
                crate::terminal::platform::restore_layout();
            }
            _ => crate::kprintln!("{}", Ink(ERROR, "usage: banner [on|off]")),
        },
        "reload" | "config" => {
            let allowed = matches!((command, args), ("reload", []) | ("config", ["reload"]));
            if !allowed {
                crate::kprintln!("usage: reload | config reload | source <file>");
                return Some(2);
            }
            if !reload_config(false) { return Some(1); }
            crate::kprintln!("[shell] config    reloaded");
            return Some(0);
        }
        "source" => return Some(command_source(args)),
        "theme" => {
            let config = shell().config.get_or_insert_with(config::Config::default);
            match args {
                [] => crate::kprintln!("{}{} (themes: {})", config.theme.name(),
                    if config.custom_prompt { " with custom prompt" } else { "" },
                    config::Theme::NAMES.join(", ")),
                ["next"] => {
                    let index = config::Theme::NAMES.iter()
                        .position(|name| *name == config.theme.name()).unwrap_or(0);
                    let next = config::Theme::NAMES[(index + 1) % config::Theme::NAMES.len()];
                    config.theme = config::Theme::parse(next).unwrap_or(config::Theme::Studio);
                    config.custom_prompt = false;
                    crate::kprintln!("[shell] theme     {}", config.theme.name());
                }
                [name] => {
                    let Some(theme) = config::Theme::parse(name) else {
                        crate::kprintln!("usage: theme [next|studio|classic|compact|diagnostic]");
                        return Some(2);
                    };
                    config.theme = theme;
                    config.custom_prompt = false;
                }
                _ => return Some(2),
            }
            return Some(0);
        }
        "alias" | "unalias" => return Some(command_alias(command, line, args)),
        "set" | "export" | "unset" => return Some(command_vars(command, args)),
        "sysinfo" | "info" => print_sysinfo(),
        "hw" | "cpu" => print_hardware(),
        "arch" => print_arch(),
        "splash" => command_splash(args),
        "acpi" => print_acpi(),
        "bootinfo" => print_bootinfo(),
        "bluetooth" => command_bluetooth(args),
        "tone" => command_tone(args),
        "play" => command_play(args),
        "volume" => command_volume(args),
        "manager" | "ports" => command_manager(args),
        "block" => command_block(args),
        "usb" => command_usb(args),
        "usbdev" => command_usbdev(args),
        "mount" => command_mount(args),
        "nvme" => command_nvme(args),
        "gpu" => { let _ = crate::gfx::virtio_gpu::info(&mut crate::gfx::shell::Console); }
        "pci" => command_pci(args),
        "ahci" => command_ahci(args),
        "gpt" => command_gpt(args),
        "apic" => command_apic(args),
        "irq" => command_irq(args),
        "smp" => command_smp(args),
        "cpus" => command_cpus(args),
        "sched" => command_sched(args),
        "user" => command_user(args, background, line),
        "video" => match args {
            ["demo"] | ["bad"] | ["malformed"] | ["drop"] | ["lowmem"] | ["crash"] => {
                let mode = if args[0] == "demo" { "good" } else { args[0] };
                let budget = if mode == "lowmem" { 0 } else {
                    crate::wallpaper::video::VIDEO_BUDGET_BYTES
                };
                if crate::wallpaper::runtime::start(mode, budget) {
                    crate::kprintln!("[video] decoder     ring 3 started | mode {}", mode);
                } else {
                    crate::kprintln!("[video] decoder     unavailable");
                }
            }
            ["mp4"] => {
                crate::kprintln!("[video] usage       video mp4 <path|boot> | video stop");
            }
            ["mp4", "boot"] => match crate::wallpaper::player::start_boot() {
                Ok(()) => crate::kprintln!(
                    "[video] mp4         {} playing",
                    crate::wallpaper::WALLPAPER_MP4_FILE
                ),
                Err(error) => crate::kprintln!("[video] mp4         failed: {}", error),
            },
            ["mp4", path] => match crate::wallpaper::player::start_path(path) {
                Ok(()) => crate::kprintln!("[video] mp4         {} playing", path),
                Err(error) => crate::kprintln!("[video] mp4         failed: {}", error),
            },
            ["stop"] => {
                if crate::wallpaper::player::stop() {
                    let _ = crate::wallpaper::boot::restore_static();
                    crate::kprintln!("[video] playback    stopped (static wallpaper restored)");
                } else {
                    crate::kprintln!("[video] playback    no MP4 wallpaper is playing");
                }
            }
            ["pause"] => {
                crate::wallpaper::runtime::pause();
                let mp4 = crate::wallpaper::player::pause();
                if mp4 {
                    crate::kprintln!("[video] playback    paused (MP4)");
                } else {
                    crate::kprintln!("[video] playback    paused");
                }
            }
            ["attack"] => {
                if crate::user::spawn("video_attacker", crate::process::current_pid()).is_none() {
                    crate::kprintln!("[video] attacker    spawn failed");
                }
            }
            ["resume"] => {
                crate::wallpaper::runtime::resume();
                let mp4 = crate::wallpaper::player::resume();
                if mp4 {
                    crate::kprintln!("[video] playback    resumed (MP4)");
                } else {
                    crate::kprintln!("[video] playback    resumed");
                }
            }
            ["stat"] => {
                let (stats, paused, failure) = crate::wallpaper::runtime::stats();
                crate::kprintln!("[video] stats       accepted {} | presented {} | dropped {} | rejected {} | buffered {} B | paused {} | error {}",
                    stats.accepted, stats.presented, stats.dropped, stats.rejected,
                    stats.buffered_bytes, paused, failure.unwrap_or("none"));
            }
            _ => crate::kprintln!("[video] usage       video [demo|bad|malformed|drop|lowmem|crash|attack|pause|resume|stat|mp4 <path|boot>|stop]"),
        },
        "run" => return command_run_job(args, background, line),
        "linux-run" => command_linux_job(args, background, line),
        "users" => command_users(args),
        "ps" => command_ps(background, line),
        "init" => command_init(args),
        "kill" => command_kill(args),
        "jobs" => command_jobs(),
        "fg" => command_fg(args),
        "bg" => command_bg(args),
        "pkg" => crate::pkg_shell::command(args),
        "wget" => return Some(command_wget(args)),
        "vfs" => command_vfs(args),
        "angelfs" => command_angelfs(args),
        "cache" => command_cache(),
        "git" => {
            let (code, dirty) = crate::git_cmd::command(line);
            shell().checked_dirty = dirty;
            return Some(code);
        }
        "ls" => return Some(vfs_list(args)),
        "stat" => command_stat(args),
        "chmod" => command_chmod(args),
        "chown" => command_chown(args),
        "umask" => command_umask(args),
        "mkdir" => command_mkdir(args),
        "rmdir" => command_rmdir(args),
        "write" => command_write(args),
        "cat" => command_cat(args),
        "browser" => command_browser(args),
        "edit" => command_edit(args),
        "rm" => command_rm(args),
        "cd" => return Some(command_cd(args)),
        "pwd" => command_pwd(),
        "whoami" => command_whoami(),
        "id" => command_id(),
        "home" => command_home(),
        "useradd" => command_useradd(args),
        "userdel" => command_userdel(args),
        "passwd" => command_passwd(args),
        "su" => command_su(args),
        "fly" => command_elevate(line, "fly"),
        "sudo" => command_elevate(line, "sudo"),
        "fault" => {
            crate::kprintln!(
                "[fault] triggering breakpoint to verify exception entry; stage 2 halts on faults by design"
            );
            unsafe {
                core::arch::asm!("int3", options(nostack));
            }
        }
        "mem" => command_mem(args),
        "heap" => command_heap(args),
        "vm" => command_vm(args),
        "layout" => command_layout(args),
        "profile" => command_profile(args),
        "bench" | "perf" => command_bench(args),
        "settings" => command_settings(),
        "uptime" => print_uptime(),
        "history" => print_history(),
        "version" => print_version(),
        "clear" => serial::write_str("\x1b[2J\x1b[1H"),
        "echo" => {
            for (index, argument) in args.iter().enumerate() {
                if index > 0 {
                    serial::write_str(" ");
                }
                serial::write_str(argument);
            }
            serial::write_str("\n");
        }
        "reboot" => command_reboot(args),
        "shutdown" | "halt" | "poweroff" => command_shutdown(args),
        "date" => command_date(args),
        "time" => command_time(),
        "ip" => command_ip(args),
        "ip6" => command_ip6(),
        "ping6" => command_ping6(args),
        "ping" => command_ping(args),
        "dns" => command_dns(args),
        "dhcp" => command_dhcp(),
        #[cfg(feature = "desktop-pet")]
        "mai" => crate::gfx::desktop_pet::command(args),
        "install" => crate::installer::command(args),
        "update" => crate::sys_update_shell::command(args),
        other => match crate::pkg_shell::find_installed(other) {
            crate::pkg_shell::InstalledProgram::Found(path) => {
                command_installed_job(&path, other, args, background, line);
            }
            crate::pkg_shell::InstalledProgram::Error => {}
            crate::pkg_shell::InstalledProgram::NotFound => {
                crate::kprintln!("{}", Ink(ERROR, format_args!("angel: command not found: {}", other)));
                crate::kprintln!("{}", Ink(DIM, "       type 'help' for the command list"));
                return Some(127);
            }
        },
    }
    match command {
        "pwd" | "help" | "?" | "echo" | "clear" | "history" | "version" => Some(0),
        "fly" | "sudo" => shell_ref().exit,
        _ => None,
    }
}

pub fn run() -> ! {
    let _ = crate::keymap::restore();
    process::set_foreground_pgid(crate::jobctl::SHELL_PGID);
    reload_config(true);
    if shell_ref().show_banner {
        print_welcome();
    }
    if let Some(greeting) = shell_ref().config.as_ref().map(|config| config.greeting.clone()) {
        if !greeting.is_empty() { crate::kprintln!("{}", greeting); }
    }
    let lines = shell_ref().config.as_ref().map(|config| config.startup.clone()).unwrap_or_default();
    for line in lines {
        execute(&line, true);
    }
    refresh_repository();
    loop {
        if crate::gfx::desktop::take_logout_request() {
            logout_session();
        }
        settle_background_jobs();
        background_tick(false);
        print_prompt(true);
        let len = match shell().read_line() {
            Some(len) => len,
            None => { shell().exit = Some(130); continue; }
        };
        if line_text(len).trim().is_empty() { continue; }
        shell().history_add(len);
        // Password prompts use LINE too. Keep the dispatched text separate.
        let mut command = [0u8; LINE_MAX];
        command[..len].copy_from_slice(&line_slice()[..len]);
        let uid = users::shell_uid();
        shell().checked_dirty = None;
        shell().exit = None;
        let exit = execute(core::str::from_utf8(&command[..len]).unwrap_or(""), true);
        if uid != users::shell_uid() {
            reload_config(true);
        }
        shell().exit = exit;
        refresh_repository();
    }
}

fn logout_session() {
    let uid = users::shell_uid();
    crate::gfx::desktop::stop();
    if let Some(compositor) = crate::gfx::platform::compositor() {
        crate::terminal::platform::unbind(compositor);
    }
    crate::auth_gate::lock_after_logout();
    crate::notifications::reset();
    let blank = crate::settings::Settings { wallpaper: crate::settings::Wallpaper::Solid,
        ..crate::settings::DEFAULT };
    crate::wallpaper::boot::apply(&blank);
    if uid != 0 {
        for index in 0..process::MAX_PROCESSES {
            if process::state(index) != process::FREE
                && process::effective_credentials(index).is_some_and(|creds| creds.uid == uid) {
                sched::kill_process(index, 143);
            }
        }
    }
    *shell() = Shell::new();
    line_slice().fill(0);
    let _ = vfs::chdir("/", 0, 0);
    let _ = users::switch_shell("root");
    let mut console = login::TerminalConsole::new();
    let mut accounts = users::Session;
    loop {
        if !serial::present() {
            if let crate::login_screen::paint::Outcome::Signed =
                crate::login_screen::paint::run(crate::VERSION, &mut accounts, users::now_secs) {
                break;
            }
        }
        if login::run(&mut console, &mut accounts, users::now_secs,
            |seconds| sched::sleep_ms(seconds.saturating_mul(1000))) { break; }
    }
    crate::auth_gate::unlock_after_login();
    if !crate::gfx::desktop::start() { let _ = crate::terminal::platform::init(); }
    reload_config(true);
    refresh_repository();
}

/// `browser [address or file]` opens the browser window.
fn command_browser(args: &[&str]) {
    let address = args.join(" ");
    let address = address.trim();
    let target = match address {
        "" => None,
        // A name that exists here is a file; anything else is an address.
        name => {
            let mut folder = [0u8; crate::vfs::PATH_MAX];
            let length = crate::vfs::cwd_into(&mut folder).unwrap_or(0);
            let folder = core::str::from_utf8(&folder[..length]).unwrap_or("/");
            let path = if name.starts_with('/') { alloc::string::String::from(name) } else { files_view::join(folder, name) };
            Some(if crate::apps::volume::load(&path).is_ok() { alloc::format!("file://{}", path) } else { alloc::string::String::from(name) })
        }
    };
    if !crate::gfx::desktop::open_app(crate::gfx::wm::AppKind::Browser, target) { crate::kprintln!("browser: there is no desktop"); }
}
