//! Linux privilege escalation and helper process management.
//!
//! ONYX never asks the user to run the desktop application as root. Instead,
//! the unprivileged GUI launches the same executable in `--helper` mode via
//! `pkexec`, which authenticates the user through polkit. The helper validates
//! the requesting user's ownership of the private control directory and the
//! request file, then independently re-discovers and re-validates the target.

use crate::engine::runner::HELPER_LOG_FILE;
use crate::platform::{HelperExit, PlatformError};
use std::fs;
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};

static SIGNAL_CANCEL: AtomicBool = AtomicBool::new(false);

extern "C" fn handle_signal(_sig: libc::c_int) {
    // Async-signal-safe: only an atomic store.
    SIGNAL_CANCEL.store(true, Ordering::Relaxed);
}

/// Install SIGTERM/SIGINT handlers so the helper can stop between chunks and
/// synchronize the device before exiting.
pub fn install_helper_signal_handlers() {
    // SAFETY: `handle_signal` only performs an atomic store, which is
    // async-signal-safe. `signal` is called once at helper startup.
    unsafe {
        libc::signal(
            libc::SIGTERM,
            handle_signal as *const () as libc::sighandler_t,
        );
        libc::signal(
            libc::SIGINT,
            handle_signal as *const () as libc::sighandler_t,
        );
        libc::signal(
            libc::SIGHUP,
            handle_signal as *const () as libc::sighandler_t,
        );
    }
}

/// True once the helper has received a termination signal.
pub fn helper_cancel_requested() -> bool {
    SIGNAL_CANCEL.load(Ordering::Relaxed)
}

fn find_pkexec() -> Option<PathBuf> {
    if let Some(paths) = std::env::var_os("PATH") {
        for dir in std::env::split_paths(&paths) {
            let candidate = dir.join("pkexec");
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }
    for candidate in ["/usr/bin/pkexec", "/bin/pkexec"] {
        let p = PathBuf::from(candidate);
        if p.is_file() {
            return Some(p);
        }
    }
    None
}

/// A launched elevated helper process.
pub struct HelperProcess {
    child: Child,
    last_exit_code: Option<i32>,
}

impl HelperProcess {
    /// Launch `onyx --helper --request <request_path>` through polkit's pkexec.
    pub fn launch(request_path: &Path) -> Result<Self, PlatformError> {
        let exe = std::env::current_exe().map_err(|e| PlatformError::AuthorizationUnavailable {
            message: format!("cannot locate the ONYX executable: {e}"),
        })?;
        let pkexec = find_pkexec().ok_or_else(|| PlatformError::AuthorizationUnavailable {
            message: "polkit's pkexec was not found. Install polkit (the 'polkit' package on Arch/Fedora, 'policykit-1'/'pkexec' on Debian/Ubuntu) so ONYX can request authorization without running the whole interface as root.".into(),
        })?;
        // Capture helper stdout/stderr in a fresh user-owned file in the private
        // control directory. The parent opens the descriptor before elevation,
        // so startup validation errors and panics are visible to the GUI even
        // when the helper exits before writing a status event.
        let control_dir = request_path.parent().ok_or_else(|| PlatformError::Helper {
            message: "request path has no parent directory".into(),
        })?;
        let log_path = control_dir.join(HELPER_LOG_FILE);
        let log_file = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC)
            .open(&log_path)
            .map_err(|e| PlatformError::Helper {
                message: format!("could not create helper diagnostic log: {e}"),
            })?;
        let log_err = log_file.try_clone().map_err(|e| PlatformError::Helper {
            message: format!("could not duplicate helper diagnostic log handle: {e}"),
        })?;
        let child = Command::new(pkexec)
            .arg(&exe)
            .arg("--helper")
            .arg("--request")
            .arg(request_path)
            .stdin(Stdio::null())
            .stdout(Stdio::from(log_file))
            .stderr(Stdio::from(log_err))
            .spawn()
            .map_err(|e| PlatformError::AuthorizationUnavailable {
                message: format!("could not start pkexec: {e}"),
            })?;
        Ok(Self {
            child,
            last_exit_code: None,
        })
    }

    pub fn try_wait(&mut self) -> Result<Option<HelperExit>, PlatformError> {
        match self.child.try_wait() {
            Ok(Some(status)) => {
                let code = status.code();
                self.last_exit_code = code;
                Ok(Some(HelperExit {
                    code,
                    success: status.success(),
                }))
            }
            Ok(None) => Ok(None),
            Err(e) => Err(PlatformError::Helper {
                message: format!("could not poll the helper: {e}"),
            }),
        }
    }

    pub fn exit_code(&self) -> Option<i32> {
        self.last_exit_code
    }

    pub fn terminate(&mut self) {
        let _ = self.child.kill();
    }
}

/// Validate the request file supplied on the helper command line and return the
/// uid of the requesting user that owns it.
pub fn helper_expected_uid(request_path: &Path) -> Result<u32, PlatformError> {
    use std::os::unix::fs::MetadataExt;

    let meta = fs::symlink_metadata(request_path).map_err(|e| PlatformError::Helper {
        message: format!("request file is unavailable: {e}"),
    })?;
    if !meta.file_type().is_file() {
        return Err(PlatformError::Helper {
            message: "request path is not a regular file".into(),
        });
    }
    let caller_uid = std::env::var("PKEXEC_UID")
        .ok()
        .and_then(|s| s.parse::<u32>().ok())
        .or_else(|| {
            std::env::var("SUDO_UID")
                .ok()
                .and_then(|s| s.parse::<u32>().ok())
        });
    let expected = match caller_uid {
        Some(uid) => {
            if meta.uid() != uid {
                return Err(PlatformError::Helper {
                    message: "request file is not owned by the requesting user".into(),
                });
            }
            uid
        }
        // Manually launched as root (e.g. from a terminal): trust the owner of
        // the file, but the directory still has to be private to that user.
        None => meta.uid(),
    };
    let parent = request_path.parent().ok_or_else(|| PlatformError::Helper {
        message: "request path has no parent directory".into(),
    })?;
    let dir_meta = fs::symlink_metadata(parent).map_err(|e| PlatformError::Helper {
        message: format!("control directory is unavailable: {e}"),
    })?;
    if !dir_meta.file_type().is_dir() {
        return Err(PlatformError::Helper {
            message: "control directory is not a directory".into(),
        });
    }
    if dir_meta.uid() != expected {
        return Err(PlatformError::Helper {
            message: "control directory is owned by a different user".into(),
        });
    }
    if dir_meta.mode() & 0o077 != 0 {
        return Err(PlatformError::Helper {
            message: "control directory permissions are too open".into(),
        });
    }
    Ok(expected)
}

/// The uid that must own the status file (helper side).
pub fn helper_status_uid() -> Option<u32> {
    helper_expected_uid_soft()
}

fn helper_expected_uid_soft() -> Option<u32> {
    std::env::var("PKEXEC_UID")
        .ok()
        .and_then(|s| s.parse::<u32>().ok())
        .or_else(|| {
            std::env::var("SUDO_UID")
                .ok()
                .and_then(|s| s.parse::<u32>().ok())
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pkexec_lookup_or_graceful_none() {
        // On a normal Linux system pkexec exists; either way the return must
        // not panic and any found path must end in pkexec.
        if let Some(p) = find_pkexec() {
            assert!(p.ends_with("pkexec"));
            assert!(p.is_file());
        }
    }
}
