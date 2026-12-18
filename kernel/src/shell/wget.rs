/// Save one verified HTTPS response to the current VFS directory.

fn command_wget(args: &[&str]) -> i64 {
    let (url_text, output) = match args {
        [url] => (*url, None),
        [url, "-O", path] => (*url, Some(*path)),
        _ => {
            crate::kprintln!("usage: wget <https://host/path> [-O <path>]");
            return 2;
        }
    };
    let url = match crate::https::parse_url(url_text) {
        Ok(url) => url,
        Err(error) => { crate::kprintln!("[wget] {}", error); return 2; }
    };
    let path = output.unwrap_or_else(|| {
        let last = url.path.split('?').next().unwrap_or("/")
            .rsplit('/').next().unwrap_or("");
        if last.is_empty() || last == "." || last == ".." { "index.html" } else { last }
    });
    if path.is_empty() || path == "-" {
        crate::kprintln!("[wget] choose a file path with -O");
        return 2;
    }
    let response = match crate::https::get(url_text, vfs::FILE_CONTENT_MAX, 15_000) {
        Ok(response) => response,
        Err(error) => { crate::kprintln!("[wget] {}", error); return 1; }
    };
    if response.status != 200 {
        crate::kprintln!("[wget] HTTP {} {}; no file was written", response.status, response.reason);
        return 1;
    }
    let creds = users::shell_credentials();
    let written = if vfs::stat(path).is_some() {
        vfs::write_file_as(path, &response.body, creds)
    } else {
        vfs::create_file_as(path, &response.body, creds)
    };
    match written {
        Ok(_) => { crate::kprintln!("[wget] saved {} bytes to {}", response.body.len(), path); 0 }
        Err(error) => { crate::kprintln!("[wget] cannot save {}: {}", path, error.message); 1 }
    }
}
