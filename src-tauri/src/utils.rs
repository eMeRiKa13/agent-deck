//! Cross-provider helpers for normalizing local paths, timestamps, text, and quota values.

use std::{
    fs::File,
    io::{Read, Seek, SeekFrom},
    path::Path,
    time::{SystemTime, UNIX_EPOCH},
};

use chrono::DateTime;

use crate::domain::UiText;

/// Resolve the current user's home directory for provider-owned local data.
pub fn home_dir() -> Result<std::path::PathBuf, String> {
    dirs::home_dir().ok_or_else(|| "Dossier personnel introuvable".to_string())
}

/// Return Unix time in milliseconds without panicking if the system clock is invalid.
pub fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_millis() as i64)
        .unwrap_or_default()
}

/// Normalize provider timestamps that may be expressed in seconds or milliseconds.
pub fn normalize_epoch_ms(value: i64) -> i64 {
    if value > 0 && value < 10_000_000_000 {
        value * 1_000
    } else {
        value
    }
}

/// Collapse whitespace and shorten user-facing text without splitting Unicode characters.
pub fn truncate(value: &str, limit: usize) -> String {
    let clean = value.split_whitespace().collect::<Vec<_>>().join(" ");
    if clean.chars().count() <= limit {
        return clean;
    }
    let shortened = clean
        .chars()
        .take(limit.saturating_sub(1))
        .collect::<String>();
    format!("{shortened}…")
}

/// Derive a display-safe project name while preserving the localized empty-path fallback.
pub fn project_name(path: &str) -> UiText {
    Path::new(path)
        .file_name()
        .and_then(|value| value.to_str())
        .filter(|value| !value.is_empty())
        .map(UiText::from)
        .unwrap_or_else(|| UiText::message("generated.localProject"))
}

/// Parse an optional RFC 3339 event timestamp or normalize its numeric fallback.
pub fn event_timestamp_ms(timestamp: Option<&str>, fallback_ms: i64) -> i64 {
    timestamp
        .and_then(|value| DateTime::parse_from_rfc3339(value).ok())
        .map(|value| value.timestamp_millis())
        .unwrap_or_else(|| normalize_epoch_ms(fallback_ms))
}

/// Normalize an optional epoch-based quota reset timestamp.
pub fn reset_at_ms_from_epoch(timestamp_seconds: Option<i64>) -> Option<i64> {
    timestamp_seconds.map(normalize_epoch_ms)
}

/// Convert an optional RFC 3339 quota reset timestamp to milliseconds.
pub fn reset_at_ms_from_iso(timestamp: Option<&str>) -> Option<i64> {
    timestamp
        .and_then(|value| DateTime::parse_from_rfc3339(value).ok())
        .map(|value| value.timestamp_millis())
}

// The macOS kernel rejects links in any component, including a parent swapped
// between discovery and open. Non-blocking open also avoids waiting on a FIFO.
pub fn regular_file(path: &Path) -> std::io::Result<File> {
    let mut options = File::options();
    options.read(true);
    #[cfg(target_os = "macos")]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NOFOLLOW_ANY | libc::O_NONBLOCK);
    }
    let file = options.open(path)?;
    if !file.metadata()?.is_file() {
        return Err(std::io::ErrorKind::InvalidInput.into());
    }
    Ok(file)
}

