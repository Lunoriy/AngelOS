//! ANGEL UPDATE — the update marker shared by the loader and the kernel.
//!
//! The kernel stages a verified kernel image as `EFI/BOOT/KERNEL.NEW` and
//! writes `EFI/BOOT/UPDATE.STA` with state `pending`. The UEFI loader reads the
//! marker before it loads a kernel:
//!
//! - no marker, a malformed marker or a `failed` marker: boot `KERNEL.ELF`;
//! - `pending`: count the attempt and boot `KERNEL.NEW`; after
//!   [`MAX_ATTEMPTS`] starts without confirmation the loader rolls back to
//!   `KERNEL.ELF` and marks the update `failed`;
//! - `confirmed`: boot `KERNEL.NEW` on later starts.
//!
//! The kernel confirms a successful start by rewriting the marker as
//! `confirmed`. All parsing is bounded and every malformed field is refused;
//! the marker never selects a path from its own text.

#![no_std]

pub const VERSION: u32 = 1;
/// Starts of the new image that may fail before the loader rolls back.
pub const MAX_ATTEMPTS: u8 = 2;
/// File on the ESP that records the update state.
pub const MARKER_PATH: &str = "EFI/BOOT/UPDATE.STA";
/// Running kernel image on the ESP.
pub const KERNEL_OLD_PATH: &str = "EFI/BOOT/KERNEL.ELF";
/// Staged update image on the ESP.
pub const KERNEL_NEW_PATH: &str = "EFI/BOOT/KERNEL.NEW";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum State {
    Pending,
    Confirmed,
    Failed,
}

impl State {
    pub const fn text(self) -> &'static str {
        match self {
            State::Pending => "pending",
            State::Confirmed => "confirmed",
            State::Failed => "failed",
        }
    }

    fn parse(text: &str) -> Option<State> {
        match text {
            "pending" => Some(State::Pending),
            "confirmed" => Some(State::Confirmed),
            "failed" => Some(State::Failed),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Marker {
    pub state: State,
    pub attempts: u8,
    pub size: u64,
    pub sha256: [u8; 32],
}

impl Marker {
    pub const fn new_pending(size: u64, sha256: [u8; 32]) -> Self {
        Marker {
            state: State::Pending,
            attempts: 0,
            size,
            sha256,
        }
    }

    /// Parse the marker text. `version=1`, `state`, `size` and `sha256` are
    /// required; `attempts` defaults to 0. Unknown keys are refused so a
    /// future format cannot be misread as this one.
    pub fn parse(bytes: &[u8]) -> Option<Marker> {
        let text = core::str::from_utf8(bytes).ok()?;
        let mut version = None;
        let mut state = None;
        let mut attempts = None;
        let mut size = None;
        let mut sha256 = None;
        for raw in text.lines() {
            let line = raw.strip_suffix('\r').unwrap_or(raw).trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let (key, value) = line.split_once('=')?;
            match key.trim() {
                "version" => {
                    if version.is_some() {
                        return None;
                    }
                    version = Some(value.trim().parse::<u32>().ok()?);
                }
                "state" => {
                    if state.is_some() {
                        return None;
                    }
                    state = Some(State::parse(value.trim())?);
                }
                "attempts" => {
                    if attempts.is_some() {
                        return None;
                    }
                    attempts = Some(value.trim().parse::<u8>().ok()?);
                }
                "size" => {
                    if size.is_some() {
                        return None;
                    }
                    size = Some(value.trim().parse::<u64>().ok()?);
                }
                "sha256" => {
                    if sha256.is_some() {
                        return None;
                    }
                    sha256 = Some(parse_sha256(value.trim())?);
                }
                _ => return None,
            }
        }
        if version? != VERSION {
            return None;
        }
        Some(Marker {
            state: state?,
            attempts: attempts.unwrap_or(0),
            size: size?,
            sha256: sha256?,
        })
    }

    /// Encode the marker into `out`. Returns the number of bytes written.
    /// The text is short (under 160 bytes); a smaller buffer is refused.
    pub fn encode(&self, out: &mut [u8]) -> Option<usize> {
        let mut length = 0usize;
        push_text(out, &mut length, "version=")?;
        push_u32(out, &mut length, VERSION)?;
        push_text(out, &mut length, "\nstate=")?;
        push_text(out, &mut length, self.state.text())?;
        push_text(out, &mut length, "\nattempts=")?;
        push_u32(out, &mut length, self.attempts as u32)?;
        push_text(out, &mut length, "\nsize=")?;
        push_u64(out, &mut length, self.size)?;
        push_text(out, &mut length, "\nsha256=")?;
        for byte in self.sha256 {
            const HEX: &[u8; 16] = b"0123456789abcdef";
            push_byte(out, &mut length, HEX[(byte >> 4) as usize])?;
            push_byte(out, &mut length, HEX[(byte & 0x0f) as usize])?;
        }
        push_byte(out, &mut length, b'\n')?;
        Some(length)
    }

    pub fn encode_text<'a>(&self, out: &'a mut [u8]) -> Option<&'a str> {
        let length = self.encode(out)?;
        core::str::from_utf8(&out[..length]).ok()
    }
}

