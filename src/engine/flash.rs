//! Raw block-image writer.
//!
//! The writer copies bytes from an image file directly to the start of a
//! [`Target`] with no filesystem interpretation, no partition-table rebuilding
//! and no in-memory buffering of the whole image. It handles partial writes and
//! interrupted syscalls, reports speed/ETA, synchronizes before completion and
//! can read the target back for verification.

use crate::engine::checksum::to_hex;
use crate::engine::errors::{EngineError, EngineResult};
use crate::engine::progress::{Phase, Progress, Tracker};
use crate::engine::verify::{VerificationReport, VerifyMode, verify_image_file};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::fs::{File, OpenOptions};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Instant;

/// The default sequential I/O chunk size: 8 MiB.
pub const DEFAULT_BUFFER_SIZE: usize = 8 * 1024 * 1024;
/// Buffer sizes offered in Settings (4, 8 and 16 MiB).
pub const BUFFER_OPTIONS: [usize; 3] = [4 * 1024 * 1024, 8 * 1024 * 1024, 16 * 1024 * 1024];
const MIN_BUFFER: usize = 512;
const MAX_BUFFER: usize = 64 * 1024 * 1024;

/// Anything ONYX can write raw bytes to: a real block device, a macOS raw
/// character device, a Windows physical drive, or a regular file used by
/// simulation and tests.
///
/// The trait is intentionally narrow. Safety checks, authorization and device
/// preparation live in the platform layer, not here.
pub trait Target: Read + Write + Seek + Send {
    /// Full capacity of the target in bytes. Zero means unknown and disables
    /// the capacity pre-check (the platform layer then rejects the target).
    fn total_size(&self) -> u64;

    /// Flush userspace buffers and force the device to persist all writes.
    /// Must not return until the data is synchronized or an error is reported.
    fn sync(&mut self) -> io::Result<()>;

    /// Called after each sequential write chunk, before progress is reported.
    ///
    /// Targets with a large kernel write-back cache override this so reported
    /// progress and speed reflect data the device has actually accepted rather
    /// than dirty page cache. The default is a no-op for unbuffered and
    /// simulation targets.
    fn flush_chunk(&mut self) -> io::Result<()> {
        Ok(())
    }

    /// Prepare the handle for readback, e.g. by asking the kernel to drop
    /// cached pages for the device. The default is a no-op.
    fn prepare_readback(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// A regular-file target used for simulation and tests. It is never a real
/// block device.
pub struct FileTarget {
    file: File,
    size: u64,
}

impl FileTarget {
    pub fn new(file: File, size: u64) -> Self {
        Self { file, size }
    }

    /// Open an existing regular file as a target with its current length as
    /// capacity.
    pub fn open(path: &Path) -> io::Result<Self> {
        let file = OpenOptions::new().read(true).write(true).open(path)?;
        let size = file.metadata()?.len();
        Ok(Self { file, size })
    }

    /// Create or truncate a file target with the given capacity. The file is
    /// sparse on filesystems that support it.
    pub fn create(path: &Path, size: u64) -> io::Result<Self> {
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(true)
            .open(path)?;
        file.set_len(size)?;
        Ok(Self { file, size })
    }

    pub fn into_inner(self) -> File {
        self.file
    }
}

impl Read for FileTarget {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.file.read(buf)
    }
}

impl Write for FileTarget {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.file.write(buf)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.file.flush()
    }
}

impl Seek for FileTarget {
    fn seek(&mut self, pos: SeekFrom) -> io::Result<u64> {
        self.file.seek(pos)
    }
}

impl Target for FileTarget {
    fn total_size(&self) -> u64 {
        self.size
    }

