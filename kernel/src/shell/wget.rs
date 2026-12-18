/// Download one verified HTTPS URL to a VFS file, or to stdout with `-O -`.
/// The body is streamed chunk by chunk; no download buffer holds the file.

fn command_wget(args: &[&str]) -> i64 {
    let (url_text, output) = match args {
        [url] => (*url, None),
        [url, "-O", path] => (*url, Some(*path)),
        _ => {
            crate::kprintln!("usage: wget <https://host/path> [-O <path|->]");
            return 2;
        }
    };
    let url = match crate::https::parse_url(url_text) {
        Ok(url) => url,
        Err(error) => {
            crate::kprintln!("[wget] {}", error);
            return 2;
        }
    };
    let path = output.unwrap_or_else(|| {
        let last = url
            .path
            .split('?')
            .next()
            .unwrap_or("/")
            .rsplit('/')
            .next()
            .unwrap_or("");
        if last.is_empty() || last == "." || last == ".." {
            "index.html"
        } else {
            last
        }
    });
    if path.is_empty() {
        crate::kprintln!("[wget] choose a file path with -O");
        return 2;
    }
    let to_stdout = path == "-";
    let creds = users::shell_credentials();
    let mut writer: Option<vfs::FileWriter> = None;
    let mut last_report = 0u64;
    let result = {
        let mut sink = |chunk: &[u8]| -> Result<(), &'static str> {
            if to_stdout {
                for byte in chunk {
                    crate::serial::write_byte(*byte);
                }
                return Ok(());
            }
            if writer.is_none() {
                match vfs::open_writer_as(path, creds) {
                    Ok(open) => writer = Some(open),
                    Err(error) => return Err(error.message),
                }
            }
            match writer.as_mut() {
                Some(open) => open.write(chunk).map(|_| ()).map_err(|error| error.message),
                None => Err("cannot open output file"),
            }
        };
        let mut progress = |total: u64| {
            if !to_stdout && total >= last_report + 65536 {
                last_report = total;
                crate::kprintln!("[wget] {} bytes received", total);
            }
        };
        crate::https::download(url_text, 60_000, &mut progress, &mut sink)
    };
    let report = match result {
        Ok(report) => report,
        Err(error) => {
            crate::kprintln!("[wget] {}", error);
            return 1;
        }
    };
    if report.status != 200 {
        crate::kprintln!(
            "[wget] HTTP {} {}; no file was written",
            report.status,
            report.reason
        );
        return 1;
    }
    if to_stdout {
        crate::kprintln!();
        crate::kprintln!("[wget] saved {} bytes to stdout", report.bytes);
        return 0;
    }
    if writer.is_none() {
        // A valid 200 response with an empty body still creates the target file.
        match vfs::open_writer_as(path, creds) {
            Ok(open) => writer = Some(open),
            Err(error) => {
                crate::kprintln!("[wget] cannot save {}: {}", path, error.message);
                return 1;
            }
        }
    }
    match writer {
        Some(open) => match open.finish() {
            Ok(size) => {
                crate::kprintln!("[wget] saved {} bytes to {}", size, path);
                0
            }
            Err(error) => {
                crate::kprintln!("[wget] cannot save {}: {}", path, error.message);
                1
            }
        },
        None => {
            crate::kprintln!("[wget] cannot save {}: no writer", path);
            1
        }
    }
}
