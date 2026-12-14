//! Session log: one timestamped line per event, appended to
//! `~/.config/rawst-tui/log` and emptied at every start. Logging must
//! never break the app, so every write failure is ignored.

use std::fs::{File, OpenOptions};
use std::io::Write;
use std::path::PathBuf;
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};

static LOG: Mutex<Option<File>> = Mutex::new(None);

/// Where the log lives: ~/.config/rawst-tui/log. A home directory that
/// cannot be resolved leaves logging disabled for the session.
pub fn log_path() -> Option<PathBuf> {
    std::env::var_os("HOME").map(|h| {
        let mut p = PathBuf::from(h);
        p.push(".config");
        p.push("rawst-tui");
        p.push("log");
        p
    })
}

/// Open (and truncate) the session log. Best effort: a failure disables
/// logging for the session and is otherwise ignored.
pub fn init() {
    let Some(path) = log_path() else { return };
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let file = OpenOptions::new()
        .create(true)
        .write(true)
        .truncate(true)
        .open(path);
    if let Ok(file) = file {
        *LOG.lock().unwrap_or_else(|e| e.into_inner()) = Some(file);
    }
}

/// Append one event line: ISO timestamp, tag, detail.
pub fn line(tag: &str, detail: &str) {
    let mut guard = LOG.lock().unwrap_or_else(|e| e.into_inner());
    let Some(file) = guard.as_mut() else { return };
    let stamp = iso_timestamp(SystemTime::now());
    let _ = writeln!(file, "{stamp} [{tag}] {detail}");
}

/// Civil UTC timestamp, "YYYY-MM-DDTHH:MM:SSZ". No third-party crate:
/// the date is computed from days since the epoch with the standard
/// civil-from-days algorithm (Howard Hinnant, public domain).
fn iso_timestamp(now: SystemTime) -> String {
    let secs = now
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let days = (secs / 86_400) as i64;
    let (y, m, d) = civil_from_days(days);
    let rem = secs % 86_400;
    format!(
        "{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}Z",
        rem / 3600,
        rem / 60 % 60,
        rem % 60
    )
}

fn civil_from_days(z: i64) -> (i64, u64, u64) {
    let z = z + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u64;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u64;
    (y + (m <= 2) as i64, m, d)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn timestamps_render_as_iso_utc() {
        let t = UNIX_EPOCH + std::time::Duration::from_secs(1_736_942_400);
        assert_eq!(iso_timestamp(t), "2025-01-15T12:00:00Z");
        assert_eq!(iso_timestamp(UNIX_EPOCH), "1970-01-01T00:00:00Z");
        // Leap day.
        let t = UNIX_EPOCH + std::time::Duration::from_secs(1_709_164_800);
        assert_eq!(iso_timestamp(t), "2024-02-29T00:00:00Z");
    }
}
