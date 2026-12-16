//! Streaming SHA-256 helpers. Hashing is always incremental so multi-gigabyte
//! images are never loaded into memory.

use crate::engine::errors::{EngineError, EngineResult};
use sha2::{Digest, Sha256};
use std::fs::File;
use std::io::Read;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};

pub type Digest32 = [u8; 32];

/// Encode a 32-byte digest as lowercase hex.
pub fn to_hex(digest: &Digest32) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(64);
    for b in digest {
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 0x0f) as usize] as char);
    }
    out
}

/// Parse a 64-character hex digest.
pub fn from_hex(s: &str) -> Option<Digest32> {
    let s = s.trim();
    if s.len() != 64 || !s.is_ascii() {
        return None;
    }
    let mut out = [0u8; 32];
    let bytes = s.as_bytes();
    for i in 0..32 {
        let hi = hex_val(bytes[i * 2])?;
        let lo = hex_val(bytes[i * 2 + 1])?;
        out[i] = (hi << 4) | lo;
    }
    Some(out)
}

fn hex_val(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

/// Compute the SHA-256 of an entire file, streaming in `buffer_size` chunks.
///
/// `on_progress(bytes_done, total)` is called once per chunk. Cancellation is
/// checked between chunks.
pub fn sha256_file(
    path: &Path,
    buffer_size: usize,
    cancel: &AtomicBool,
    on_progress: &mut dyn FnMut(u64, u64),
) -> EngineResult<Digest32> {
    let mut file = File::open(path).map_err(|e| EngineError::ImageOpen {
        message: format!("{}: {e}", path.display()),
        source: e,
    })?;
    let meta = file.metadata().map_err(|e| EngineError::ImageOpen {
        message: format!("{}: {e}", path.display()),
        source: e,
    })?;
    if !meta.file_type().is_file() {
        return Err(EngineError::NotRegularFile);
    }
    let total = meta.len();
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; buffer_size.max(4096)];
    let mut done = 0u64;
    loop {
        if cancel.load(Ordering::Relaxed) {
            return Err(EngineError::Cancelled {
                bytes_written: done,
            });
        }
        let n = match file.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => n,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(e) => {
                return Err(EngineError::ImageOpen {
                    message: format!("{}: {e}", path.display()),
                    source: e,
                });
            }
        };
        hasher.update(&buf[..n]);
        done += n as u64;
        on_progress(done, total);
    }
    let out: Digest32 = hasher.finalize().into();
    Ok(out)
}

/// SHA-256 of an in-memory buffer. Used by tests and small metadata blocks.
pub fn sha256_bytes(data: &[u8]) -> Digest32 {
    let mut hasher = Sha256::new();
    hasher.update(data);
    hasher.finalize().into()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use tempfile::tempdir;

    #[test]
    fn known_sha256_vectors() {
        // SHA-256("abc") from FIPS 180-4 test vectors.
        let digest = sha256_bytes(b"abc");
        assert_eq!(
            to_hex(&digest),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        // SHA-256("") is well known.
        assert_eq!(
            to_hex(&sha256_bytes(b"")),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
    }

    #[test]
    fn hex_roundtrip_and_validation() {
        let digest = sha256_bytes(b"onyx");
        let hex = to_hex(&digest);
        assert_eq!(hex.len(), 64);
        assert_eq!(from_hex(&hex), Some(digest));
        assert_eq!(from_hex(&hex.to_ascii_uppercase()), Some(digest));
        assert_eq!(from_hex("short"), None);
        assert_eq!(from_hex(&"z".repeat(64)), None);
    }

    #[test]
    fn file_hash_matches_memory_hash_across_chunk_sizes() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("data.bin");
        let data: Vec<u8> = (0..(300_000u32)).map(|i| (i % 251) as u8).collect();
        std::fs::File::create(&path)
            .unwrap()
            .write_all(&data)
            .unwrap();
        let expected = sha256_bytes(&data);
        let cancel = AtomicBool::new(false);
        for buf in [512usize, 4096, 65_536, 1_000_000] {
            let mut calls = 0;
            let got = sha256_file(&path, buf, &cancel, &mut |_, _| calls += 1).unwrap();
            assert_eq!(got, expected, "chunk {buf}");
            assert!(calls >= 1);
        }
    }

    #[test]
    fn hash_of_multi_chunk_file_reports_progress_and_honours_cancel() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("data.bin");
        std::fs::write(&path, vec![7u8; 100_000]).unwrap();
        let cancel = AtomicBool::new(false);
        let mut last = 0;
        sha256_file(&path, 16_384, &cancel, &mut |done, total| {
            assert!(done <= total);
            last = done;
        })
        .unwrap();
        assert_eq!(last, 100_000);

        cancel.store(true, Ordering::Relaxed);
        let err = sha256_file(&path, 16_384, &cancel, &mut |_, _| {}).unwrap_err();
        assert!(matches!(err, EngineError::Cancelled { .. }));
    }

    #[test]
    fn missing_file_is_an_image_open_error() {
        let cancel = AtomicBool::new(false);
        let err = sha256_file(
            Path::new("/nonexistent/onyx-test.img"),
            4096,
            &cancel,
            &mut |_, _| {},
        )
        .unwrap_err();
        assert!(matches!(err, EngineError::ImageOpen { .. }));
    }
}
