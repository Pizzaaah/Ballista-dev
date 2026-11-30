use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use tracing_subscriber::fmt::MakeWriter;

const MAX_LOG_BYTES: u64 = 5 * 1024 * 1024; // 5 MiB per file (keeps current + 1 previous)

struct FileLogState {
    log_path: PathBuf,
    prev_path: PathBuf,
    max_bytes: u64,
    file: Option<File>,
    current_bytes: u64,
}

impl FileLogState {
    fn open(dir: &Path, max_bytes: u64) -> Self {
        let _ = fs::create_dir_all(dir);
        let log_path = dir.join("ballista.log");
        let prev_path = dir.join("ballista.prev.log");

        let mut state = Self {
            log_path,
            prev_path,
            max_bytes,
            file: None,
            current_bytes: 0,
        };
        state.reopen_or_rotate();
        state
    }

    fn reopen_or_rotate(&mut self) {
        if let Ok(meta) = fs::metadata(&self.log_path) {
            if meta.len() >= self.max_bytes {
                self.file = None;
                let _ = fs::rename(&self.log_path, &self.prev_path);
            }
        }
        match OpenOptions::new()
            .create(true)
            .append(true)
            .open(&self.log_path)
        {
            Ok(f) => {
                self.current_bytes = f.metadata().map(|m| m.len()).unwrap_or(0);
                self.file = Some(f);
            }
            Err(_) => {
                self.file = None;
                self.current_bytes = 0;
            }
        }
    }

    fn write_bytes(&mut self, buf: &[u8]) {
        if buf.is_empty() {
            return;
        }
        if self.current_bytes.saturating_add(buf.len() as u64) >= self.max_bytes {
            if let Some(ref mut f) = self.file {
                let _ = f.flush();
            }
            self.file = None;
            let _ = fs::rename(&self.log_path, &self.prev_path);
            self.reopen_or_rotate();
        }
        if self.file.is_none() {
            self.reopen_or_rotate();
        }
        if let Some(ref mut f) = self.file {
            if f.write_all(buf).is_ok() {
                let _ = f.flush();
                self.current_bytes = self.current_bytes.saturating_add(buf.len() as u64);
            }
        }
    }
}

static FILE_LOG: OnceLock<Mutex<FileLogState>> = OnceLock::new();

/// Resolves the standard Freedesktop Ballista logs directory (`~/.local/share/ballista/logs`).
pub fn logs_dir() -> PathBuf {
    let base = std::env::var_os("XDG_DATA_HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".local/share")))
        .unwrap_or_else(|| PathBuf::from("/tmp"));
    base.join("ballista").join("logs")
}

/// Ensures the logs directory exists on disk and returns its path.
pub fn ensure_logs_dir() -> PathBuf {
    let dir = logs_dir();
    let _ = fs::create_dir_all(&dir);
    dir
}

/// Returns the active Ballista log file path (`~/.local/share/ballista/logs/ballista.log`).
pub fn log_file_path() -> PathBuf {
    logs_dir().join("ballista.log")
}

fn global_file_log() -> &'static Mutex<FileLogState> {
    FILE_LOG.get_or_init(|| Mutex::new(FileLogState::open(&logs_dir(), MAX_LOG_BYTES)))
}

struct DualLogWriter;

impl Write for DualLogWriter {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let _ = io::stderr().write_all(buf);
        if let Ok(mut guard) = global_file_log().lock() {
            guard.write_bytes(buf);
        }
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        let _ = io::stderr().flush();
        Ok(())
    }
}

#[derive(Clone, Copy)]
struct DualLogMakeWriter;

impl<'a> MakeWriter<'a> for DualLogMakeWriter {
    type Writer = DualLogWriter;

    fn make_writer(&'a self) -> Self::Writer {
        DualLogWriter
    }
}

/// Initializes Ballista's tracing subscriber to tee plain-text logs to both `stderr`
/// (captured by systemd/journald or terminal) and `~/.local/share/ballista/logs/ballista.log`.
pub fn init_logging() {
    let _ = global_file_log();
    let _ = tracing_subscriber::fmt()
        .with_ansi(false)
        .with_writer(DualLogMakeWriter)
        .try_init();
}

/// Appends a line emitted by a child process (Python compatibility bridge or native plugin)
/// to both `stderr` and `ballista.log` so shared troubleshooting logs include full plugin diagnostics.
pub fn append_child_stderr_line(source: &str, line: &str) {
    let trimmed = line.trim_end_matches(['\r', '\n']);
    if trimmed.is_empty() {
        return;
    }
    let formatted = format!("[{source}] {trimmed}\n");
    let _ = io::stderr().write_all(formatted.as_bytes());
    if let Ok(mut guard) = global_file_log().lock() {
        guard.write_bytes(formatted.as_bytes());
    }
}

#[cfg(test)]
mod tests {
    use super::FileLogState;
    use std::fs;
    use std::time::{SystemTime, UNIX_EPOCH};

    #[test]
    fn rotates_log_file_when_threshold_exceeded() {
        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let tmp_dir = std::env::temp_dir().join(format!("ballista_log_test_{stamp}"));
        let mut st = FileLogState::open(&tmp_dir, 64);

        st.write_bytes(b"first-line-of-diagnostics-1234567890\n");
        assert!(st.log_path.exists());
        assert!(!st.prev_path.exists());

        // Trigger rotation past 64-byte cap
        st.write_bytes(b"second-line-that-pushes-over-the-64-byte-rotation-limit\n");
        assert!(st.log_path.exists());
        assert!(st.prev_path.exists());

        let prev = fs::read_to_string(&st.prev_path).unwrap();
        let cur = fs::read_to_string(&st.log_path).unwrap();
        assert!(prev.contains("first-line-of-diagnostics"));
        assert!(cur.contains("second-line-that-pushes-over"));

        let _ = fs::remove_dir_all(&tmp_dir);
    }
}