pub fn read_limited(path: &Path, max: u64) -> std::io::Result<Vec<u8>> {
    let mut bytes = Vec::new();
    regular_file(path)?.take(max + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > max {
        return Err(std::io::ErrorKind::InvalidData.into());
    }
    Ok(bytes)
}

pub const READ_ONLY: rusqlite::OpenFlags = rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY
    .union(rusqlite::OpenFlags::SQLITE_OPEN_NO_MUTEX)
    .union(rusqlite::OpenFlags::SQLITE_OPEN_NOFOLLOW);

#[derive(Debug)]
pub struct Tail {
    pub lines: Vec<String>,
    pub truncated: bool,
}

/// Ignore a partial leading record before decoding. Limit the actual read even
/// when the provider keeps appending after the initial metadata check.
pub fn tail_lines(path: &Path, max_bytes: u64, max_records: usize) -> Result<Tail, String> {
    let mut file = regular_file(path).map_err(|error| error.to_string())?;
    let size = file.metadata().map_err(|error| error.to_string())?.len();
    let start = size.saturating_sub(max_bytes);
    let offset = start.saturating_sub(1);
    file.seek(SeekFrom::Start(offset))
        .map_err(|error| error.to_string())?;
    let mut bytes = Vec::new();
    file.take(size - offset)
        .read_to_end(&mut bytes)
        .map_err(|error| error.to_string())?;
    let complete = if start == 0 {
        &bytes[..]
    } else {
        bytes.splitn(2, |b| *b == b'\n').nth(1).unwrap_or_default()
    };
    let content =
        std::str::from_utf8(complete).map_err(|_| "Contenu UTF-8 invalide".to_string())?;
    let mut records = content.lines().rev();
    let mut lines: Vec<_> = records
        .by_ref()
        .take(max_records)
        .map(str::to_owned)
        .collect();
    lines.reverse();
    Ok(Tail {
        lines,
        truncated: start > 0 || records.next().is_some(),
    })
}

/// Round and constrain provider percentages to the UI's 0–100 range.
pub fn clamp_percent(value: f64) -> u8 {
    value.clamp(0.0, 100.0).round() as u8
}

// macOS exposes the test directory through /var, a link to /private/var.
// Resolve only this trusted test root, never a provider-supplied path.
#[cfg(test)]
pub fn test_dir() -> std::path::PathBuf {
    std::env::temp_dir().canonicalize().unwrap()
}

#[cfg(test)]
mod tests {
    use std::{fs, path::PathBuf, time::SystemTime};

    use super::*;

    fn temporary_file(name: &str, content: &[u8]) -> PathBuf {
        let unique = SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("clock after Unix epoch")
            .as_nanos();
        let path = crate::utils::test_dir().join(format!(
            "agent-deck-{name}-{}-{unique}.jsonl",
            std::process::id()
        ));
        fs::write(&path, content).expect("write temporary file");
        path
    }

    #[test]
    fn oversized_files_and_old_records_do_not_enter_the_snapshot() {
        let path = temporary_file("bounded", b"one\ntwo\nthree\n");
        assert!(read_limited(&path, 13).is_err());
        assert_eq!(read_limited(&path, 14).unwrap().len(), 14);
        let tail = tail_lines(&path, 100, 2).unwrap();
        assert!(tail.truncated);
        assert_eq!(tail.lines, ["two", "three"]);
        let exact = tail_lines(&path, 10, 10).unwrap();
        assert_eq!(exact.lines, ["two", "three"]);
        fs::remove_file(path).unwrap();
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn refuses_linked_files_and_directories() {
        let path = temporary_file("ordinary", b"fixture");
        let link = path.with_extension("alias");
        std::os::unix::fs::symlink(&path, &link).unwrap();
        assert!(regular_file(&link).is_err());
        assert!(rusqlite::Connection::open_with_flags(&link, READ_ONLY).is_err());
        fs::remove_file(&link).unwrap();
        std::os::unix::fs::symlink(path.parent().unwrap(), &link).unwrap();
        assert!(regular_file(&link.join(path.file_name().unwrap())).is_err());
        fs::remove_file(link).unwrap();
        fs::remove_file(path).unwrap();
    }

    #[test]
    fn tail_lines_discards_a_record_when_offset_splits_utf8() {
        let content = "discard 😀 record\nfirst complete\nsecond complete\n";
        let path = temporary_file("utf8-tail", content.as_bytes());
        let emoji_offset = content.find('😀').expect("emoji offset") as u64;
        let max_bytes = content.len() as u64 - emoji_offset - 1;

        let lines = tail_lines(&path, max_bytes, 10).expect("valid UTF-8 tail");

        fs::remove_file(path).ok();
        assert!(lines.truncated);
        assert_eq!(lines.lines, ["first complete", "second complete"]);
    }

    #[test]
    fn tail_lines_reports_invalid_utf8_in_complete_records() {
        let path = temporary_file("invalid-utf8", b"valid\ninvalid \xff\n");

        let error = tail_lines(&path, 1_024, 10).expect_err("invalid UTF-8 should be reported");

        fs::remove_file(path).ok();
        assert!(error.contains("UTF-8 invalide"));
    }
}
