//! Structured engine errors with actionable recovery guidance.
//!
//! Every failure the engine can produce maps to a message that is safe to show
//! in the UI plus a short recovery hint. We never format raw OS error strings
//! into the primary message without context, and we never suggest that a
//! checksum match guarantees bootability.

use std::io;
use thiserror::Error;

pub type EngineResult<T> = Result<T, EngineError>;

#[derive(Debug, Error)]
pub enum EngineError {
    #[error("The image could not be opened: {message}")]
    ImageOpen {
        message: String,
        #[source]
        source: io::Error,
    },

    #[error("The image is empty.")]
    EmptyImage,

    #[error(
        "The image is not a regular file. ONYX writes image files, not directories or devices."
    )]
    NotRegularFile,

    #[error(
        "The image changed while it was being read ({expected} bytes expected, {actual} bytes found)."
    )]
    ImageChanged { expected: u64, actual: u64 },

    #[error(
        "The image is larger than the target device ({image} > {target}). Choose a larger device or a smaller image."
    )]
    ImageTooLarge { image: u64, target: u64 },

    #[error("The target does not report a usable capacity.")]
    UnknownTargetSize,

    #[error("Permission denied while {action}. ONYX needs authorization to access raw storage.")]
    PermissionDenied {
        action: &'static str,
        #[source]
        source: io::Error,
    },

    #[error("The target device was disconnected or disappeared while {action}.")]
    DeviceDisconnected { action: &'static str },

    #[error("Writing failed at byte {offset}: {message}")]
    WriteFailed {
        offset: u64,
        message: String,
        #[source]
        source: io::Error,
    },

    #[error("Reading back failed at byte {offset}: {message}")]
    ReadFailed {
        offset: u64,
        message: String,
        #[source]
        source: io::Error,
    },

    #[error("Seeking the target failed: {message}")]
    SeekFailed {
        message: String,
        #[source]
        source: io::Error,
    },

    #[error("Synchronizing writes to the device failed: {message}")]
    SyncFailed {
        message: String,
        #[source]
        source: io::Error,
    },

    #[error("Formatting the target before writing failed at byte {offset}: {message}")]
    FormatFailed {
        offset: u64,
        message: String,
        #[source]
        source: io::Error,
    },

    #[error(
        "The write was cancelled after {bytes_written} bytes. The target contains an incomplete image."
    )]
    Cancelled { bytes_written: u64 },

    #[error(
        "Verification was cancelled. The write itself completed and was synchronized, but readback was not finished."
    )]
    VerificationCancelled { bytes_written: u64 },

    #[error(
        "Readback verification failed at byte {offset}: expected 0x{expected:02X}, found 0x{actual:02X}."
    )]
    VerifyMismatch {
        offset: u64,
        expected: u8,
        actual: u8,
    },

    #[error("The readback SHA-256 does not match the source image.")]
    ChecksumMismatch {
        source_hash: String,
        target_hash: String,
    },

    #[error("Readback ended early: {expected} bytes expected, {actual} bytes read.")]
    ReadbackShort { expected: u64, actual: u64 },

    #[error("The source image could not be re-opened for verification: {message}")]
    VerifySourceOpen {
        message: String,
        #[source]
        source: io::Error,
    },

    #[error("The target device is not safe to write: {reason}")]
    UnsafeTarget { reason: String },

    #[error("The image was modified after selection and no longer matches its recorded SHA-256.")]
    ImageHashMismatch,

    #[error("{message}")]
    Other { message: String },
}

impl EngineError {
    /// Map an `io::Error` to the most specific engine error we can.
    pub fn io(action: &'static str, offset: u64, err: io::Error) -> Self {
        match err.kind() {
            io::ErrorKind::PermissionDenied => Self::PermissionDenied {
                action,
                source: err,
            },
            io::ErrorKind::NotFound
            | io::ErrorKind::BrokenPipe
            | io::ErrorKind::UnexpectedEof
            | io::ErrorKind::NotConnected => Self::DeviceDisconnected { action },
            _ => {
                let message = err.to_string();
                if is_disconnect_error(&err) {
                    Self::DeviceDisconnected { action }
                } else {
                    Self::WriteFailed {
                        offset,
                        message,
                        source: err,
                    }
                }
            }
        }
    }

    /// Map a read-side `io::Error` to the most specific engine error.
    pub fn read_io(action: &'static str, offset: u64, err: io::Error) -> Self {
        match err.kind() {
            io::ErrorKind::PermissionDenied => Self::PermissionDenied {
                action,
                source: err,
            },
            io::ErrorKind::NotFound
            | io::ErrorKind::BrokenPipe
            | io::ErrorKind::UnexpectedEof
            | io::ErrorKind::NotConnected => Self::DeviceDisconnected { action },
            _ => {
                if is_disconnect_error(&err) {
                    Self::DeviceDisconnected { action }
                } else {
                    let message = err.to_string();
                    Self::ReadFailed {
                        offset,
                        message,
                        source: err,
                    }
                }
            }
        }
    }

