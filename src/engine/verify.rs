//! Streaming readback verification.
//!
//! Two levels are supported and clearly distinguished in the UI:
//! * [`VerifyMode::Checksum`] — SHA-256 of the source compared with the SHA-256
//!   of the bytes read back from the target.
//! * [`VerifyMode::ByteForByte`] — every byte read back from the target is
//!   compared with the source image, and both SHA-256 digests are computed.
//!
//! Neither mode, nor a matching checksum, guarantees that an image will boot on
//! any particular computer. They only detect transport and media corruption.

use crate::engine::checksum::{Digest32, sha256_bytes, to_hex};
use crate::engine::errors::{EngineError, EngineResult};
use crate::engine::flash::Target;
use crate::engine::progress::{Phase, Progress, Tracker};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::fs::File;
use std::io::Read;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VerifyMode {
    /// Skip readback verification.
    None,
    /// Read the target back and compare SHA-256 digests with the source.
    Checksum,
    /// Read the target back and compare every byte with the source, plus digests.
    #[default]
    ByteForByte,
}

impl VerifyMode {
    pub fn label(self) -> &'static str {
        match self {
            Self::None => "Off",
            Self::Checksum => "Checksum",
            Self::ByteForByte => "Byte-for-byte",
        }
    }

    pub fn description(self) -> &'static str {
        match self {
            Self::None => {
                "Write and synchronize only. Fastest, but a write error may go unnoticed."
            }
            Self::Checksum => {
                "Read the target back and compare SHA-256 digests. Detects corruption \
                 that changes the checksum."
            }
            Self::ByteForByte => {
                "Read every byte back and compare it with the source, then compare \
                 SHA-256 digests. Strongest check ONYX offers."
            }
        }
    }

    pub fn enabled(self) -> bool {
        !matches!(self, Self::None)
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct VerificationReport {
    pub mode: VerifyMode,
    pub source_sha256: String,
    pub target_sha256: String,
    pub bytes_verified: u64,
    pub elapsed_secs: f64,
    pub average_bps: f64,
}

impl VerificationReport {
    pub fn hashes_match(&self) -> bool {
        self.source_sha256 == self.target_sha256
    }
}

/// Fill `buf` as far as possible, returning the number of bytes read (0 only at
/// true EOF). Handles short reads and `EINTR`, which raw block devices can emit.
fn read_fill<R: Read + ?Sized>(reader: &mut R, buf: &mut [u8]) -> std::io::Result<usize> {
    let mut filled = 0;
    while filled < buf.len() {
        match reader.read(&mut buf[filled..]) {
            Ok(0) => break,
            Ok(n) => filled += n,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(e),
        }
    }
    Ok(filled)
}

/// Verify a target reader against a source reader.
///
/// Both readers must be positioned at the start of the data. Exactly `total`
/// bytes are read from each. `on_progress` is called once per chunk with a
/// snapshot in [`Phase::Verifying`].
#[allow(clippy::too_many_arguments)]
pub fn verify_streams<R: Read + ?Sized, T: Read + ?Sized>(
    source: &mut R,
    target: &mut T,
    total: u64,
    mode: VerifyMode,
    buffer_size: usize,
    cancel: &AtomicBool,
    on_progress: &mut dyn FnMut(Progress),
) -> EngineResult<VerificationReport> {
    if mode == VerifyMode::None {
        return Ok(VerificationReport {
            mode,
            source_sha256: String::new(),
            target_sha256: String::new(),
            bytes_verified: 0,
            elapsed_secs: 0.0,
            average_bps: 0.0,
        });
    }

    let buf_size = buffer_size.clamp(512, 64 * 1024 * 1024);
    let mut src_buf = vec![0u8; buf_size];
    let mut tgt_buf = vec![0u8; buf_size];
    let mut tracker = Tracker::start(Phase::Verifying, total);
    let mut src_hasher = Sha256::new();
    let mut tgt_hasher = Sha256::new();

    on_progress(tracker.observe(0));

    let mut offset = 0u64;
    while offset < total {
        if cancel.load(Ordering::Relaxed) {
            return Err(EngineError::VerificationCancelled {
                bytes_written: offset,
            });
        }
        let want = (total - offset).min(buf_size as u64) as usize;

        let src_n =
            read_fill(source, &mut src_buf[..want]).map_err(|e| EngineError::ImageOpen {
                message: format!("reading source during verification: {e}"),
                source: e,
            })?;
        if src_n < want {
            return Err(EngineError::ImageChanged {
                expected: total,
                actual: offset + src_n as u64,
            });
        }

        let tgt_n = read_fill(target, &mut tgt_buf[..want])
            .map_err(|e| EngineError::read_io("reading back from the target", offset, e))?;
        if tgt_n < want {
            return Err(EngineError::ReadbackShort {
                expected: total,
                actual: offset + tgt_n as u64,
            });
        }

        src_hasher.update(&src_buf[..want]);
        tgt_hasher.update(&tgt_buf[..want]);

        if mode == VerifyMode::ByteForByte {
            if let Some(pos) = src_buf[..want]
                .iter()
                .zip(tgt_buf[..want].iter())
                .position(|(a, b)| a != b)
            {
                return Err(EngineError::VerifyMismatch {
                    offset: offset + pos as u64,
                    expected: src_buf[pos],
                    actual: tgt_buf[pos],
                });
            }
        }

        offset += want as u64;
        on_progress(tracker.observe(offset));
    }

    let source_digest: Digest32 = src_hasher.finalize().into();
    let target_digest: Digest32 = tgt_hasher.finalize().into();
    let source_sha256 = to_hex(&source_digest);
    let target_sha256 = to_hex(&target_digest);

    if source_sha256 != target_sha256 {
        return Err(EngineError::ChecksumMismatch {
            source_hash: source_sha256,
            target_hash: target_sha256,
        });
    }

    let final_progress = tracker.observe(total);
    Ok(VerificationReport {
        mode,
        source_sha256,
        target_sha256,
        bytes_verified: total,
        elapsed_secs: final_progress.elapsed_secs,
        average_bps: final_progress.average_bps,
    })
}

/// Verify that `target` (positioned at the start) reads back the same bytes as
/// the image file at `source_path`.
#[allow(clippy::too_many_arguments)]
pub fn verify_image_file(
    source_path: &Path,
    target: &mut dyn Target,
    total: u64,
    mode: VerifyMode,
    buffer_size: usize,
    cancel: &AtomicBool,
    on_progress: &mut dyn FnMut(Progress),
) -> EngineResult<VerificationReport> {
    if mode == VerifyMode::None {
        return verify_streams(
            &mut std::io::empty(),
            &mut std::io::empty(),
            0,
            mode,
            buffer_size,
            cancel,
            on_progress,
        );
    }
    let mut source = File::open(source_path).map_err(|e| EngineError::VerifySourceOpen {
        message: format!("{}: {e}", source_path.display()),
        source: e,
    })?;
    verify_streams(
        &mut source,
        target,
        total,
        mode,
        buffer_size,
        cancel,
        on_progress,
    )
}

/// Compute a SHA-256 digest for an in-memory slice (convenience for tests/UI).
pub fn digest_hex(data: &[u8]) -> String {
    to_hex(&sha256_bytes(data))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::errors::EngineError;

    /// A reader that returns at most `step` bytes per call to exercise partial
    /// reads on both source and target.
    struct Choppy<'a> {
        data: &'a [u8],
        pos: usize,
        step: usize,
    }
    impl Read for Choppy<'_> {
        fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
            if self.pos >= self.data.len() {
                return Ok(0);
            }
            let n = buf.len().min(self.step).min(self.data.len() - self.pos);
            buf[..n].copy_from_slice(&self.data[self.pos..self.pos + n]);
            self.pos += n;
            Ok(n)
        }
    }

    fn data(n: usize) -> Vec<u8> {
        (0..n).map(|i| ((i * 31 + 7) % 256) as u8).collect()
    }

    #[test]
    fn identical_streams_pass_both_modes_with_partial_reads() {
        let src = data(200_000);
        for mode in [VerifyMode::Checksum, VerifyMode::ByteForByte] {
            let mut s = Choppy {
                data: &src,
                pos: 0,
                step: 777,
            };
            let mut t = Choppy {
                data: &src,
                pos: 0,
                step: 513,
            };
            let cancel = AtomicBool::new(false);
            let mut last = 0;
            let report = verify_streams(
                &mut s,
                &mut t,
                src.len() as u64,
                mode,
                4096,
                &cancel,
                &mut |p| {
                    assert_eq!(p.phase, Phase::Verifying);
                    last = p.bytes_done;
                },
            )
            .unwrap();
            assert!(report.hashes_match());
            assert_eq!(report.bytes_verified, src.len() as u64);
            assert_eq!(last, src.len() as u64);
            assert_eq!(report.source_sha256, digest_hex(&src));
        }
    }

    #[test]
    fn single_bit_flip_is_located_in_byte_for_byte_mode() {
        let src = data(100_000);
        let mut dst = src.clone();
        dst[65_537] ^= 0x40;
        let cancel = AtomicBool::new(false);
        let mut s = &src[..];
        let mut t = &dst[..];
        let err = verify_streams(
            &mut s,
            &mut t,
            src.len() as u64,
            VerifyMode::ByteForByte,
            4096,
            &cancel,
            &mut |_| {},
        )
        .unwrap_err();
        match err {
            EngineError::VerifyMismatch {
                offset,
                expected,
                actual,
            } => {
                assert_eq!(offset, 65_537);
                assert_eq!(expected, src[65_537]);
                assert_eq!(actual, dst[65_537]);
            }
            other => panic!("unexpected error: {other}"),
        }
    }

    #[test]
    fn checksum_mode_detects_mismatch_even_without_byte_compare() {
        let src = data(50_000);
        let mut dst = src.clone();
        dst[10] ^= 1;
        let cancel = AtomicBool::new(false);
        let mut s = &src[..];
        let mut t = &dst[..];
        let err = verify_streams(
            &mut s,
            &mut t,
            src.len() as u64,
            VerifyMode::Checksum,
            8192,
            &cancel,
            &mut |_| {},
        )
        .unwrap_err();
        assert!(matches!(err, EngineError::ChecksumMismatch { .. }));
    }

    #[test]
    fn short_readback_is_reported_with_counts() {
        let src = data(20_000);
        let dst = src[..10_000].to_vec();
        let cancel = AtomicBool::new(false);
        let mut s = &src[..];
        let mut t = &dst[..];
        let err = verify_streams(
            &mut s,
            &mut t,
            src.len() as u64,
            VerifyMode::ByteForByte,
            4096,
            &cancel,
            &mut |_| {},
        )
        .unwrap_err();
        match err {
            EngineError::ReadbackShort { expected, actual } => {
                assert_eq!(expected, 20_000);
                assert_eq!(actual, 10_000);
            }
            other => panic!("unexpected error: {other}"),
        }
    }

    #[test]
    fn verification_can_be_cancelled() {
        let src = data(5_000_000);
        let cancel = AtomicBool::new(false);
        let mut seen = 0;
        let mut s = &src[..];
        let mut t = &src[..];
        let err = verify_streams(
            &mut s,
            &mut t,
            src.len() as u64,
            VerifyMode::ByteForByte,
            4096,
            &cancel,
            &mut |_| {
                seen += 1;
                if seen >= 2 {
                    cancel.store(true, Ordering::Relaxed);
                }
            },
        )
        .unwrap_err();
        assert!(matches!(err, EngineError::VerificationCancelled { .. }));
    }

    #[test]
    fn empty_streams_verify_trivially() {
        let cancel = AtomicBool::new(false);
        let mut s = &[][..];
        let mut t = &[][..];
        let report = verify_streams(
            &mut s,
            &mut t,
            0,
            VerifyMode::ByteForByte,
            4096,
            &cancel,
            &mut |_| {},
        )
        .unwrap();
        assert_eq!(report.bytes_verified, 0);
        assert_eq!(report.source_sha256, digest_hex(&[]));
    }
}
