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
    #[cfg(target_os = "macos")]
    let marker_dir = request_path.parent().map(Path::to_path_buf);
    #[cfg(target_os = "macos")]
    if let Some(dir) = &marker_dir {
        write_helper_marker(
            &dir.join(runner::HELPER_PID_FILE),
            &std::process::id().to_string(),
        );
    }
    let result = helper_main(request_path);
    let code = match result {
        Ok(code) => code,
        Err(err) => {
            eprintln!("onyx helper: {err}");
            2
        }
    };
    #[cfg(target_os = "macos")]
    if let Some(dir) = &marker_dir {
        write_helper_marker(&dir.join(runner::HELPER_EXIT_FILE), &code.to_string());
    }
    code
}

/// Write a small root-owned marker file without following symlinks. Used only
/// by the macOS Authorization Services launcher, which has no child handle.
#[cfg(target_os = "macos")]
fn write_helper_marker(path: &Path, contents: &str) {
    use std::io::Write;
    use std::os::unix::fs::OpenOptionsExt;
    // The helper runs as root while the control directory belongs to the
    // requesting user. Marker files hold only a PID or exit code, so make them
    // readable inside that private 0700 directory.
    let mut opts = fs::OpenOptions::new();
    opts.write(true)
        .create_new(true)
        .mode(0o644)
        .custom_flags(0x0100 | libc::O_CLOEXEC);
    if let Ok(mut file) = opts.open(path) {
        let _ = file.write_all(contents.as_bytes());
        let _ = file.flush();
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
    let watcher = match std::thread::Builder::new()
        .name("onyx-cancel-watch".into())
        .spawn(move || {
            while !done_watcher.load(Ordering::Relaxed) {
                if platform::helper_cancel_requested() || cancel_path.exists() {
                    cancel_watcher.store(true, Ordering::Relaxed);
                    break;
                }
                std::thread::sleep(Duration::from_millis(50));
            }
        }) {
        Ok(watcher) => watcher,
        Err(e) => {
            status.emit(&JobEvent::Failed {
                message: format!("The ONYX helper could not start its cancellation watcher: {e}"),
                hint: "Try again. If this persists, check system resource limits.".into(),
                code: "helper_start_failed".into(),
                bytes_written: None,
            });
            return Ok(1);
        }
    };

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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::checksum::{sha256_bytes, to_hex};
    use crate::engine::flash::FlashOptions;
    use crate::engine::runner::{PROTOCOL_VERSION, REQUEST_FILE};
    use crate::engine::verify::VerifyMode;
    use crate::platform::mock;
    use tempfile::tempdir;

    #[test]
    fn helper_simulation_job_writes_full_event_stream() {
        let dir = tempdir().unwrap();
        let control = dir.path().join("control");
        {
            let mut builder = fs::DirBuilder::new();
            #[cfg(unix)]
            {
                use std::os::unix::fs::DirBuilderExt;
                builder.mode(0o700);
            }
            builder.create(&control).unwrap();
        }
        let image = dir.path().join("image.img");
        let data: Vec<u8> = (0..50_000).map(|i| ((i * 17) % 251) as u8).collect();
        fs::write(&image, &data).unwrap();
        let req = JobRequest {
            version: PROTOCOL_VERSION,
            image_path: image.to_string_lossy().into_owned(),
            image_size: data.len() as u64,
            image_sha256: Some(to_hex(&sha256_bytes(&data))),
            target: mock::simulation_device(1_000_000_000),
            options: FlashOptions {
                buffer_size: 4096,
                verify: VerifyMode::ByteForByte,
                compute_sha256: true,
            },
            control_dir: control.to_string_lossy().into_owned(),
            simulation: true,
        };
        let request_path = control.join(REQUEST_FILE);
        fs::write(&request_path, serde_json::to_vec(&req).unwrap()).unwrap();

        let code = run_helper(&request_path);
        assert_eq!(code, 0);

        let status = fs::read_to_string(control.join(STATUS_FILE)).unwrap();
        let events: Vec<JobEvent> = status
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect();
        assert!(matches!(
            events.first(),
            Some(JobEvent::Started {
                simulated: true,
                ..
            })
        ));
        assert!(events.iter().any(|ev| matches!(
            ev,
            JobEvent::Message { text } if text.contains("Target formatted")
        )));
        assert!(
            events
                .iter()
                .any(|ev| matches!(ev, JobEvent::Complete { .. }))
        );
        assert!(
            !events
                .iter()
                .any(|ev| matches!(ev, JobEvent::Failed { .. }))
        );
    }

    #[test]
    fn helper_rejects_missing_request_with_exit_code_two() {
        let dir = tempdir().unwrap();
        let code = run_helper(&dir.path().join("missing.json"));
        assert_eq!(code, 2);
    }
}
