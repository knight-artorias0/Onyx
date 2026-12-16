//! Privileged helper entry point.
//!
//! The GUI launches this mode through the OS authorization mechanism
//! (`pkexec` on Linux, UAC `runas` on Windows, Authorization Services on macOS).
//! It reads a job request from a private, user-owned control directory,
//! validates ownership and every field, writes progress/result events to a
//! status file in that directory, and exits.
//!
//! The helper never executes shell commands and never trusts the request: it
//! re-discovers and re-validates the target before opening any device.

use crate::engine::runner::{self, CANCEL_FILE, JobEvent, JobRequest, STATUS_FILE, StatusWriter};
use crate::platform;
use std::fs;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

const MAX_REQUEST_BYTES: u64 = 2 * 1024 * 1024;

/// Run the helper for `request_path`. Returns the process exit code:
/// 0 = job completed or was cancelled cleanly, 1 = job failed, 2 = invalid
/// invocation/request.
pub fn run_helper(request_path: &Path) -> i32 {
    match helper_main(request_path) {
        Ok(code) => code,
        Err(err) => {
            eprintln!("onyx helper: {err}");
            2
        }
    }
}

fn helper_main(request_path: &Path) -> Result<i32, String> {
    let expected_uid = platform::helper_expected_uid(request_path).map_err(|e| e.to_string())?;
    let parent = request_path
        .parent()
        .ok_or_else(|| "request path has no parent directory".to_string())?;
    let control_dir =
        fs::canonicalize(parent).map_err(|e| format!("cannot resolve control directory: {e}"))?;
    runner::validate_control_dir(&control_dir, Some(expected_uid))?;

    let meta = fs::symlink_metadata(request_path)
        .map_err(|e| format!("cannot inspect request file: {e}"))?;
    if !meta.file_type().is_file() {
        return Err("request path is not a regular file".into());
    }
    if meta.len() > MAX_REQUEST_BYTES {
        return Err("request file is too large".into());
    }
    let text =
        fs::read_to_string(request_path).map_err(|e| format!("cannot read request file: {e}"))?;
    let mut req: JobRequest = serde_json::from_str(&text)
        .map_err(|e| format!("request file is not a valid ONYX job: {e}"))?;

    // The request may only refer to the control directory it arrived in.
    let claimed = fs::canonicalize(&req.control_dir)
        .map_err(|e| format!("cannot resolve requested control directory: {e}"))?;
    if claimed != control_dir {
        return Err("request control directory does not match the request location".into());
    }
    req.control_dir = control_dir.to_string_lossy().into_owned();

    runner::validate_request_metadata(&req).map_err(|e| e.to_string())?;

    let status_path = control_dir.join(STATUS_FILE);
    let mut status = StatusWriter::create(&status_path, Some(expected_uid))
        .map_err(|e| format!("cannot create status file: {e}"))?;

    if !req.simulation && !platform::is_privileged() {
        status.emit(&JobEvent::Failed {
            message: "The ONYX helper is not running with administrator privileges.".into(),
            hint: "Authorize the operation through the system prompt. Do not run the interface as root.".into(),
            code: "not_privileged".into(),
            bytes_written: None,
        });
        return Ok(1);
    }

    platform::install_helper_signal_handlers();

    let cancel = Arc::new(AtomicBool::new(false));
    let done = Arc::new(AtomicBool::new(false));
    let cancel_watcher = cancel.clone();
    let done_watcher = done.clone();
    let cancel_path = control_dir.join(CANCEL_FILE);
    let watcher = std::thread::Builder::new()
        .name("onyx-cancel-watch".into())
        .spawn(move || {
            while !done_watcher.load(Ordering::Relaxed) {
                if platform::helper_cancel_requested() || cancel_path.exists() {
                    cancel_watcher.store(true, Ordering::Relaxed);
                    break;
                }
                std::thread::sleep(Duration::from_millis(50));
            }
        })
        .map_err(|e| format!("cannot start cancellation watcher: {e}"))?;

    let mut clean_outcome = false;
    {
        let mut emit = |ev: JobEvent| {
            if matches!(ev, JobEvent::Complete { .. } | JobEvent::Cancelled { .. }) {
                clean_outcome = true;
            }
            status.emit(&ev);
        };
        runner::run_job(&req, &mut emit, &cancel, true);
    }

    done.store(true, Ordering::Relaxed);
    let _ = watcher.join();

    Ok(if clean_outcome { 0 } else { 1 })
}