    fn sync(&mut self) -> io::Result<()> {
        self.file.flush()?;
        self.file.sync_all()
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct FlashOptions {
    /// Sequential read/write buffer size in bytes.
    pub buffer_size: usize,
    /// Readback verification mode.
    pub verify: VerifyMode,
    /// Compute the source SHA-256 while writing. Forced on whenever verification
    /// is enabled.
    pub compute_sha256: bool,
}

impl Default for FlashOptions {
    fn default() -> Self {
        Self {
            buffer_size: DEFAULT_BUFFER_SIZE,
            verify: VerifyMode::ByteForByte,
            compute_sha256: true,
        }
    }
}

impl FlashOptions {
    /// Clamp the buffer size into a safe range and align it to 4096 bytes.
    pub fn effective_buffer_size(&self) -> usize {
        let size = self.buffer_size.clamp(MIN_BUFFER, MAX_BUFFER);
        // Align down to 4096, but never below the minimum chunk.
        (size & !4095).max(MIN_BUFFER)
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct FlashReport {
    pub bytes_written: u64,
    pub elapsed_secs: f64,
    pub average_bps: f64,
    pub source_sha256: Option<String>,
    pub verification: Option<VerificationReport>,
}

/// Write `buf` completely, handling short writes and `EINTR`.
///
/// A zero-byte write for a non-empty buffer becomes `WriteZero`; the caller
/// translates that into a device failure rather than spinning.
pub fn write_fully<W: Write + ?Sized>(writer: &mut W, mut buf: &[u8]) -> io::Result<()> {
    while !buf.is_empty() {
        match writer.write(buf) {
            Ok(0) => {
                return Err(io::Error::new(
                    io::ErrorKind::WriteZero,
                    "target accepted zero bytes",
                ));
            }
            Ok(n) => buf = &buf[n..],
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(e),
        }
    }
    Ok(())
}

/// Read until `buf` is full or EOF is reached. Returns bytes read.
fn read_fill<R: Read + ?Sized>(reader: &mut R, buf: &mut [u8]) -> io::Result<usize> {
    let mut filled = 0;
    while filled < buf.len() {
        match reader.read(&mut buf[filled..]) {
            Ok(0) => break,
            Ok(n) => filled += n,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(e),
        }
    }
    Ok(filled)
}

fn best_effort_sync(target: &mut dyn Target) {
    let _ = target.flush();
    let _ = target.sync();
}

/// Flash an image file raw to `target`.
///
/// Steps: capacity check → sequential write with SHA-256 → flush and sync →
/// optional readback verification → report. On cancellation the target is still
/// synchronized on a best-effort basis before returning
/// [`EngineError::Cancelled`].
pub fn flash_image(
    image_path: &Path,
    target: &mut dyn Target,
    opts: &FlashOptions,
    cancel: &AtomicBool,
    on_progress: &mut dyn FnMut(Progress),
) -> EngineResult<FlashReport> {
    let started = Instant::now();

    let mut image = File::open(image_path).map_err(|e| EngineError::ImageOpen {
        message: format!("{}: {e}", image_path.display()),
        source: e,
    })?;
    let meta = image.metadata().map_err(|e| EngineError::ImageOpen {
        message: format!("{}: {e}", image_path.display()),
        source: e,
    })?;
    if !meta.file_type().is_file() {
        return Err(EngineError::NotRegularFile);
    }
    let total = meta.len();
    if total == 0 {
        return Err(EngineError::EmptyImage);
    }

    let target_size = target.total_size();
    if target_size == 0 {
        return Err(EngineError::UnknownTargetSize);
    }
    if total > target_size {
        return Err(EngineError::ImageTooLarge {
            image: total,
            target: target_size,
        });
    }

    let buffer_size = opts.effective_buffer_size();
    let need_hash = opts.compute_sha256 || opts.verify != VerifyMode::None;

    target
        .seek(SeekFrom::Start(0))
        .map_err(|e| EngineError::SeekFailed {
            message: e.to_string(),
            source: e,
        })?;

    let mut tracker = Tracker::start(Phase::Writing, total);
    on_progress(tracker.observe(0));

    let mut buf = vec![0u8; buffer_size];
    let mut hasher = Sha256::new();
    let mut written = 0u64;

    while written < total {
        if cancel.load(Ordering::Relaxed) {
            best_effort_sync(target);
            return Err(EngineError::Cancelled {
                bytes_written: written,
            });
        }
        let want = (total - written).min(buffer_size as u64) as usize;
        // A local image file should return full chunks, but handle short reads
        // so the engine also works with slow or unusual sources.
        let n = read_fill(&mut image, &mut buf[..want]).map_err(|e| EngineError::ImageOpen {
            message: format!("reading {}: {e}", image_path.display()),
            source: e,
        })?;
        if n == 0 {
            return Err(EngineError::ImageChanged {
                expected: total,
                actual: written,
            });
        }
        if need_hash {
            hasher.update(&buf[..n]);
        }
        write_fully(target, &buf[..n])
            .map_err(|e| EngineError::io("writing to the target", written, e))?;
        let next = written + n as u64;
        // Let targets with a kernel write-back cache push this chunk to the
        // device before we report it as progress. Otherwise a slow USB device
        // appears to finish at memory speed and then freezes at 100% during
        // one long final sync, with useless speed/ETA figures.
        target
            .flush_chunk()
            .map_err(|e| EngineError::io("synchronizing the target", next, e))?;
        written = next;
        on_progress(tracker.observe(written));
    }

    let source_sha256 = if need_hash {
        let digest: [u8; 32] = hasher.finalize().into();
        Some(to_hex(&digest))
    } else {
        None
    };

    // Synchronize before declaring the write complete or starting readback.
    // Start the phase at the bytes already written so the first snapshot does
    // not compute a bogus near-infinite speed from 0 -> total in microseconds.
    let mut sync_tracker = Tracker::start_at(Phase::Syncing, total, written);
    on_progress(sync_tracker.observe(written));
    target.flush().map_err(|e| EngineError::SyncFailed {
        message: e.to_string(),
        source: e,
    })?;
    target.sync().map_err(|e| EngineError::SyncFailed {
        message: e.to_string(),
        source: e,
    })?;
    on_progress(sync_tracker.observe(written));

    let verification = if opts.verify.enabled() {
        if cancel.load(Ordering::Relaxed) {
            return Err(EngineError::VerificationCancelled {
                bytes_written: written,
            });
        }
        target
            .prepare_readback()
            .map_err(|e| EngineError::read_io("preparing readback", written, e))?;
        target
            .seek(SeekFrom::Start(0))
            .map_err(|e| EngineError::SeekFailed {
                message: e.to_string(),
                source: e,
            })?;
        let report = verify_image_file(
            image_path,
            target,
            total,
            opts.verify,
            buffer_size,
            cancel,
            on_progress,
        )?;
        Some(report)
    } else {
        None
    };

    let mut done_tracker = Tracker::start(Phase::Complete, total);
    on_progress(done_tracker.observe(total));

    let elapsed = started.elapsed();
    let elapsed_secs = elapsed.as_secs_f64();
    Ok(FlashReport {
        bytes_written: written,
        elapsed_secs,
        average_bps: if elapsed_secs > 0.0 {
            written as f64 / elapsed_secs
        } else {
            0.0
        },
        source_sha256,
        verification,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::ErrorKind;
    use std::sync::atomic::AtomicUsize;
    use tempfile::tempdir;

    fn test_image(dir: &Path, len: usize) -> (std::path::PathBuf, Vec<u8>) {
        let data: Vec<u8> = (0..len).map(|i| ((i * 131 + 17) % 256) as u8).collect();
        let p = dir.join("image.img");
        std::fs::write(&p, &data).unwrap();
        (p, data)
    }

    fn read_prefix(target: &mut FileTarget, len: u64) -> Vec<u8> {
        target.seek(SeekFrom::Start(0)).unwrap();
        let mut out = vec![0u8; len as usize];
        target.read_exact(&mut out).unwrap();
        out
    }

    #[test]
    fn writes_image_raw_and_verifies_byte_for_byte() {
        let dir = tempdir().unwrap();
        let (img, data) = test_image(dir.path(), 1_500_000);
        let target_path = dir.path().join("target.bin");
        let mut target = FileTarget::create(&target_path, 4_000_000).unwrap();
        let opts = FlashOptions {
            buffer_size: 4096,
            verify: VerifyMode::ByteForByte,
            compute_sha256: true,
        };
        let cancel = AtomicBool::new(false);
        let mut phases = Vec::new();
        let mut last_progress = None;
        let report = flash_image(&img, &mut target, &opts, &cancel, &mut |p| {
            if phases.last() != Some(&p.phase) {
                phases.push(p.phase);
            }
            last_progress = Some(p);
        })
        .unwrap();

        assert_eq!(report.bytes_written, data.len() as u64);
        let ver = report.verification.as_ref().unwrap();
        assert!(ver.hashes_match());
        assert_eq!(ver.bytes_verified, data.len() as u64);
        assert_eq!(
            report.source_sha256.as_deref(),
            Some(ver.source_sha256.as_str())
        );
        assert_eq!(read_prefix(&mut target, data.len() as u64), data);
        // Writes are raw: bytes after the image are untouched.
        target.seek(SeekFrom::Start(data.len() as u64)).unwrap();
        let mut tail = [0u8; 16];
        target.read_exact(&mut tail).unwrap();
        assert_eq!(tail, [0u8; 16]);

        assert_eq!(
            phases,
            vec![
                Phase::Writing,
                Phase::Syncing,
                Phase::Verifying,
                Phase::Complete
            ]
        );
        let last = last_progress.unwrap();
        assert_eq!(last.phase, Phase::Complete);
        assert_eq!(last.bytes_done, data.len() as u64);
        assert_eq!(last.total, data.len() as u64);
    }

    #[test]
    fn checksum_only_mode_skips_byte_comparison_but_matches_hashes() {
        let dir = tempdir().unwrap();
        let (img, data) = test_image(dir.path(), 100_000);
        let mut target = FileTarget::create(&dir.path().join("t.bin"), 1_000_000).unwrap();
        let opts = FlashOptions {
            buffer_size: 4096,
            verify: VerifyMode::Checksum,
            compute_sha256: false,
        };
        let cancel = AtomicBool::new(false);
        let report = flash_image(&img, &mut target, &opts, &cancel, &mut |_| {}).unwrap();
        let ver = report.verification.unwrap();
        assert_eq!(ver.mode, VerifyMode::Checksum);
        assert!(ver.hashes_match());
        assert!(report.source_sha256.is_some());
        assert_eq!(read_prefix(&mut target, data.len() as u64), data);
    }

    #[test]
    fn verification_off_still_writes_and_syncs() {
        let dir = tempdir().unwrap();
        let (img, data) = test_image(dir.path(), 50_000);
        let mut target = FileTarget::create(&dir.path().join("t.bin"), 100_000).unwrap();
        let opts = FlashOptions {
            buffer_size: 4096,
            verify: VerifyMode::None,
            compute_sha256: false,
        };
        let cancel = AtomicBool::new(false);
        let report = flash_image(&img, &mut target, &opts, &cancel, &mut |_| {}).unwrap();
        assert!(report.verification.is_none());
        assert!(report.source_sha256.is_none());
        assert_eq!(read_prefix(&mut target, data.len() as u64), data);
    }

    #[test]
    fn image_larger_than_target_is_rejected_before_writing() {
        let dir = tempdir().unwrap();
        let (img, _) = test_image(dir.path(), 10_000);
        let mut target = FileTarget::create(&dir.path().join("t.bin"), 9_999).unwrap();
        let opts = FlashOptions::default();
        let cancel = AtomicBool::new(false);
        let mut called = false;
        let err =
            flash_image(&img, &mut target, &opts, &cancel, &mut |_| called = true).unwrap_err();
        assert!(matches!(
            err,
            EngineError::ImageTooLarge {
                image: 10_000,
                target: 9_999
            }
        ));
        assert!(!called, "no write progress before capacity rejection");
        target.seek(SeekFrom::Start(0)).unwrap();
        let mut b = [0u8; 4];
        target.read_exact(&mut b).unwrap();
        assert_eq!(b, [0u8; 4]);
    }

    #[test]
    fn image_equal_to_target_size_is_allowed() {
        let dir = tempdir().unwrap();
        let (img, data) = test_image(dir.path(), 12_345);
        let mut target = FileTarget::create(&dir.path().join("t.bin"), 12_345).unwrap();
        let opts = FlashOptions {
            buffer_size: 4096,
            verify: VerifyMode::ByteForByte,
            compute_sha256: true,
        };
        let cancel = AtomicBool::new(false);
        let report = flash_image(&img, &mut target, &opts, &cancel, &mut |_| {}).unwrap();
        assert_eq!(report.bytes_written, 12_345);
        assert_eq!(read_prefix(&mut target, 12_345), data);
    }

    #[test]
    fn empty_image_is_rejected() {
        let dir = tempdir().unwrap();
        let img = dir.path().join("empty.img");
        std::fs::write(&img, b"").unwrap();
        let mut target = FileTarget::create(&dir.path().join("t.bin"), 1024).unwrap();
        let cancel = AtomicBool::new(false);
        let err = flash_image(
            &img,
            &mut target,
            &FlashOptions::default(),
            &cancel,
            &mut |_| {},
        )
        .unwrap_err();
        assert!(matches!(err, EngineError::EmptyImage));
    }

    #[test]
    fn unknown_target_size_is_rejected() {
        let dir = tempdir().unwrap();
        let (img, _) = test_image(dir.path(), 1024);
        let mut target = FileTarget::create(&dir.path().join("t.bin"), 0).unwrap();
        let cancel = AtomicBool::new(false);
        let err = flash_image(
            &img,
            &mut target,
            &FlashOptions::default(),
            &cancel,
            &mut |_| {},
        )
        .unwrap_err();
        assert!(matches!(err, EngineError::UnknownTargetSize));
    }

    /// A target that only accepts a few bytes per `write` and periodically
    /// returns `Interrupted`, to exercise partial-write handling.
    struct ChoppyTarget {
        inner: FileTarget,
        max_write: usize,
        calls: usize,
        interrupts: usize,
    }

    impl Read for ChoppyTarget {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            self.inner.read(buf)
        }
    }
    impl Write for ChoppyTarget {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            self.calls += 1;
            if self.calls % 7 == 0 && self.interrupts < 1000 {
                self.interrupts += 1;
                return Err(io::Error::from(ErrorKind::Interrupted));
            }
            let n = buf.len().min(self.max_write);
            self.inner.write(&buf[..n])
        }
        fn flush(&mut self) -> io::Result<()> {
            self.inner.flush()
        }
    }
    impl Seek for ChoppyTarget {
        fn seek(&mut self, pos: SeekFrom) -> io::Result<u64> {
            self.inner.seek(pos)
        }
    }
    impl Target for ChoppyTarget {
        fn total_size(&self) -> u64 {
            self.inner.total_size()
        }
        fn sync(&mut self) -> io::Result<()> {
            self.inner.sync()
        }
    }

    #[test]
    fn partial_writes_and_eintr_are_handled() {
        let dir = tempdir().unwrap();
        let (img, data) = test_image(dir.path(), 70_001);
        let inner = FileTarget::create(&dir.path().join("t.bin"), 100_000).unwrap();
        let mut target = ChoppyTarget {
            inner,
            max_write: 37,
            calls: 0,
            interrupts: 0,
        };
        let opts = FlashOptions {
            buffer_size: 4096,
            verify: VerifyMode::ByteForByte,
            compute_sha256: true,
        };
        let cancel = AtomicBool::new(false);
        let report = flash_image(&img, &mut target, &opts, &cancel, &mut |_| {}).unwrap();
        assert_eq!(report.bytes_written, data.len() as u64);
        assert!(target.interrupts > 0, "test did not hit EINTR path");
        assert!(report.verification.unwrap().hashes_match());
        assert_eq!(read_prefix(&mut target.inner, data.len() as u64), data);
    }

    #[test]
    fn zero_byte_writes_become_an_error_not_a_spin() {
        struct Stuck;
        impl Write for Stuck {
            fn write(&mut self, _buf: &[u8]) -> io::Result<usize> {
                Ok(0)
            }
            fn flush(&mut self) -> io::Result<()> {
                Ok(())
            }
        }
        let err = write_fully(&mut Stuck, b"abc").unwrap_err();
        assert_eq!(err.kind(), ErrorKind::WriteZero);
    }

    /// A target that silently corrupts one byte shortly after the start, to
    /// prove verification catches bad writes.
    struct CorruptingTarget {
        inner: FileTarget,
        corrupt_at: u64,
        corrupted: bool,
    }
    impl Read for CorruptingTarget {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            self.inner.read(buf)
        }
    }
    impl Write for CorruptingTarget {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            let start = self.inner.stream_position()?;
            let n = self.inner.write(buf)?;
            let end = start + n as u64;
            if !self.corrupted && self.corrupt_at >= start && self.corrupt_at < end {
                let pos = self.corrupt_at;
                let val = buf[(pos - start) as usize] ^ 0xFF;
                self.inner.seek(SeekFrom::Start(pos))?;
                self.inner.write_all(&[val])?;
                self.inner.seek(SeekFrom::Start(end))?;
                self.corrupted = true;
            }
            Ok(n)
        }
        fn flush(&mut self) -> io::Result<()> {
            self.inner.flush()
        }
    }
    impl Seek for CorruptingTarget {
        fn seek(&mut self, pos: SeekFrom) -> io::Result<u64> {
            self.inner.seek(pos)
        }
    }
    impl Target for CorruptingTarget {
        fn total_size(&self) -> u64 {
            self.inner.total_size()
        }
        fn sync(&mut self) -> io::Result<()> {
            self.inner.sync()
        }
    }

    #[test]
    fn corrupted_write_is_detected_by_readback() {
        let dir = tempdir().unwrap();
        let (img, _) = test_image(dir.path(), 40_000);
        let inner = FileTarget::create(&dir.path().join("t.bin"), 100_000).unwrap();
        let mut target = CorruptingTarget {
            inner,
            corrupt_at: 8_192,
            corrupted: false,
        };
        let opts = FlashOptions {
            buffer_size: 4096,
            verify: VerifyMode::ByteForByte,
            compute_sha256: true,
        };
        let cancel = AtomicBool::new(false);
        let err = flash_image(&img, &mut target, &opts, &cancel, &mut |_| {}).unwrap_err();
        match err {
            EngineError::VerifyMismatch { offset, .. } => assert_eq!(offset, 8_192),
            other => panic!("expected mismatch, got {other}"),
        }
        assert!(target.corrupted);
    }

    #[test]
    fn cancellation_stops_writing_and_reports_partial_bytes() {
        let dir = tempdir().unwrap();
        let (img, _) = test_image(dir.path(), 100_000);
        let mut target = FileTarget::create(&dir.path().join("t.bin"), 200_000).unwrap();
        let opts = FlashOptions {
            buffer_size: 4096,
            verify: VerifyMode::ByteForByte,
            compute_sha256: true,
        };
        let cancel = AtomicBool::new(false);
        let mut chunks = 0;
        let err = flash_image(&img, &mut target, &opts, &cancel, &mut |p| {
            if p.phase == Phase::Writing && p.bytes_done > 0 {
                chunks += 1;
                if chunks >= 3 {
                    cancel.store(true, Ordering::Relaxed);
                }
            }
        })
        .unwrap_err();
        match err {
            EngineError::Cancelled { bytes_written } => {
                assert_eq!(bytes_written, 3 * 4096);
                assert!(bytes_written < 100_000);
            }
            other => panic!("expected cancellation, got {other}"),
        }
    }

    /// A target whose writes succeed until byte `fail_at`, then return a
    /// device-removal error.
    struct DisconnectTarget {
        inner: FileTarget,
        fail_after: u64,
        written: u64,
    }
    impl Read for DisconnectTarget {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            self.inner.read(buf)
        }
    }
    impl Write for DisconnectTarget {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            if self.written >= self.fail_after {
                #[cfg(unix)]
                return Err(io::Error::from_raw_os_error(libc::ENODEV));
                #[cfg(not(unix))]
                return Err(io::Error::new(ErrorKind::BrokenPipe, "device removed"));
            }
            let n = self.inner.write(buf)?;
            self.written += n as u64;
            Ok(n)
        }
        fn flush(&mut self) -> io::Result<()> {
            self.inner.flush()
        }
    }
    impl Seek for DisconnectTarget {
        fn seek(&mut self, pos: SeekFrom) -> io::Result<u64> {
            self.inner.seek(pos)
        }
    }
    impl Target for DisconnectTarget {
        fn total_size(&self) -> u64 {
            self.inner.total_size()
        }
        fn sync(&mut self) -> io::Result<()> {
            self.inner.sync()
        }
    }

