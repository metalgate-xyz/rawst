//! Timestamped probe log and evidence artifacts.

use std::fmt::Write as _;
use std::fs;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

/// One line per observation: `HH:MM:SS.mmm [phase] key=value`, hexdumps
/// indented under their event. Raw data phases land as numbered artifacts
/// beside the log.
pub struct ProbeLog {
    file: fs::File,
    start: SystemTime,
    out_dir: PathBuf,
    next_artifact: usize,
}

impl ProbeLog {
    pub fn new(out_dir: &Path, raf_path: Option<&Path>) -> anyhow::Result<Self> {
        fs::create_dir_all(out_dir)?;
        let file = fs::File::create(out_dir.join("log.txt"))?;
        let mut log = Self {
            file,
            start: SystemTime::now(),
            out_dir: out_dir.to_path_buf(),
            next_artifact: 1,
        };
        log.line("probe", "start", &format!("raf={raf_path:?}"));
        Ok(log)
    }

    fn stamp(&self) -> String {
        let ms = self.start.elapsed().map(|d| d.as_millis()).unwrap_or(0);
        let (s, ms) = (ms / 1000, ms % 1000);
        format!(
            "{:02}:{:02}:{:02}.{:03}",
            s / 3600,
            (s / 60) % 60,
            s % 60,
            ms
        )
    }

    /// Emit one `key=value` observation.
    pub fn line(&mut self, phase: &str, key: &str, value: &str) {
        let line = format!("{} [{}] {}={}\n", self.stamp(), phase, key, value);
        let _ = self.file.write_all(line.as_bytes());
        print!("{line}");
    }

    /// Emit an observation carrying a duration.
    pub fn timed(&mut self, phase: &str, key: &str, ms: u128) {
        self.line(phase, key, &format!("{ms}ms"));
    }

    /// Emit an observation whose value is a hex-encoded short value.
    pub fn hex(&mut self, phase: &str, key: &str, value: u64) {
        self.line(phase, key, &format!("0x{value:X}"));
    }

    /// Emit an error observation (probe phases continue past these).
    pub fn error(&mut self, phase: &str, key: &str, err: &dyn std::fmt::Display) {
        self.line(phase, key, &format!("{err}"));
    }

    /// Hexdump a byte slice under the current event, `len` bytes at most.
    pub fn dump(&mut self, phase: &str, key: &str, bytes: &[u8], len: usize) {
        let shown = &bytes[..bytes.len().min(len)];
        self.line(phase, key, &format!("len={} showing={len}", bytes.len()));
        for (n, chunk) in shown.chunks(16).enumerate() {
            let mut row = String::new();
            let _ = write!(row, "  {} [{}] {:04x}  ", self.stamp(), phase, n * 16);
            for b in chunk {
                let _ = write!(row, "{b:02x} ");
            }
            let pad = 16usize.saturating_sub(chunk.len()) * 3;
            let _ = write!(row, "{:pad$}", "");
            for b in chunk {
                let _ = write!(
                    row,
                    "{}",
                    if b.is_ascii_graphic() || *b == b' ' {
                        *b as char
                    } else {
                        '.'
                    }
                );
            }
            row.push('\n');
            let _ = self.file.write_all(row.as_bytes());
            print!("{row}");
        }
    }

    /// Save a data phase as a numbered artifact, logging its name.
    pub fn artifact(&mut self, phase: &str, key: &str, bytes: &[u8], ext: &str) -> PathBuf {
        let name = format!("{:02}_{}.{}", self.next_artifact, key, ext);
        self.next_artifact += 1;
        let path = self.out_dir.join(&name);
        let _ = fs::write(&path, bytes);
        self.line(
            phase,
            key,
            &format!("artifact={} bytes={}", name, bytes.len()),
        );
        path
    }
}