fn parse_sha256(text: &str) -> Option<[u8; 32]> {
    if text.len() != 64 {
        return None;
    }
    let bytes = text.as_bytes();
    let mut out = [0u8; 32];
    let mut index = 0usize;
    while index < 32 {
        let high = hex_value(bytes[index * 2])?;
        let low = hex_value(bytes[index * 2 + 1])?;
        out[index] = (high << 4) | low;
        index += 1;
    }
    Some(out)
}

fn hex_value(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        _ => None,
    }
}

fn push_byte(out: &mut [u8], length: &mut usize, byte: u8) -> Option<()> {
    if *length >= out.len() {
        return None;
    }
    out[*length] = byte;
    *length += 1;
    Some(())
}

fn push_text(out: &mut [u8], length: &mut usize, text: &str) -> Option<()> {
    for byte in text.bytes() {
        push_byte(out, length, byte)?;
    }
    Some(())
}

fn push_u32(out: &mut [u8], length: &mut usize, mut value: u32) -> Option<()> {
    let mut digits = [0u8; 10];
    let mut count = 0usize;
    loop {
        digits[count] = b'0' + (value % 10) as u8;
        count += 1;
        value /= 10;
        if value == 0 {
            break;
        }
    }
    while count > 0 {
        count -= 1;
        push_byte(out, length, digits[count])?;
    }
    Some(())
}