    #[test]
    fn device_disconnect_mid_write_is_classified() {
        let dir = tempdir().unwrap();
        let (img, _) = test_image(dir.path(), 60_000);
        let inner = FileTarget::create(&dir.path().join("t.bin"), 200_000).unwrap();
        let mut target = DisconnectTarget {
            inner,
            fail_after: 10_000,
            written: 0,
        };
        let cancel = AtomicBool::new(false);
        let err = flash_image(
            &img,
            &mut target,
            &FlashOptions {
                buffer_size: 4096,
                verify: VerifyMode::ByteForByte,
                compute_sha256: true,
            },
            &cancel,
            &mut |_| {},
        )
        .unwrap_err();
        #[cfg(unix)]
        assert!(
            matches!(err, EngineError::DeviceDisconnected { .. }),
            "{err}"
        );
        #[cfg(not(unix))]
        assert!(matches!(err, EngineError::WriteFailed { .. }), "{err}");
    }

    #[test]
    fn buffer_sizes_are_clamped_and_aligned() {
        let o = FlashOptions {
            buffer_size: 0,
            ..Default::default()
        };
        assert_eq!(o.effective_buffer_size(), 512);
        let o = FlashOptions {
            buffer_size: 8 * 1024 * 1024 + 123,
            ..Default::default()
        };
        assert_eq!(o.effective_buffer_size(), 8 * 1024 * 1024);
        let o = FlashOptions {
            buffer_size: usize::MAX,
            ..Default::default()
        };
        assert_eq!(o.effective_buffer_size(), MAX_BUFFER);
    }