    /// A short, honest recovery suggestion for the UI.
    pub fn recovery_hint(&self) -> &'static str {
        match self {
            Self::ImageOpen { .. } | Self::NotRegularFile | Self::EmptyImage => {
                "Choose a readable ISO, IMG or RAW file and try again."
            }
            Self::ImageChanged { .. } => {
                "The file was modified during the write. Re-select the image and flash again."
            }
            Self::ImageTooLarge { .. } | Self::UnknownTargetSize => {
                "Use a target whose capacity is at least as large as the image."
            }
            Self::PermissionDenied { .. } => {
                "Approve the system authorization prompt. On Linux ensure polkit and pkexec are installed; on Windows approve the UAC prompt; on macOS enter an administrator password."
            }
            Self::DeviceDisconnected { .. } => {
                "Reconnect the device, then start again. The target is incomplete and must be rewritten."
            }
            Self::WriteFailed { .. } | Self::ReadFailed { .. } | Self::SyncFailed { .. } => {
                "Try another USB port and cable, and avoid hubs. If it keeps failing, the device may be failing or write-protected."
            }
            Self::FormatFailed { .. } => {
                "The existing partition table could not be cleared. Reconnect the device, make sure it is not write-protected, and try again."
            }
            Self::SeekFailed { .. } => {
                "The device rejected a seek. Reconnect it and try again; some card readers do not support raw access."
            }
            Self::Cancelled { .. } => {
                "The target contains a partial image. Run the write again to complete it."
            }
            Self::VerificationCancelled { .. } => {
                "The write finished but was not read back. Run the write again with verification enabled to confirm the device."
            }
            Self::VerifyMismatch { .. } | Self::ChecksumMismatch { .. } => {
                "The data read back differs from the source. The device or connection may be unreliable. Try another device before using this one."
            }
            Self::ReadbackShort { .. } => {
                "The device returned fewer bytes than expected. Reconnect it and flash again."
            }
            Self::VerifySourceOpen { .. } => {
                "The image file became unavailable during verification. Keep it in place until the job finishes."
            }
            Self::UnsafeTarget { .. } => {
                "Select a removable external device. Internal and system disks are protected."
            }
            Self::ImageHashMismatch => "Re-select the image so ONYX can inspect it again.",
            Self::Other { .. } => "Check the details and try again.",
        }
    }

    /// Stable machine-readable code used in helper status files.
    pub fn code(&self) -> &'static str {
        match self {
            Self::ImageOpen { .. } => "image_open",
            Self::EmptyImage => "empty_image",
            Self::NotRegularFile => "not_regular_file",
            Self::ImageChanged { .. } => "image_changed",
            Self::ImageTooLarge { .. } => "image_too_large",
            Self::UnknownTargetSize => "unknown_target_size",
            Self::PermissionDenied { .. } => "permission_denied",
            Self::DeviceDisconnected { .. } => "device_disconnected",
            Self::WriteFailed { .. } => "write_failed",
            Self::ReadFailed { .. } => "read_failed",
            Self::SeekFailed { .. } => "seek_failed",
            Self::SyncFailed { .. } => "sync_failed",
            Self::FormatFailed { .. } => "format_failed",
            Self::Cancelled { .. } => "cancelled",
            Self::VerificationCancelled { .. } => "verification_cancelled",
            Self::VerifyMismatch { .. } => "verify_mismatch",
            Self::ChecksumMismatch { .. } => "checksum_mismatch",
            Self::ReadbackShort { .. } => "readback_short",
            Self::VerifySourceOpen { .. } => "verify_source_open",
            Self::UnsafeTarget { .. } => "unsafe_target",
            Self::ImageHashMismatch => "image_hash_mismatch",
            Self::Other { .. } => "other",
        }
    }

    pub fn bytes_written(&self) -> Option<u64> {
        match self {
            Self::Cancelled { bytes_written } | Self::VerificationCancelled { bytes_written } => {
                Some(*bytes_written)
            }
            _ => None,
        }
    }
}

#[cfg(unix)]
fn is_disconnect_error(err: &io::Error) -> bool {
    matches!(
        err.raw_os_error(),
        Some(libc::ENODEV) | Some(libc::ENXIO) | Some(libc::EIO)
    )
}

#[cfg(not(unix))]
fn is_disconnect_error(_err: &io::Error) -> bool {
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_error_has_a_hint_and_code() {
        let errors = [
            EngineError::EmptyImage,
            EngineError::NotRegularFile,
            EngineError::ImageTooLarge {
                image: 10,
                target: 5,
            },
            EngineError::Cancelled { bytes_written: 12 },
            EngineError::VerifyMismatch {
                offset: 4,
                expected: 0xAA,
                actual: 0xBB,
            },
            EngineError::ChecksumMismatch {
                source_hash: "aa".into(),
                target_hash: "bb".into(),
            },
            EngineError::ImageHashMismatch,
        ];
        for err in errors {
            assert!(!err.recovery_hint().is_empty());
            assert!(!err.code().is_empty());
        }
    }

    #[test]
    fn permission_errors_are_classified() {
        let err = EngineError::io(
            "opening the device",
            0,
            io::Error::new(io::ErrorKind::PermissionDenied, "denied"),
        );
        assert!(matches!(err, EngineError::PermissionDenied { .. }));
        assert_eq!(err.code(), "permission_denied");
    }

    #[test]
    fn cancellation_reports_bytes_written() {
        let err = EngineError::Cancelled {
            bytes_written: 4096,
        };
        assert_eq!(err.bytes_written(), Some(4096));
        assert!(err.to_string().contains("4096"));
    }
}
