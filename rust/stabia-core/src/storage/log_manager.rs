/// Manages per-session log files with rotation, compression, and concurrent I/O.
///
/// Equivalent to the C# `LogFileManager` class from `KodinnCli.Core.Storage`.
/// One directory per agent for its whole life — keyed on the stable agent id so everything
/// an agent ever logged lands together.
///
/// Log I/O is diagnostic and best-effort — write failures must not be treated as job failures.

use std::collections::HashMap;
use std::fs::File;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex as StdMutex};

use anyhow::Result;
use lazy_static::lazy_static;

// ============================================================================
// LogFileManager
// ============================================================================

/// Default maximum number of lines before rotation kicks in.
const DEFAULT_MAX_LINES: usize = 10_000;

/// Per-file locks ensuring one writer at a time per path.
/// Mirrors C# `ConcurrentDictionary<string, SemaphoreSlim> Locks`.
lazy_static! {
    static ref FILE_LOCKS: StdMutex<HashMap<PathBuf, Arc<StdMutex<()>>>> =
        StdMutex::new(HashMap::new());
}

/// Manages per-session log files under `logs/<session_id>/app.log`.
#[derive(Debug, Clone)]
pub struct LogFileManager {
    /// Base directory where session logs live.
    base_dir: PathBuf,
}

impl LogFileManager {
    /// Create a manager rooted at the given base directory.
    ///
    /// Logs will be written under `{base_dir}/sessions/{session_id}/app.log`.
    pub fn new(base_dir: &Path) -> Self {
        Self {
            base_dir: base_dir.to_path_buf(),
        }
    }

    /// Ensure the session log directory exists, returning its path.
    ///
    /// Creates `{base_dir}/sessions/{session_id}` if it doesn't already exist.
    /// Equivalent to `Directory.CreateDirectory` from the C# implementation.
    pub fn ensure_session_logs(&self, session_id: &str) -> Result<PathBuf> {
        let dir = self.base_dir.join("sessions").join(session_id);
        std::fs::create_dir_all(&dir)?;
        Ok(dir)
    }

    /// Rotate the log file if it exceeds `max_lines` (default 10_000).
    ///
    /// Rotation strategy:
    /// 1. Count existing lines in the file.
    /// 2. If count >= `max_lines`, rename the current file:
    ///    - If `flate2` is linked and usable, compress to `.log.gz`.
    ///    - Otherwise, rename to `.log.old`.
    /// 3. Create a fresh empty log file.
    ///
    /// This matches the C# behavior where rotation is triggered when size exceeds limits.
    pub fn rotate_if_needed(&self, log_path: &Path, max_lines: usize) -> Result<()> {
        if !log_path.exists() {
            return Ok(());
        }

        // Count lines efficiently
        let line_count = count_lines(log_path)?;
        if line_count < max_lines {
            return Ok(());
        }

        // Perform rotation
        self.rotate_log(log_path, max_lines)
    }

    /// Attempt actual rotation of the log file.
    fn rotate_log(&self, log_path: &Path, _max_lines: usize) -> Result<()> {
        // Rename current log to rotated name with timestamp
        let timestamp = chrono::Utc::now().format("%Y%m%dT%H%M%S");
        let rotated_name = format!(
            "{}.{}.log",
            log_path.file_stem().unwrap_or_default().to_str().unwrap_or("log"),
            timestamp
        );
        let rotated_path = log_path.with_file_name(rotated_name);

        // Try gzip compression first
        match try_compress_to_gzip(log_path, &rotated_path) {
            Ok(_) => {
                tracing::debug!("Rotated {} to .gz", log_path.display());
                // Create fresh log file
                File::create(log_path)?;
                return Ok(());
            }
            Err(e) => {
                tracing::warn!(
                    "Gzip compression failed for {}, falling back to plain rename: {}",
                    log_path.display(),
                    e
                );
            }
        }

        // Fallback: rename without compression
        let fallback_name = format!(
            "{}.old",
            log_path.file_stem().unwrap_or_default().to_str().unwrap_or("log")
        );
        let fallback_path = log_path.with_file_name(fallback_name);

        std::fs::rename(log_path, &fallback_path)?;

        // Create fresh log file
        File::create(log_path)?;

        Ok(())
    }

