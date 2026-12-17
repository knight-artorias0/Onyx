//! Pre-write target formatting.
//!
//! Before an image is written ONYX clears the target's existing partition
//! tables and filesystem signatures. This is deliberately bounded: it zeroes
//! the first and last 16 MiB of the target, which removes MBR/GPT primary and
//! backup headers plus common filesystem superblocks without spending minutes
//! zero-filling the whole capacity of a large drive. Raw image writing then
//! overwrites the beginning of the device with the new image.
//!
//! This is a quick format, not a secure erase. It is performed only after the
//! user has passed the destructive confirmation dialog and the privileged
//! helper has unmounted and revalidated the target.

use crate::engine::errors::{EngineError, EngineResult};
use crate::engine::flash::{Target, write_fully};
use crate::engine::progress::{Phase, Progress, Tracker};
use std::io::SeekFrom;
use std::sync::atomic::{AtomicBool, Ordering};

/// Bytes cleared at the start of the target (MBR, GPT primary, filesystem
/// superblocks).
pub const FORMAT_HEAD_BYTES: u64 = 16 * 1024 * 1024;
/// Bytes cleared at the end of the target (backup GPT and tail signatures).
pub const FORMAT_TAIL_BYTES: u64 = 16 * 1024 * 1024;
const ZERO_CHUNK: usize = 4 * 1024 * 1024;

fn write_zeroes_at(
    target: &mut dyn Target,
    offset: u64,
    len: u64,
    zeroes: &[u8],
    done: &mut u64,
    cancel: &AtomicBool,
    on_progress: &mut dyn FnMut(Progress),
    tracker: &mut Tracker,
) -> EngineResult<()> {
    target
        .seek(SeekFrom::Start(offset))
        .map_err(|e| EngineError::SeekFailed {
            message: e.to_string(),
            source: e,
        })?;
    let mut remaining = len;
    while remaining > 0 {
        if cancel.load(Ordering::Relaxed) {
            return Err(EngineError::Cancelled {
                bytes_written: *done,
            });
        }
        let want = remaining.min(zeroes.len() as u64) as usize;
        write_fully(target, &zeroes[..want]).map_err(|e| EngineError::FormatFailed {
            offset: *done,
            message: e.to_string(),
            source: e,
        })?;
        target
            .flush_chunk()
            .map_err(|e| EngineError::FormatFailed {
                offset: *done,
                message: format!("synchronizing cleared blocks: {e}"),
                source: e,
            })?;
        remaining -= want as u64;
        *done += want as u64;
        on_progress(tracker.observe(*done));
    }
    Ok(())
}

/// Format the beginning of `target`: clear existing partition tables and
/// filesystem signatures, flush and synchronize the device, then rewind so the
/// caller can write the image from byte zero.
///
/// Emits [`Phase::Preparing`] progress. Works on any [`Target`], including the
/// simulation file target; it never accesses a device path directly.
pub fn format_target(
    target: &mut dyn Target,
    cancel: &AtomicBool,
    on_progress: &mut dyn FnMut(Progress),
) -> EngineResult<()> {
    let capacity = target.total_size();
    if capacity == 0 {
        return Err(EngineError::UnknownTargetSize);
    }

    let head = FORMAT_HEAD_BYTES.min(capacity);
    let tail = FORMAT_TAIL_BYTES.min(capacity.saturating_sub(head));
    let total = head.saturating_add(tail);
    let zeroes = vec![0u8; ZERO_CHUNK.min(head.max(1) as usize)];

    let mut tracker = Tracker::start(Phase::Preparing, total);
    on_progress(tracker.observe(0));

    let mut done = 0u64;
    write_zeroes_at(
        target,
        0,
        head,
        &zeroes,
        &mut done,
        cancel,
        on_progress,
        &mut tracker,
    )?;
    if tail > 0 {
        write_zeroes_at(
            target,
            capacity - tail,
            tail,
            &zeroes,
            &mut done,
            cancel,
            on_progress,
            &mut tracker,
        )?;
    }

    target.flush().map_err(|e| EngineError::SyncFailed {
        message: e.to_string(),
        source: e,
    })?;
    target.sync().map_err(|e| EngineError::SyncFailed {
        message: e.to_string(),
        source: e,
    })?;
    on_progress(tracker.observe(total));

    target
        .seek(SeekFrom::Start(0))
        .map_err(|e| EngineError::SeekFailed {
            message: e.to_string(),
            source: e,
        })?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::flash::FileTarget;
    use std::io::{Read, Seek, SeekFrom};
    use tempfile::tempdir;

    #[test]
    fn format_clears_head_and_tail_only_for_large_targets() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("disk.bin");
        let capacity = 48 * 1024 * 1024u64;
        let mut file = std::fs::File::create(&path).unwrap();
        file.set_len(capacity).unwrap();
        // Fill the whole target with a non-zero pattern.
        let pattern = vec![0xA5u8; 1024 * 1024];
        for _ in 0..(capacity / pattern.len() as u64) {
            std::io::Write::write_all(&mut file, &pattern).unwrap();
        }
        drop(file);

        let mut target = FileTarget::open(&path).unwrap();
        let cancel = AtomicBool::new(false);
        let mut phases = Vec::new();
        format_target(&mut target, &cancel, &mut |p| phases.push(p.phase)).unwrap();
        assert_eq!(phases.first().copied(), Some(Phase::Preparing));
        assert_eq!(phases.last().copied(), Some(Phase::Preparing));

        let mut raw = std::fs::File::open(&path).unwrap();
        let mut head = vec![0u8; FORMAT_HEAD_BYTES as usize];
        raw.read_exact(&mut head).unwrap();
        assert!(head.iter().all(|b| *b == 0), "head must be zeroed");

        let tail_offset = capacity - FORMAT_TAIL_BYTES;
        raw.seek(SeekFrom::Start(tail_offset)).unwrap();
        let mut tail = vec![0u8; FORMAT_TAIL_BYTES as usize];
        raw.read_exact(&mut tail).unwrap();
        assert!(tail.iter().all(|b| *b == 0), "tail must be zeroed");

        // The middle region is intentionally left alone (quick format).
        raw.seek(SeekFrom::Start(FORMAT_HEAD_BYTES + 4096)).unwrap();
        let mut middle = [0u8; 16];
        raw.read_exact(&mut middle).unwrap();
        assert_eq!(middle, [0xA5u8; 16]);
    }

    #[test]
    fn format_clears_entire_small_target() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("small.bin");
        let capacity = 4 * 1024 * 1024u64;
        {
            let mut f = std::fs::File::create(&path).unwrap();
            f.set_len(capacity).unwrap();
            std::io::Write::write_all(&mut f, &vec![0x5Au8; capacity as usize]).unwrap();
        }
        let mut target = FileTarget::open(&path).unwrap();
        let cancel = AtomicBool::new(false);
        format_target(&mut target, &cancel, &mut |_| {}).unwrap();
        let bytes = std::fs::read(&path).unwrap();
        assert_eq!(bytes.len(), capacity as usize);
        assert!(bytes.iter().all(|b| *b == 0));
    }

    #[test]
    fn format_rewinds_target_for_writing() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("rewind.bin");
        let mut target = FileTarget::create(&path, 2 * 1024 * 1024).unwrap();
        let cancel = AtomicBool::new(false);
        format_target(&mut target, &cancel, &mut |_| {}).unwrap();
        std::io::Write::write_all(&mut target, b"ONYX").unwrap();
        target.sync().unwrap();
        let bytes = std::fs::read(&path).unwrap();
        assert_eq!(&bytes[..4], b"ONYX");
    }
}
