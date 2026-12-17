//! Windows storage backend.
//!
//! Discovery uses SetupAPI's disk interface class plus direct
//! `\\.\PhysicalDriveN` probing. Raw access opens the whole disk with
//! `FILE_FLAG_NO_BUFFERING | FILE_FLAG_WRITE_THROUGH`, removes mounted volumes
//! with `FSCTL_LOCK_VOLUME` / `FSCTL_DISMOUNT_VOLUME`, and elevates the helper
//! through UAC (`ShellExecuteExW` with the `runas` verb).

pub mod device;
pub mod discovery;
pub mod privilege;
pub mod util;

pub use device::{is_privileged, open_target, prepare_device, revalidate_device};
pub use discovery::discover;