    /// Write a single line to a session log file.
    ///
    /// Format: `{base_dir}/sessions/{session_id}/app.log`.
    /// Automatically rotates if the file exceeds `DEFAULT_MAX_LINES`.
    ///
    /// Uses file-level locking via [`FILE_LOCKS`] to prevent concurrent writes
    /// from interleaving or losing data (mirrors the C# `SemaphoreSlim` pattern).
    pub fn write_log(&self, session_id: &str, line: &str) -> Result<()> {
        let dir = self.ensure_session_logs(session_id)?;
        let log_path = dir.join("app.log");

        // Acquire lock for this specific file
        let lock = {
            let mut locks = FILE_LOCKS.lock().await;
            locks
                .entry(log_path.clone())
                .or_insert_with(|| Arc::new(Mutex::new(())))
                .clone()
        };

        let _guard = lock.lock().await;

        // Check if rotation is needed
        self.rotate_if_needed(&log_path, DEFAULT_MAX_LINES)?;

        // Append the line
        let mut file = File::options()
            .create(true)
            .append(true)
            .open(&log_path)?;
        writeln!(file, "{}", line)?;
        file.flush()?;

        Ok(())
    }

    /// Read the last N lines from a session's log file.
    ///
    /// If `lines_from_end` is `None`, reads the entire file.
    /// Returns lines in chronological order (oldest first among those returned).
    /// Returns empty vec if the file doesn't exist.
    pub fn read_logs(
        &self,
        session_id: &str,
        lines_from_end: Option<usize>,
    ) -> Result<Vec<String>> {
        let dir = self.base_dir.join("sessions").join(session_id);
        let log_path = dir.join("app.log");

        if !log_path.exists() {
            return Ok(vec![]);
        }

        let reader = BufReader::new(File::open(&log_path)?);
        let all_lines: Vec<String> = reader
            .lines()
            .filter_map(|l| l.ok())
            .collect();

        let result = match lines_from_end {
            Some(n) => {
                if n == 0 || all_lines.is_empty() {
                    vec![]
                } else {
                    let start = if n >= all_lines.len() {
                        0
                    } else {
                        all_lines.len() - n
                    };
                    all_lines[start..].to_vec()
                }
            }
            None => all_lines,
        };

        Ok(result)
    }

    /// Get the base directory path.
    pub fn base_dir(&self) -> &Path {
        &self.base_dir
    }
}

// ============================================================================
// Helper functions
// ============================================================================

/// Count lines in a file efficiently.
fn count_lines(path: &Path) -> Result<usize> {
    let file = File::open(path)?;
    let reader = BufReader::new(file);
    Ok(reader.lines().count())
}

/// Attempt to compress a log file using flate2's Gzip writer.
/// Falls back gracefully if flate2 is not available or the operation fails.
fn try_compress_to_gzip(src_path: &Path, dst_path: &Path) -> Result<()> {
    // Only try gzip if flate2 feature is linked
    #[cfg(feature = "gzip")]
    {
        let src = File::open(src_path)?;
        let dst = File::create(dst_path)?;

        let encoder = flate2::write::GzEncoder::new(
            dst,
            flate2::Compression::default(),
        );
        let mut writer = BufWriter::new(encoder);

        // Stream lines through compressor
        let reader = BufReader::new(src);
        for line_result in reader.lines() {
            let line = line_result?;
            writeln!(writer, "{}", line)?;
        }

        writer.flush()?;
        drop(writer);

        Ok(())
    }

    // Without the gzip feature, report the error clearly
    #[cfg(not(feature = "gzip"))]
    {
        Err(anyhow::anyhow!(
            "Gzip compression not available — flate2 feature not enabled"
        ))
    }
}
