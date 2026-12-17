//! Platform storage backend.
//!
//! Each operating system gets its own native implementation behind a common
//! interface:
//!
//! * **Linux** — sysfs discovery, `/proc` mount topology, raw block devices,
//!   `umount2`/`swapoff`, `O_EXCL` + `flock`, polkit (`pkexec`) helper.
//! * **Windows** — SetupAPI + `IOCTL_STORAGE_*` discovery, `\\.\PhysicalDriveN`
//!   raw access with `FILE_FLAG_NO_BUFFERING`, volume locking/dismounting, UAC
//!   (`ShellExecuteExW` `runas`) helper.
//! * **macOS** — Disk Arbitration discovery, `/dev/rdiskN` raw access,
//!   `unmount(2)` preparation, Authorization Services helper.
//!
//! Platform modules are compiled only for their target OS. A platform is only
//! claimed as "supported" after its backend has been built and tested on that
//! OS; see README.md for the current status matrix.
//!
//! No backend ever constructs a shell command from UI input. The privileged
//! helper re-discovers and re-validates the target independently before any
//! destructive operation.

pub mod mock;
pub mod types;

pub use types::*;

#[derive(Debug, thiserror::Error)]
pub enum PlatformError {
    #[error("{message}")]
    Discovery { message: String },

    #[error("Permission denied while {action}.")]
    PermissionDenied { action: String },

    #[error("Could not open {path}: {message}")]
    OpenFailed { path: String, message: String },

    #[error("{0}")]
    Safety(#[from] SafetyError),

    #[error("Could not prepare the target device: {message}")]
    Prepare { message: String },

    #[error("Authorization is unavailable: {message}")]
    AuthorizationUnavailable { message: String },

    #[error("The privileged helper failed: {message}")]
    Helper { message: String },

    #[error("{message}")]
    Unsupported { message: String },

    #[error("{message}")]
    Io { message: String },
}

/// Exit status of a launched helper process.
#[derive(Clone, Debug)]
pub struct HelperExit {
    pub code: Option<i32>,
    pub success: bool,
}

#[cfg(target_os = "linux")]
pub mod linux;

#[cfg(target_os = "linux")]
pub use linux::device::is_privileged;
#[cfg(target_os = "linux")]
pub use linux::device::{open_target, prepare_device, revalidate_device};
#[cfg(target_os = "linux")]
pub use linux::discovery::discover;
#[cfg(target_os = "linux")]
pub use linux::privilege::{
    HelperProcess, helper_cancel_requested, helper_expected_uid, install_helper_signal_handlers,
};

#[cfg(windows)]
pub mod windows;

#[cfg(windows)]
pub use windows::privilege::{
    HelperProcess, helper_cancel_requested, helper_expected_uid, install_helper_signal_handlers,
};
#[cfg(windows)]
pub use windows::{discover, is_privileged, open_target, prepare_device, revalidate_device};

#[cfg(target_os = "macos")]
pub mod macos;

#[cfg(target_os = "macos")]
pub use macos::privilege::{
    HelperProcess, helper_cancel_requested, helper_expected_uid, install_helper_signal_handlers,
};
#[cfg(target_os = "macos")]
pub use macos::{discover, is_privileged, open_target, prepare_device, revalidate_device};

#[cfg(not(any(target_os = "linux", windows, target_os = "macos")))]
pub use unsupported::{discover, is_privileged, open_target, prepare_device, revalidate_device};

#[cfg(not(any(target_os = "linux", windows, target_os = "macos")))]
mod unsupported {
    use super::*;

    pub fn discover() -> Result<Discovery, PlatformError> {
        Err(PlatformError::Unsupported {
            message: "ONYX does not implement a storage backend for this operating system.".into(),
        })
    }
    pub fn open_target(
        _device: &Device,
    ) -> Result<Box<dyn crate::engine::flash::Target>, PlatformError> {
        Err(PlatformError::Unsupported {
            message: "raw writing is not implemented for this operating system".into(),
        })
    }
    #[derive(Clone, Debug, Default)]
    pub struct PrepareReport {
        pub unmounted: Vec<String>,
        pub swaps_disabled: Vec<String>,
    }

    pub fn prepare_device(_device: &Device) -> Result<PrepareReport, PlatformError> {
        Err(PlatformError::Unsupported {
            message: "device preparation is not implemented for this operating system".into(),
        })
    }
    pub fn revalidate_device(_device: &Device, _image_size: u64) -> Result<Device, PlatformError> {
        Err(PlatformError::Unsupported {
            message: "device revalidation is not implemented for this operating system".into(),
        })
    }
    pub fn is_privileged() -> bool {
        false
    }

    // Unsupported targets compile the shared runner/helper, which expects these
    // entry points. They fail cleanly rather than elevating authorisation.
    pub struct HelperProcess;

    impl HelperProcess {
        pub fn launch(_request_path: &std::path::Path) -> Result<Self, PlatformError> {
            Err(PlatformError::Unsupported {
                message: "privileged helper launch is not implemented for this operating system"
                    .into(),
            })
        }
        pub fn try_wait(&mut self) -> Result<Option<HelperExit>, PlatformError> {
            Err(PlatformError::Unsupported {
                message: "privileged helper launch is not implemented for this operating system"
                    .into(),
            })
        }
        pub fn exit_code(&self) -> Option<i32> {
            None
        }
        pub fn terminate(&mut self) {}
    }

    pub fn helper_expected_uid(_request_path: &std::path::Path) -> Result<u32, PlatformError> {
        Err(PlatformError::Unsupported {
            message: "privileged helper launch is not implemented for this operating system".into(),
        })
    }

    pub fn helper_cancel_requested() -> bool {
        false
    }

    pub fn install_helper_signal_handlers() {}
}
