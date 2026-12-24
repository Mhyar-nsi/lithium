//! Bounded on-disk deployment logs.

use std::fs::{File, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use chrono::Utc;
use lithium_core::Result;

/// Default maximum size of one deployment log file (2 MiB).
pub const DEFAULT_MAX_LOG_BYTES: u64 = 2 * 1024 * 1024;

/// Severity used in deployment logs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LogLevel {
    Info,
    Warn,
    Error,
    State,
}

impl LogLevel {
    pub fn label(self) -> &'static str {
        match self {
            Self::Info => "INFO",
            Self::Warn => "WARN",
            Self::Error => "ERROR",
            Self::State => "STATE",
        }
    }
}

struct LogInner {
    file: File,
    written: u64,
    truncated: bool,
}

/// Thread-safe, size-bounded log writer for one deployment.
pub struct LogSink {
    path: PathBuf,
    max_bytes: u64,
    inner: Mutex<LogInner>,
}

impl LogSink {
    /// Create a log file, truncating any previous file at the same path.
    pub fn create(path: &Path, max_bytes: u64) -> Result<Self> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let file = OpenOptions::new()
            .create(true)
            .write(true)
            .truncate(true)
            .open(path)?;
        Ok(Self {
            path: path.to_path_buf(),
            max_bytes,
            inner: Mutex::new(LogInner {
                file,
                written: 0,
                truncated: false,
            }),
        })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Append one message. Multi-line messages are written line by line.
    pub fn log(&self, level: LogLevel, message: &str) {
        let mut lines: Vec<&str> = message.lines().collect();
        if lines.is_empty() {
            lines.push("");
        }
        let Ok(mut inner) = self.inner.lock() else {
            return;
        };
        for line in lines {
            if inner.truncated {
                break;
            }
            let clean = sanitize_line(line);
            let timestamp = Utc::now().format("%Y-%m-%dT%H:%M:%SZ");
            let entry = format!("{timestamp} [{}] {clean}\n", level.label());
            let entry_len = entry.len() as u64;
            if inner.written + entry_len > self.max_bytes {
                let notice = "2026-01-01T00:00:00Z [WARN] log truncated: size limit reached\n";
                let _ = inner.file.write_all(notice.as_bytes());
                inner.truncated = true;
                break;
            }
            if inner.file.write_all(entry.as_bytes()).is_err() {
                break;
            }
            inner.written += entry_len;
        }
        let _ = inner.file.flush();
    }

    pub fn info(&self, message: impl AsRef<str>) {
        self.log(LogLevel::Info, message.as_ref());
    }

    pub fn warn(&self, message: impl AsRef<str>) {
        self.log(LogLevel::Warn, message.as_ref());
    }

    pub fn error(&self, message: impl AsRef<str>) {
        self.log(LogLevel::Error, message.as_ref());
    }

    pub fn state(&self, message: impl AsRef<str>) {
        self.log(LogLevel::State, message.as_ref());
    }
}

fn sanitize_line(line: &str) -> String {
    line.chars()
        .filter(|c| *c != '\r' && (*c == '\t' || !c.is_control()))
        .take(4000)
        .collect()
}

/// Read the last `max_bytes` of a log file as UTF-8 text. The file is never
/// loaded beyond the requested bound.
pub fn read_log_tail(path: &Path, max_bytes: u64) -> Result<String> {
    let mut file = match File::open(path) {
        Ok(file) => file,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(String::new()),
        Err(e) => {
            return Err(lithium_core::LithiumError::Io {
                path: path.to_path_buf(),
                source: e,
            })
        }
    };
    let len = file.metadata()?.len();
    let start = len.saturating_sub(max_bytes);
    file.seek(SeekFrom::Start(start))?;
    let mut buf = Vec::with_capacity((len - start) as usize);
    file.read_to_end(&mut buf)?;
    let text = String::from_utf8_lossy(&buf).into_owned();
    if start > 0 {
        // Skip the partial first line.
        Ok(match text.find('\n') {
            Some(idx) => text[idx + 1..].to_string(),
            None => text,
        })
    } else {
        Ok(text)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_log(name: &str) -> PathBuf {
        std::env::temp_dir()
            .join(format!("lithium-log-{}", uuid::Uuid::new_v4()))
            .join(name)
    }

    #[test]
    fn writes_lines_with_levels() {
        let path = temp_log("dep.log");
        let sink = LogSink::create(&path, DEFAULT_MAX_LOG_BYTES).unwrap();
        sink.state("building");
        sink.info("line1\nline2");
        sink.error("failed");
        let text = read_log_tail(&path, DEFAULT_MAX_LOG_BYTES).unwrap();
        assert!(text.contains("[STATE] building"));
        assert!(text.contains("[INFO] line1"));
        assert!(text.contains("[INFO] line2"));
        assert!(text.contains("[ERROR] failed"));
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn truncates_at_size_limit() {
        let path = temp_log("bounded.log");
        let sink = LogSink::create(&path, 400).unwrap();
        for i in 0..100 {
            sink.info(format!("message number {i} with some padding text"));
        }
        let size = std::fs::metadata(&path).unwrap().len();
        assert!(size <= 520, "log size {size} exceeded bound");
        let text = read_log_tail(&path, 4096).unwrap();
        assert!(text.contains("log truncated"));
    }

    #[test]
    fn tail_reads_bounded_and_skips_partial_line() {
        let path = temp_log("tail.log");
        let sink = LogSink::create(&path, DEFAULT_MAX_LOG_BYTES).unwrap();
        for i in 0..50 {
            sink.info(format!("line {i:03}"));
        }
        let tail = read_log_tail(&path, 80).unwrap();
        assert!(tail.len() <= 80);
        assert!(tail.contains("line 049"));
        assert!(read_log_tail(Path::new("/nonexistent/nope.log"), 10)
            .unwrap()
            .is_empty());
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn control_characters_are_stripped() {
        let path = temp_log("control.log");
        let sink = LogSink::create(&path, DEFAULT_MAX_LOG_BYTES).unwrap();
        sink.info("bad\u{1b}[31mred\u{0}text");
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(!text.contains('\u{1b}'));
        assert!(!text.contains('\u{0}'));
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }
}
