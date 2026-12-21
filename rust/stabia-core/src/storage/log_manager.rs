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

const DEFAULT_MAX_LINES: usize = 10_000;

lazy_static! {
    static ref FILE_LOCKS: StdMutex<HashMap<PathBuf, Arc<StdMutex<()>>>> =
        StdMutex::new(HashMap::new());
}

#[derive(Debug, Clone)]
pub struct LogFileManager {
    base_dir: PathBuf,
}

impl LogFileManager {
    pub fn new(base_dir: &Path) -> Self {
        Self {
            base_dir: base_dir.to_path_buf(),
        }
    }

    pub fn ensure_session_logs(&self, session_id: &str) -> Result<PathBuf> {
        let dir = self.base_dir.join("sessions").join(session_id);
        std::fs::create_dir_all(&dir)?;
        Ok(dir)
    }

    pub fn rotate_if_needed(&self, log_path: &Path, max_lines: usize) -> Result<()> {
        if !log_path.exists() {
            return Ok(());
        }

        let line_count = count_lines(log_path)?;
        if line_count < max_lines {
            return Ok(());
        }

        self.rotate_log(log_path, max_lines)
    }

    fn rotate_log(&self, log_path: &Path, _max_lines: usize) -> Result<()> {
        let timestamp = chrono::Utc::now().format("%Y%m%dT%H%M%S");
        let rotated_name = format!(
            "{}.{}.log",
            log_path.file_stem().unwrap_or_default().to_str().unwrap_or("log"),
            timestamp
        );
        let rotated_path = log_path.with_file_name(rotated_name);

        match try_compress_to_gzip(log_path, &rotated_path) {
            Ok(_) => {
                tracing::debug!("Rotated {} to .gz", log_path.display());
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

        let fallback_name = format!(
            "{}.old",
            log_path.file_stem().unwrap_or_default().to_str().unwrap_or("log")
        );
        let fallback_path = log_path.with_file_name(fallback_name);

        std::fs::rename(log_path, &fallback_path)?;
        File::create(log_path)?;

        Ok(())
    }

    /// Thread-safe log writer using [`FILE_LOCKS`] (one permit per file path).
    /// This mirrors the C# `SemaphoreSlim` concurrency pattern.
    pub fn write_log(&self, session_id: &str, line: &str) -> Result<()> {
        let dir = self.ensure_session_logs(session_id)?;
        let log_path = dir.join("app.log");

        // Acquire or create a per-file lock
        let lock = {
            let mut locks = FILE_LOCKS.lock().unwrap();
            locks
                .entry(log_path.clone())
                .or_insert_with(|| Arc::new(StdMutex::new(())))
                .clone()
        };

        let _guard = lock.lock().unwrap();

        // Check if rotation is needed
        self.rotate_if_needed(&log_path, DEFAULT_MAX_LINES)?;

        let mut file = File::options()
            .create(true)
            .append(true)
            .open(&log_path)?;
        writeln!(file, "{}", line)?;
        file.flush()?;

        Ok(())
    }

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

    pub fn base_dir(&self) -> &Path {
        &self.base_dir
    }
}

fn count_lines(path: &Path) -> Result<usize> {
    let file = File::open(path)?;
    let reader = BufReader::new(file);
    Ok(reader.lines().count())
}

fn try_compress_to_gzip(src_path: &Path, dst_path: &Path) -> Result<()> {
    #[cfg(feature = "gzip")]
    {
        let src = File::open(src_path)?;
        let dst = File::create(dst_path)?;
        let encoder = flate2::write::GzEncoder::new(
            dst,
            flate2::Compression::default(),
        );
        let mut writer = BufWriter::new(encoder);
        let reader = BufReader::new(src);
        for line_result in reader.lines() {
            let line = line_result?;
            writeln!(writer, "{}", line)?;
        }
        writer.flush()?;
        drop(writer);
        Ok(())
    }

    #[cfg(not(feature = "gzip"))]
    {
        Err(anyhow::anyhow!(
            "Gzip compression not available — flate2 feature not enabled"
        ))
    }
}