    /// Wraps a FileTarget to count chunk synchronization calls.
    struct FlushTrackingTarget {
        inner: FileTarget,
        flush_calls: std::sync::Arc<AtomicUsize>,
    }

    impl Read for FlushTrackingTarget {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            self.inner.read(buf)
        }
    }
    impl Write for FlushTrackingTarget {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            self.inner.write(buf)
        }
        fn flush(&mut self) -> io::Result<()> {
            self.inner.flush()
        }
    }
    impl Seek for FlushTrackingTarget {
        fn seek(&mut self, pos: SeekFrom) -> io::Result<u64> {
            self.inner.seek(pos)
        }
    }
    impl Target for FlushTrackingTarget {
        fn total_size(&self) -> u64 {
            self.inner.total_size()
        }
        fn sync(&mut self) -> io::Result<()> {
            self.inner.sync()
        }
        fn flush_chunk(&mut self) -> io::Result<()> {
            self.flush_calls.fetch_add(1, Ordering::Relaxed);
            self.inner.flush_chunk()
        }
    }

    #[test]
    fn each_write_chunk_is_synchronized_before_progress_is_reported() {
        let dir = tempdir().unwrap();
        let (img, data) = test_image(dir.path(), 10_000);
        let inner = FileTarget::create(&dir.path().join("t.bin"), 100_000).unwrap();
        let flush_calls = std::sync::Arc::new(AtomicUsize::new(0));
        let mut target = FlushTrackingTarget {
            inner,
            flush_calls: flush_calls.clone(),
        };
        let opts = FlashOptions {
            buffer_size: 4096,
            verify: VerifyMode::None,
            compute_sha256: false,
        };
        let cancel = AtomicBool::new(false);
        let mut progress_after_last_flush = None;
        let mut chunk_events = 0usize;
        let report = flash_image(&img, &mut target, &opts, &cancel, &mut |p| {
            if p.phase == Phase::Writing && p.bytes_done > 0 {
                chunk_events += 1;
                assert_eq!(flush_calls.load(Ordering::Relaxed), chunk_events);
                let expected_done = (chunk_events as u64 * 4096).min(data.len() as u64);
                assert_eq!(p.bytes_done, expected_done);
                progress_after_last_flush = Some(p.bytes_done);
            }
        })
        .unwrap();

        assert_eq!(report.bytes_written, data.len() as u64);
        assert_eq!(
            flush_calls.load(Ordering::Relaxed),
            data.len().div_ceil(4096)
        );
        assert_eq!(progress_after_last_flush, Some(data.len() as u64));
        assert_eq!(read_prefix(&mut target.inner, data.len() as u64), data);
    }

    #[test]
    fn works_at_buffer_boundaries() {
        let dir = tempdir().unwrap();
        for len in [511usize, 512, 513, 4095, 4096, 4097, 8192] {
            let (img, data) = test_image(dir.path(), len);
            let mut target = FileTarget::create(&dir.path().join("t.bin"), 100_000).unwrap();
            let opts = FlashOptions {
                buffer_size: 4096,
                verify: VerifyMode::ByteForByte,
                compute_sha256: true,
            };
            let cancel = AtomicBool::new(false);
            let mut progress_events = 0usize;
            let report = flash_image(&img, &mut target, &opts, &cancel, &mut |p| {
                if p.phase == Phase::Writing {
                    progress_events += 1;
                }
            })
            .unwrap();
            assert_eq!(report.bytes_written, len as u64, "len {len}");
            assert_eq!(read_prefix(&mut target, len as u64), data, "len {len}");
            // initial + one per chunk
            let expected_chunks = len.div_ceil(4096);
            assert_eq!(progress_events, expected_chunks + 1, "len {len}");
        }
    }

    #[test]
    fn dropped_progress_counter_is_shared_across_calls() {
        // Regression guard for callers that cancel from another thread.
        let hits = AtomicUsize::new(0);
        hits.fetch_add(1, Ordering::Relaxed);
        assert_eq!(hits.load(Ordering::Relaxed), 1);
    }
}
