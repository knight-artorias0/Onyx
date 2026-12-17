//! macOS Authorization Services helper launch and process tracking.
//!
//! `AuthorizationExecuteWithPrivileges` is deprecated by Apple and cannot
//! launch arbitrary sandboxed applications without packaging work; production
//! distributions should migrate to a signed `SMJobBless` helper. This module
//! keeps the same helper protocol as the other platforms and uses marker files
//! in the private control directory because Authorization Services does not
//! return a child process handle.

use crate::engine::runner::{CANCEL_FILE, HELPER_EXIT_FILE, HELPER_PID_FILE};
use crate::platform::{HelperExit, PlatformError};
use std::ffi::{CString, c_void};
use std::fs;
use std::os::raw::c_char;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

type AuthorizationRef = *mut c_void;

#[link(name = "Security", kind = "framework")]
unsafe extern "C" {
    fn AuthorizationCreate(
        rights: *const c_void,
        environment: *const c_void,
        flags: u32,
        authorization: *mut AuthorizationRef,
    ) -> i32;
    fn AuthorizationExecuteWithPrivileges(
        authorization: AuthorizationRef,
        path_to_tool: *const c_char,
        options: u32,
        arguments: *const *mut c_char,
        communications_pipe: *mut *mut libc::FILE,
    ) -> i32;
    fn AuthorizationFree(authorization: AuthorizationRef, flags: u32) -> i32;
}

static SIGNAL_CANCEL: AtomicBool = AtomicBool::new(false);

extern "C" fn handle_signal(_sig: libc::c_int) {
    SIGNAL_CANCEL.store(true, Ordering::Relaxed);
}

pub fn install_helper_signal_handlers() {
    // SAFETY: the handler only performs an atomic store.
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

pub fn helper_cancel_requested() -> bool {
    SIGNAL_CANCEL.load(Ordering::Relaxed)
}

fn control_dir_for(request_path: &Path) -> Option<PathBuf> {
    request_path.parent().map(Path::to_path_buf)
}

/// A launched elevated helper tracked through marker files.
pub struct HelperProcess {
    control_dir: PathBuf,
    last_exit_code: Option<i32>,
    finished: bool,
}

impl HelperProcess {
    pub fn launch(request_path: &Path) -> Result<Self, PlatformError> {
        let exe = std::env::current_exe().map_err(|e| PlatformError::AuthorizationUnavailable {
            message: format!("cannot locate the ONYX executable: {e}"),
        })?;
        let exe_c = CString::new(exe.to_string_lossy().as_bytes().to_vec()).map_err(|_| {
            PlatformError::AuthorizationUnavailable {
                message: "the ONYX executable path contains a NUL byte".into(),
            }
        })?;
        let request_c =
            CString::new(request_path.to_string_lossy().as_bytes().to_vec()).map_err(|_| {
                PlatformError::AuthorizationUnavailable {
                    message: "the request path contains a NUL byte".into(),
                }
            })?;
        let arg_helper = CString::new("--helper").unwrap();
        let arg_request = CString::new("--request").unwrap();
        let mut arguments: Vec<*mut c_char> = vec![
            arg_helper.as_ptr() as *mut c_char,
            arg_request.as_ptr() as *mut c_char,
            request_c.as_ptr() as *mut c_char,
            std::ptr::null_mut(),
        ];

        // Create the authorization reference.
        let mut auth: AuthorizationRef = std::ptr::null_mut();
        // SAFETY: null rights/environment and default flags are valid; auth is
        // a valid out-pointer.
        let status =
            unsafe { AuthorizationCreate(std::ptr::null(), std::ptr::null(), 0, &mut auth) };
        if status != 0 {
            return Err(PlatformError::AuthorizationUnavailable {
                message: format!("AuthorizationCreate failed with status {status}"),
            });
        }
        // SAFETY: auth is a valid reference; path and arguments are valid
        // C strings; a null pipe lets the helper inherit stdio.
        let status = unsafe {
            AuthorizationExecuteWithPrivileges(
                auth,
                exe_c.as_ptr(),
                0,
                arguments.as_mut_ptr(),
                std::ptr::null_mut(),
            )
        };
        // SAFETY: auth was created by AuthorizationCreate.
        unsafe {
            AuthorizationFree(auth, 0);
        }
        if status != 0 {
            return Err(match status {
                -60006 => PlatformError::AuthorizationUnavailable {
                    message: "The macOS authorization prompt was cancelled.".into(),
                },
                -60005 => PlatformError::AuthorizationUnavailable {
                    message: "macOS denied authorization for the privileged helper.".into(),
                },
                _ => PlatformError::AuthorizationUnavailable {
                    message: format!(
                        "macOS Authorization Services could not launch the helper (status {status})."
                    ),
                },
            });
        }
        let control_dir = control_dir_for(request_path).ok_or_else(|| PlatformError::Helper {
            message: "request path has no parent directory".into(),
        })?;
        Ok(Self {
            control_dir,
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
        let marker = self.control_dir.join(HELPER_EXIT_FILE);
        match fs::read_to_string(&marker) {
            Ok(text) => {
                let code = text.trim().parse::<i32>().unwrap_or(-1);
                self.last_exit_code = Some(code);
                self.finished = true;
                Ok(Some(HelperExit {
                    code: Some(code),
                    success: code == 0,
                }))
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(PlatformError::Helper {
                message: format!("could not read the helper exit marker: {e}"),
            }),
        }
    }

    pub fn exit_code(&self) -> Option<i32> {
        self.last_exit_code
    }

    pub fn terminate(&mut self) {
        let _ = fs::write(self.control_dir.join(CANCEL_FILE), b"cancel\n");
        if let Ok(pid_text) = fs::read_to_string(self.control_dir.join(HELPER_PID_FILE)) {
            if let Ok(pid) = pid_text.trim().parse::<i32>() {
                // SAFETY: kill with SIGTERM is the standard cooperative stop.
                unsafe {
                    libc::kill(pid, libc::SIGTERM);
                }
            }
        }
    }
}

/// Validate the request file and its private control directory; return the uid
/// of the owning user.
pub fn helper_expected_uid(request_path: &Path) -> Result<u32, PlatformError> {
    use std::os::unix::fs::MetadataExt;
    let meta = fs::symlink_metadata(request_path).map_err(|e| PlatformError::Helper {
        message: format!("request file is unavailable: {e}"),
    })?;
    if meta.file_type().is_symlink() || !meta.file_type().is_file() {
        return Err(PlatformError::Helper {
            message: "request path is not a regular file".into(),
        });
    }
    let expected = meta.uid();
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
