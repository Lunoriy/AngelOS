#[cfg(any(target_os = "none", target_os = "uefi"))]
use core::fmt::Write;

#[derive(Clone, Copy)]
pub struct Repository {
    label: [u8; 120],
    len: usize,
    pub dirty: Option<bool>,
}

impl Repository {
    pub fn label(&self) -> &str {
        core::str::from_utf8(&self.label[..self.len]).unwrap_or("?")
    }
}

pub fn parse_head(bytes: &[u8]) -> Option<Repository> {
    let head = core::str::from_utf8(bytes).ok()?.trim_end_matches(['\r', '\n']);
    let label = if let Some(branch) = head.strip_prefix("ref: refs/heads/") {
        branch
    } else if head.len() == 40 && head.bytes().all(|b| b.is_ascii_hexdigit()) {
        &head[..7]
    } else {
        return None;
    };
    let mut result = Repository { label: [0; 120], len: label.len(), dirty: None };
    if label.is_empty() || result.len > result.label.len()
        || !label.bytes().all(|b| b.is_ascii_graphic()) {
        return None;
    }
    result.label[..result.len].copy_from_slice(label.as_bytes());
    Some(result)
}

#[cfg(any(target_os = "none", target_os = "uefi"))]
pub fn find(mut directory: &str, credentials: crate::permissions::Credentials,
    checked: Option<bool>) -> Option<Repository> {
    use crate::vfs;
    let mut path = crate::shell::FixedText::<{ vfs::PATH_MAX }>::new();
    let mut head = [0; 161];
    loop {
        path.clear();
        if write!(path, "{}/.git/HEAD", directory.trim_end_matches('/')).is_ok() {
            match vfs::read_at_as(path.as_str(), 0, &mut head, credentials) {
                Ok(count) if count < head.len() => {
                    let mut repository = parse_head(&head[..count])?;
                    repository.dirty = checked;
                    return Some(repository);
                }
                Err(error) if error.code == crate::permissions::ENOENT => {} // ENOENT: try the parent.
                _ => return None,
            }
        }
        if directory == "/" { return None; }
        directory = match directory.rfind('/') {
            Some(0) | None => "/",
            Some(index) => &directory[..index],
        };
    }
}
