//! Windows UAC elevation and helper process management.
//!
//! The unprivileged GUI launches the same executable with the `runas` verb
//! through `ShellExecuteExW`, which shows the standard UAC consent prompt and
//! returns a process handle. No shell or command interpreter is involved.

use super::util::{ERROR_CANCELLED, close_handle, last_error_code, to_wide};
use crate::platform::{HelperExit, PlatformError};
use std::path::Path;
use windows_sys::Win32::Foundation::{HANDLE, WAIT_FAILED, WAIT_OBJECT_0};
use windows_sys::Win32::System::Threading::{
    GetExitCodeProcess, TerminateProcess, WaitForSingleObject,
};
use windows_sys::Win32::UI::Shell::{
    SEE_MASK_FLAG_NO_UI, SEE_MASK_NOCLOSEPROCESS, SHELLEXECUTEINFOW, ShellExecuteExW,
};
use windows_sys::Win32::UI::WindowsAndMessaging::SW_HIDE;

/// A launched elevated helper process.
pub struct HelperProcess {
    process: HANDLE,
    last_exit_code: Option<i32>,
    finished: bool,
}

// SAFETY: the handle is only used by the monitor thread that owns it.
unsafe impl Send for HelperProcess {}

impl Drop for HelperProcess {
    fn drop(&mut self) {
        if !self.process.is_null() {
            close_handle(self.process);
            self.process = std::ptr::null_mut();
        }
    }
}

impl HelperProcess {
    /// Launch `onyx --helper --request <request_path>` through UAC.
    pub fn launch(request_path: &Path) -> Result<Self, PlatformError> {
        let exe = std::env::current_exe().map_err(|e| PlatformError::AuthorizationUnavailable {
            message: format!("cannot locate the ONYX executable: {e}"),
        })?;
        let exe_wide = to_wide(&exe.to_string_lossy());
        let verb = to_wide("runas");
        let parameters = format!("--helper --request \"{}\"", request_path.to_string_lossy());
        let params_wide = to_wide(&parameters);

        // SAFETY: SHELLEXECUTEINFOW is a plain C struct; zero-initialised is the
        // documented initial state. All pointed-to strings outlive the call.
        let mut info: SHELLEXECUTEINFOW = unsafe { std::mem::zeroed() };
        info.cbSize = std::mem::size_of::<SHELLEXECUTEINFOW>() as u32;
        info.fMask = SEE_MASK_NOCLOSEPROCESS | SEE_MASK_FLAG_NO_UI;
        info.hwnd = std::ptr::null_mut();
        info.lpVerb = verb.as_ptr();
        info.lpFile = exe_wide.as_ptr();
        info.lpParameters = params_wide.as_ptr();
        info.lpDirectory = std::ptr::null();
        info.nShow = SW_HIDE;
        info.lpIDList = std::ptr::null_mut();
        info.lpClass = std::ptr::null();
        info.hProcess = std::ptr::null_mut();

        // SAFETY: `info` is valid for the duration of the call.
        let ok = unsafe { ShellExecuteExW(&mut info) };
        if ok == 0 {
            let code = last_error_code();
            if code == ERROR_CANCELLED {
                return Err(PlatformError::AuthorizationUnavailable {
                    message: "The UAC elevation prompt was cancelled or denied.".into(),
                });
            }
            return Err(PlatformError::AuthorizationUnavailable {
                message: format!(
                    "Windows could not start the elevated helper (error {code}: {}).",
                    std::io::Error::from_raw_os_error(code as i32)
                ),
            });
        }
        if info.hProcess.is_null() {
            return Err(PlatformError::AuthorizationUnavailable {
                message: "The elevated helper process handle was not returned.".into(),
            });
        }
        Ok(Self {
            process: info.hProcess,
            last_exit_code: None,
            finished: false,
        })
    }

    pub fn try_wait(&mut self) -> Result<Option<HelperExit>, PlatformError> {
        if self.finished {
            return Ok(Some(HelperExit {
                code: self.last_exit_code,
                success: self.last_exit_code == Some(0),
            }));
        }
        // SAFETY: process is a valid handle owned by self.
        let wait = unsafe { WaitForSingleObject(self.process, 0) };
        if wait == WAIT_OBJECT_0 {
            let mut code = 0u32;
            // SAFETY: valid process handle and out-pointer.
            let ok = unsafe { GetExitCodeProcess(self.process, &mut code) };
            if ok == 0 {
                return Err(PlatformError::Helper {
                    message: format!(
                        "could not read the helper exit code: {}",
                        std::io::Error::last_os_error()
                    ),
                });
            }
            let signed = code as i32;
            self.last_exit_code = Some(signed);
            self.finished = true;
            Ok(Some(HelperExit {
                code: Some(signed),
                success: signed == 0,
            }))
        } else if wait == WAIT_FAILED {
            Err(PlatformError::Helper {
                message: format!(
                    "could not poll the helper process: {}",
                    std::io::Error::last_os_error()
                ),
            })
        } else {
            Ok(None)
        }
    }

    pub fn exit_code(&self) -> Option<i32> {
        self.last_exit_code
    }

    pub fn terminate(&mut self) {
        if !self.process.is_null() && !self.finished {
            // SAFETY: valid process handle.
            unsafe {
                TerminateProcess(self.process, 1);
            }
            self.finished = true;
        }
    }
}

/// Windows has no uid; UAC already ties elevation to the interactive user.
/// Validate that the request is a regular file inside an existing directory
/// and return a placeholder uid accepted by the shared runner.
pub fn helper_expected_uid(request_path: &Path) -> Result<u32, PlatformError> {
    let meta = std::fs::symlink_metadata(request_path).map_err(|e| PlatformError::Helper {
        message: format!("request file is unavailable: {e}"),
    })?;
    if meta.file_type().is_symlink() || !meta.file_type().is_file() {
        return Err(PlatformError::Helper {
            message: "request path is not a regular file".into(),
        });
    }
    let parent = request_path.parent().ok_or_else(|| PlatformError::Helper {
        message: "request path has no parent directory".into(),
    })?;
    let dir_meta = std::fs::symlink_metadata(parent).map_err(|e| PlatformError::Helper {
        message: format!("control directory is unavailable: {e}"),
    })?;
    if !dir_meta.file_type().is_dir() {
        return Err(PlatformError::Helper {
            message: "control directory is not a directory".into(),
        });
    }
    Ok(0)
}

/// Windows has no POSIX signals; cancellation is driven by the cancel file and
/// process termination by the process handle.
pub fn helper_cancel_requested() -> bool {
    false
}

pub fn install_helper_signal_handlers() {
    // Console control handlers are not required: the helper watches the cancel
    // file in its control directory and is terminated through its process
    // handle if it does not stop cooperatively.
}
