//! Safe buffer-size benchmarking.
//!
//! Throughput of a USB device is usually dominated by the device itself, but
//! chunk size still affects syscall overhead and write stability. This module
//! measures sequential write + sync throughput against a regular temporary file
//! only — never against a real block device — so it is always safe to run.

use crate::engine::errors::{EngineError, EngineResult};
use std::fs::OpenOptions;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Instant;

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub struct BufferBenchmark {
    pub buffer_size: usize,
    pub bytes: u64,
    pub elapsed_secs: f64,
    pub throughput_bps: f64,
    pub path: String,
}

fn bench_path(dir: &Path, buffer_size: usize) -> PathBuf {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    dir.join(format!(
        "onyx-bench-{}-{}-{}.tmp",
        std::process::id(),
        buffer_size,
        nanos
    ))
}

/// Write `total_bytes` sequentially to a temporary file in `dir` using
/// `buffer_size` chunks, synchronize it, and report throughput.
pub fn benchmark_buffer(
    dir: &Path,
    buffer_size: usize,
    total_bytes: u64,
    cancel: &AtomicBool,
) -> EngineResult<BufferBenchmark> {
    let buffer_size = buffer_size.clamp(4096, 64 * 1024 * 1024);
    let total_bytes = total_bytes.max(buffer_size as u64);
    let path = bench_path(dir, buffer_size);

    // A non-trivial repeated pattern avoids sparse/zero-only shortcuts.
    let pattern: Vec<u8> = (0..buffer_size)
        .map(|i| ((i as u32).wrapping_mul(2654435761) >> 24) as u8)
        .collect();

    let result = (|| -> EngineResult<(f64, f64)> {
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&path)
            .map_err(|e| EngineError::Other {
                message: format!("could not create benchmark file {}: {e}", path.display()),
            })?;
        let started = Instant::now();
        let mut written = 0u64;
        while written < total_bytes {
            if cancel.load(Ordering::Relaxed) {
                return Err(EngineError::Cancelled {
                    bytes_written: written,
                });
            }
            let want = (total_bytes - written).min(buffer_size as u64) as usize;
            file.write_all(&pattern[..want])
                .map_err(|e| EngineError::WriteFailed {
                    offset: written,
                    message: e.to_string(),
                    source: e,
                })?;
            written += want as u64;
        }
        file.flush().map_err(|e| EngineError::SyncFailed {
            message: e.to_string(),
            source: e,
        })?;
        file.sync_all().map_err(|e| EngineError::SyncFailed {
            message: e.to_string(),
            source: e,
        })?;
        let elapsed = started.elapsed().as_secs_f64();
        if elapsed <= 0.0 {
            return Ok((0.0, 0.0));
        }
        Ok((elapsed, total_bytes as f64 / elapsed))
    })();

    let _ = std::fs::remove_file(&path);
    let (elapsed_secs, throughput_bps) = result?;
    Ok(BufferBenchmark {
        buffer_size,
        bytes: total_bytes,
        elapsed_secs,
        throughput_bps,
        path: dir.display().to_string(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicBool;
    use tempfile::tempdir;

    #[test]
    fn benchmarks_each_buffer_size_and_cleans_up() {
        let dir = tempdir().unwrap();
        let cancel = AtomicBool::new(false);
        for bs in [4 * 1024 * 1024usize, 8 * 1024 * 1024, 16 * 1024 * 1024] {
            let r = benchmark_buffer(dir.path(), bs, 8 * 1024 * 1024, &cancel).unwrap();
            assert_eq!(r.buffer_size, bs);
            assert!(r.throughput_bps > 0.0);
            assert!(r.elapsed_secs > 0.0);
        }
        let leftovers: Vec<_> = std::fs::read_dir(dir.path())
            .unwrap()
            .filter_map(|e| e.ok())
            .collect();
        assert!(leftovers.is_empty(), "benchmark files must be removed");
    }

    #[test]
    fn benchmark_honours_cancellation() {
        let dir = tempdir().unwrap();
        let cancel = AtomicBool::new(true);
        let err = benchmark_buffer(dir.path(), 4096, 16_384, &cancel).unwrap_err();
        assert!(matches!(err, EngineError::Cancelled { .. }));
    }
}