fn push_u64(out: &mut [u8], length: &mut usize, mut value: u64) -> Option<()> {
    let mut digits = [0u8; 20];
    let mut count = 0usize;
    loop {
        digits[count] = b'0' + (value % 10) as u8;
        count += 1;
        value /= 10;
        if value == 0 {
            break;
        }
    }
    while count > 0 {
        count -= 1;
        push_byte(out, length, digits[count])?;
    }
    Some(())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BootChoice {
    Old,
    New,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BootEvent {
    NoMarker,
    Malformed,
    TryNew,
    Confirmed,
    FailedOld,
    Rollback,
}

impl BootEvent {
    pub const fn text(self) -> &'static str {
        match self {
            BootEvent::NoMarker => "no update marker",
            BootEvent::Malformed => "update marker is malformed; booting KERNEL.ELF",
            BootEvent::TryNew => "pending update; trying KERNEL.NEW",
            BootEvent::Confirmed => "confirmed update; booting KERNEL.NEW",
            BootEvent::FailedOld => "failed update marker; booting KERNEL.ELF",
            BootEvent::Rollback => "update attempts exhausted; rolling back to KERNEL.ELF",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BootAction {
    pub choice: BootChoice,
    /// Marker to write before loading when the attempt counter changed.
    pub marker_write: Option<Marker>,
    pub event: BootEvent,
}

/// Decide which kernel image to load and whether the marker must change.
pub fn decide_boot(marker: Option<&[u8]>) -> BootAction {
    let Some(bytes) = marker else {
        return BootAction {
            choice: BootChoice::Old,
            marker_write: None,
            event: BootEvent::NoMarker,
        };
    };
    let Some(mut parsed) = Marker::parse(bytes) else {
        return BootAction {
            choice: BootChoice::Old,
            marker_write: None,
            event: BootEvent::Malformed,
        };
    };
    match parsed.state {
        State::Pending => {
            if parsed.attempts >= MAX_ATTEMPTS {
                parsed.state = State::Failed;
                BootAction {
                    choice: BootChoice::Old,
                    marker_write: Some(parsed),
                    event: BootEvent::Rollback,
                }
            } else {
                parsed.attempts = parsed.attempts.saturating_add(1);
                BootAction {
                    choice: BootChoice::New,
                    marker_write: Some(parsed),
                    event: BootEvent::TryNew,
                }
            }
        }
        State::Confirmed => BootAction {
            choice: BootChoice::New,
            marker_write: None,
            event: BootEvent::Confirmed,
        },
        State::Failed => BootAction {
            choice: BootChoice::Old,
            marker_write: None,
            event: BootEvent::FailedOld,
        },
    }
}

/// The loader could not read or validate `KERNEL.NEW`: mark the update failed
/// so the next start uses `KERNEL.ELF` without another attempt.
pub fn mark_load_failed(marker: Option<&[u8]>) -> Option<Marker> {
    let bytes = marker?;
    let mut parsed = Marker::parse(bytes)?;
    if parsed.state != State::Pending {
        return None;
    }
    parsed.state = State::Failed;
    Some(parsed)
}

/// The kernel confirmed a successful start of the staged update. A marker that
/// is already confirmed needs no rewrite; one that is not pending is refused.
pub fn confirm_boot(marker: Option<&[u8]>) -> Option<Marker> {
    let bytes = marker?;
    let mut parsed = Marker::parse(bytes)?;
    if parsed.state != State::Pending {
        return None;
    }
    parsed.state = State::Confirmed;
    Some(parsed)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sha() -> [u8; 32] {
        let mut out = [0u8; 32];
        for index in 0..32 {
            out[index] = index as u8;
        }
        out
    }

    #[test]
    fn marker_round_trip() {
        let marker = Marker::new_pending(4096, sha());
        let mut buffer = [0u8; 256];
        let text = marker.encode_text(&mut buffer).expect("encode");
        let parsed = Marker::parse(text.as_bytes()).expect("parse");
        assert_eq!(parsed, marker);
        assert!(parsed.state == State::Pending);
        assert_eq!(parsed.attempts, 0);
    }

    #[test]
    fn malformed_marker_is_refused_and_boots_old() {
        for bad in [
            &b""[..],
            b"version=2\nstate=pending\nsize=1\nsha256=0000000000000000000000000000000000000000000000000000000000000000\n",
            b"version=1\nstate=wat\nsize=1\nsha256=0000000000000000000000000000000000000000000000000000000000000000\n",
            b"version=1\nstate=pending\nsize=1\nsha256=xyz\n",
            b"version=1\nstate=pending\nsize=1\nextra=1\nsha256=0000000000000000000000000000000000000000000000000000000000000000\n",
        ] {
            assert!(Marker::parse(bad).is_none());
            let action = decide_boot(Some(bad));
            assert_eq!(action.choice, BootChoice::Old);
            assert_eq!(action.marker_write, None);
        }
        assert_eq!(decide_boot(None).event, BootEvent::NoMarker);
    }

    #[test]
    fn pending_update_counts_attempts_and_rolls_back() {
        let marker = Marker::new_pending(1234, sha());
        let mut buffer = [0u8; 256];
        let text = marker.encode_text(&mut buffer).unwrap();

        let first = decide_boot(Some(text.as_bytes()));
        assert_eq!(first.choice, BootChoice::New);
        assert_eq!(first.event, BootEvent::TryNew);
        let after_first = first.marker_write.expect("write attempt 1");
        assert_eq!(after_first.state, State::Pending);
        assert_eq!(after_first.attempts, 1);

        let mut buffer2 = [0u8; 256];
        let text2 = after_first.encode_text(&mut buffer2).unwrap();
        let second = decide_boot(Some(text2.as_bytes()));
        assert_eq!(second.choice, BootChoice::New);
        let after_second = second.marker_write.expect("write attempt 2");
        assert_eq!(after_second.state, State::Pending);
        assert_eq!(after_second.attempts, 2);

        let mut buffer3 = [0u8; 256];
        let text3 = after_second.encode_text(&mut buffer3).unwrap();
        let third = decide_boot(Some(text3.as_bytes()));
        assert_eq!(third.choice, BootChoice::Old);
        assert_eq!(third.event, BootEvent::Rollback);
        let failed = third.marker_write.expect("rollback marker");
        assert_eq!(failed.state, State::Failed);
        assert_eq!(failed.attempts, 2);

        let mut buffer4 = [0u8; 256];
        let text4 = failed.encode_text(&mut buffer4).unwrap();
        let later = decide_boot(Some(text4.as_bytes()));
        assert_eq!(later.choice, BootChoice::Old);
        assert_eq!(later.event, BootEvent::FailedOld);
        assert_eq!(later.marker_write, None);
    }

    #[test]
    fn confirmed_update_stays_on_new_image() {
        let mut marker = Marker::new_pending(99, sha());
        marker.state = State::Confirmed;
        marker.attempts = 1;
        let mut buffer = [0u8; 256];
        let text = marker.encode_text(&mut buffer).unwrap();
        let action = decide_boot(Some(text.as_bytes()));
        assert_eq!(action.choice, BootChoice::New);
        assert_eq!(action.event, BootEvent::Confirmed);
        assert_eq!(action.marker_write, None);
        assert_eq!(confirm_boot(Some(text.as_bytes())), None);
    }

    #[test]
    fn kernel_confirms_pending_and_loader_marks_load_failure() {
        let marker = Marker::new_pending(55, sha());
        let mut buffer = [0u8; 256];
        let text = marker.encode_text(&mut buffer).unwrap();

        let confirmed = confirm_boot(Some(text.as_bytes())).expect("confirm");
        assert_eq!(confirmed.state, State::Confirmed);
        assert_eq!(confirmed.sha256, sha());
        assert_eq!(confirmed.size, 55);

        let failed = mark_load_failed(Some(text.as_bytes())).expect("mark failed");
        assert_eq!(failed.state, State::Failed);
        assert_eq!(failed.attempts, 0);
        // A failed or confirmed marker is not marked failed again.
        let mut cbuf = [0u8; 256];
        let ctext = confirmed.encode_text(&mut cbuf).unwrap();
        assert_eq!(mark_load_failed(Some(ctext.as_bytes())), None);
    }

    #[test]
    fn broken_new_image_marks_failed_before_rollback() {
        // The loader counted one attempt on the staged image and then could
        // not start it (for example a truncated or garbage ELF).
        let marker = Marker::new_pending(4096, sha());
        let mut buffer = [0u8; 256];
        let text = marker.encode_text(&mut buffer).unwrap();
        let first = decide_boot(Some(text.as_bytes()));
        assert_eq!(first.choice, BootChoice::New);
        let attempt = first.marker_write.expect("attempt marker");
        assert_eq!(attempt.state, State::Pending);
        assert_eq!(attempt.attempts, 1);

        let mut attempt_buf = [0u8; 256];
        let attempt_text = attempt.encode_text(&mut attempt_buf).unwrap();
        let failed = mark_load_failed(Some(attempt_text.as_bytes())).expect("mark failed");
        assert_eq!(failed.state, State::Failed);
        assert_eq!(failed.attempts, 1);
        assert_eq!(failed.size, 4096);
        assert_eq!(failed.sha256, sha());

        let mut failed_buf = [0u8; 256];
        let failed_text = failed.encode_text(&mut failed_buf).unwrap();
        let next = decide_boot(Some(failed_text.as_bytes()));
        assert_eq!(next.choice, BootChoice::Old);
        assert_eq!(next.event, BootEvent::FailedOld);
        assert_eq!(next.marker_write, None);
    }

    #[test]
    fn successful_start_confirms_the_counted_attempt() {
        let marker = Marker::new_pending(777, sha());
        let mut buffer = [0u8; 256];
        let text = marker.encode_text(&mut buffer).unwrap();
        let first = decide_boot(Some(text.as_bytes()));
        assert_eq!(first.choice, BootChoice::New);
        let attempt = first.marker_write.expect("attempt marker");
        assert_eq!(attempt.attempts, 1);

        let mut attempt_buf = [0u8; 256];
        let attempt_text = attempt.encode_text(&mut attempt_buf).unwrap();
        let confirmed = confirm_boot(Some(attempt_text.as_bytes())).expect("confirm");
        assert_eq!(confirmed.state, State::Confirmed);
        assert_eq!(confirmed.attempts, 1);
        assert_eq!(confirmed.sha256, sha());

        let mut confirmed_buf = [0u8; 256];
        let confirmed_text = confirmed.encode_text(&mut confirmed_buf).unwrap();
        let next = decide_boot(Some(confirmed_text.as_bytes()));
        assert_eq!(next.choice, BootChoice::New);
        assert_eq!(next.event, BootEvent::Confirmed);
        assert_eq!(next.marker_write, None);
    }

    #[test]
    fn small_encode_buffer_is_refused() {
        let marker = Marker::new_pending(u64::MAX, sha());
        let mut small = [0u8; 16];
        assert_eq!(marker.encode(&mut small), None);
    }
}
