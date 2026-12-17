//! Job orchestration shared by the GUI and the privileged helper.
//!
//! The GUI never talks to a real block device directly unless it is already
//! running as root. Normally it launches `onyx --helper --request <file>` through
//! the platform's elevation mechanism. The helper re-validates everything in
//! the request, streams JSON-line events to a status file in a user-owned
//! control directory, and performs the write/verification.
//!
//! The same `run_job` code also executes simulation jobs inside a worker thread
//! of the GUI, writing to a regular file. Simulation is clearly labelled and
//! never touches real hardware.

use crate::engine::checksum::{from_hex, sha256_file, to_hex};
use crate::engine::errors::{EngineError, EngineResult};
use crate::engine::flash::{FileTarget, FlashOptions, FlashReport, flash_image};
use crate::engine::progress::{Phase, Progress, Tracker};
use crate::engine::wipe::format_target;
use crate::platform::{
    self, Device, PlatformError, PlatformKind, SafetyError, check_target, revalidate_device,
};
use serde::{Deserialize, Serialize};
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

pub const PROTOCOL_VERSION: u32 = 1;
pub const STATUS_FILE: &str = "status.jsonl";
pub const REQUEST_FILE: &str = "request.json";
pub const CANCEL_FILE: &str = "cancel";
/// Helper stdout/stderr capture file, created before elevation and removed with
/// the control directory.
pub const HELPER_LOG_FILE: &str = "helper.log";
pub const SIM_TARGET_FILE: &str = "sim-target.bin";
/// macOS Authorization Services helper handshake files in the control dir.
pub const HELPER_PID_FILE: &str = "helper.pid";
pub const HELPER_EXIT_FILE: &str = "helper.exit";

// ---------------------------------------------------------------------------
// Wire protocol
// ---------------------------------------------------------------------------

/// Request sent to the helper (or used for an in-process privileged job).
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct JobRequest {
    pub version: u32,
    pub image_path: String,
    pub image_size: u64,
    /// SHA-256 computed by the UI, re-checked by the helper before writing.
    pub image_sha256: Option<String>,
    pub target: Device,
    pub options: FlashOptions,
    pub control_dir: String,
    pub simulation: bool,
}

/// Fields supplied by the UI when starting a job.
#[derive(Clone, Debug)]
pub struct NewJob {
    pub image_path: String,
    pub image_size: u64,
    pub image_sha256: Option<String>,
    pub target: Device,
    pub options: FlashOptions,
    pub simulation: bool,
}

/// Events streamed from the worker/helper to the UI.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "event", rename_all = "snake_case")]
pub enum JobEvent {
    Started {
        privileged: bool,
        simulated: bool,
    },
    Progress {
        progress: Progress,
    },
    Message {
        text: String,
    },
    Complete {
        report: FlashReport,
        device: Device,
    },
    Cancelled {
        message: String,
        hint: String,
        code: String,
        bytes_written: Option<u64>,
    },
    Failed {
        message: String,
        hint: String,
        code: String,
        bytes_written: Option<u64>,
    },
}

impl JobEvent {
    pub fn is_terminal(&self) -> bool {
        matches!(
            self,
            Self::Complete { .. } | Self::Failed { .. } | Self::Cancelled { .. }
        )
    }
}

// ---------------------------------------------------------------------------
// Status writer (helper side) and tail (UI side)
// ---------------------------------------------------------------------------

/// Append-only JSON-lines writer used by the helper. Progress events are
/// throttled so the status file never becomes the bottleneck.
pub struct StatusWriter {
    file: File,
    last_progress_at: Option<(Instant, Phase, u64)>,
}

impl StatusWriter {
    pub fn create(path: &Path, expected_uid: Option<u32>) -> io::Result<Self> {
        let mut opts = OpenOptions::new();
        // Refuse a pre-existing path: the control directory is user-writable,
        // so the elevated helper must create its own fresh status file rather
        // than truncating a file or hard link prepared by the requester.
        opts.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600);
            opts.custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC);
        }
        let file = opts.open(path)?;
        #[cfg(unix)]
        if let Some(uid) = expected_uid {
            use std::os::unix::fs::MetadataExt;
            // The helper normally runs as root while the control directory is
            // owned by the unprivileged requesting user. Transfer ownership of
            // the freshly created status file so the UI can read it and so the
            // ownership check below remains meaningful.
            let meta = file.metadata()?;
            if !meta.file_type().is_file() {
                return Err(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    "status file is not a regular file",
                ));
            }
            if meta.uid() != uid {
                // SAFETY: valid descriptor; -1 leaves the group unchanged.
                let rc = unsafe {
                    libc::fchown(std::os::unix::io::AsRawFd::as_raw_fd(&file), uid, u32::MAX)
                };
                if rc != 0 {
                    return Err(io::Error::new(
                        io::ErrorKind::PermissionDenied,
                        format!(
                            "status file is owned by uid {} instead of {}: {}",
                            meta.uid(),
                            uid,
                            io::Error::last_os_error()
                        ),
                    ));
                }
            }
            let meta = file.metadata()?;
            if meta.uid() != uid {
                return Err(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    "status file is not owned by the requesting user",
                ));
            }
        }
        #[cfg(not(unix))]
        let _ = expected_uid;
        Ok(Self {
            file,
            last_progress_at: None,
        })
    }

    pub fn emit(&mut self, event: &JobEvent) {
        // Throttle progress to at most ~20 updates per second, always keeping
        // phase changes, the first event and final values.
        if let JobEvent::Progress { progress } = event {
            let now = Instant::now();
            if let Some((last_at, last_phase, last_bytes)) = self.last_progress_at {
                let terminal_for_phase =
                    progress.bytes_done == progress.total || progress.bytes_done == 0;
                if last_phase == progress.phase
                    && !terminal_for_phase
                    && now.duration_since(last_at) < Duration::from_millis(50)
                    && progress.bytes_done != last_bytes
                {
                    return;
                }
            }
            self.last_progress_at = Some((now, progress.phase, progress.bytes_done));
        }
        let mut line = match serde_json::to_vec(event) {
            Ok(v) => v,
            Err(_) => return,
        };
        line.push(b'\n');
        if self.file.write_all(&line).is_ok() {
            let _ = self.file.flush();
        }
    }
}

/// Reads JSON lines appended to a status file, tolerating partial writes.
pub struct StatusTail {
    path: PathBuf,
    file: Option<File>,
    buffer: Vec<u8>,
}

impl StatusTail {
    pub fn new(path: PathBuf) -> Self {
        Self {
            path,
            file: None,
            buffer: Vec::new(),
        }
    }

    fn ensure_open(&mut self) -> bool {
        if self.file.is_some() {
            return true;
        }
        match File::open(&self.path) {
            Ok(f) => {
                self.file = Some(f);
                true
            }
            Err(_) => false,
        }
    }

    /// Read newly appended bytes and parse complete JSON lines.
    pub fn poll(&mut self) -> Vec<JobEvent> {
        let mut events = Vec::new();
        if !self.ensure_open() {
            return events;
        }
        let mut chunk = [0u8; 8192];
        loop {
            let Some(file) = self.file.as_mut() else {
                break;
            };
            match file.read(&mut chunk) {
                Ok(0) => break,
                Ok(n) => self.buffer.extend_from_slice(&chunk[..n]),
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(_) => break,
            }
        }
        while let Some(pos) = self.buffer.iter().position(|b| *b == b'\n') {
            let line: Vec<u8> = self.buffer.drain(..=pos).collect();
            let line = &line[..line.len().saturating_sub(1)];
            if line.is_empty() {
                continue;
            }
            if let Ok(ev) = serde_json::from_slice::<JobEvent>(line) {
                events.push(ev);
            }
        }
        events
    }
}

// ---------------------------------------------------------------------------
// Control directories and request files
// ---------------------------------------------------------------------------

fn unique_token() -> String {
    use std::sync::atomic::AtomicU64;
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let n = COUNTER.fetch_add(1, Ordering::Relaxed);
    format!("{:x}-{:x}-{:x}", nanos, std::process::id(), n)
}

/// Create a fresh, private per-job control directory in the system temp dir.
pub fn create_control_dir() -> Result<PathBuf, String> {
    let base = std::env::temp_dir();
    for _ in 0..16 {
        let dir = base.join(format!("onyx-job-{}", unique_token()));
        #[allow(unused_mut)]
        let mut builder = fs::DirBuilder::new();
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            builder.mode(0o700);
        }
        match builder.create(&dir) {
            Ok(()) => return Ok(dir),
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(format!("could not create control directory: {e}")),
        }
    }
    Err("could not create a unique control directory".to_string())
}

fn write_request_file(path: &Path, req: &JobRequest) -> Result<(), String> {
    let json =
        serde_json::to_vec_pretty(req).map_err(|e| format!("could not encode request: {e}"))?;
    let mut opts = OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
        opts.custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC);
    }
    let mut f = opts
        .open(path)
        .map_err(|e| format!("could not create request file: {e}"))?;
    f.write_all(&json)
        .map_err(|e| format!("could not write request file: {e}"))?;
    f.flush()
        .map_err(|e| format!("could not flush request file: {e}"))?;
    Ok(())
}

// ---------------------------------------------------------------------------
// Job execution (helper or in-process worker)
// ---------------------------------------------------------------------------

enum Failure {
    Engine(EngineError),
    Platform(PlatformError),
    Safety(SafetyError),
    Message {
        message: String,
        hint: String,
        code: String,
    },
}

impl From<EngineError> for Failure {
    fn from(e: EngineError) -> Self {
        Self::Engine(e)
    }
}
impl From<PlatformError> for Failure {
    fn from(e: PlatformError) -> Self {
        Self::Platform(e)
    }
}
impl From<SafetyError> for Failure {
    fn from(e: SafetyError) -> Self {
        Self::Safety(e)
    }
}

fn safety_hint(e: &SafetyError) -> &'static str {
    match e {
        SafetyError::SystemDisk { .. } => {
            "This device holds the running operating system. Choose a removable USB device instead."
        }
        SafetyError::FixedInternal => {
            "Use a USB flash drive, USB SSD/HDD or SD card. Internal fixed disks are never offered as targets."
        }
        SafetyError::ReadOnly => "Remove write protection or choose another device.",
        SafetyError::ImageTooLarge { .. } => "Choose a target with a larger capacity.",
        SafetyError::UnknownCapacity => {
            "Reconnect the device. If it still reports no capacity, do not use it."
        }
        SafetyError::InvalidDevicePath { .. } => {
            "Re-select the device from the list. ONYX only opens whole-disk device paths reported by the OS."
        }
        SafetyError::DeviceChanged { .. } | SafetyError::NotConnected => {
            "Re-select the target device and confirm again."
        }
        SafetyError::Busy { .. } => {
            "Close programs using the device. If a volume is still mounted, eject it and try again."
        }
        SafetyError::SimulationDisabled => {
            "Enable the simulation target in Settings if you want to test."
        }
    }
}

fn platform_code(e: &PlatformError) -> String {
    match e {
        PlatformError::Safety(s) => format!("safety_{:?}", s)
            .to_ascii_lowercase()
            .replace([' ', '{', '}'], "_"),
        PlatformError::PermissionDenied { .. } => "permission_denied".into(),
        PlatformError::AuthorizationUnavailable { .. } => "authorization_unavailable".into(),
        PlatformError::OpenFailed { .. } => "open_failed".into(),
        PlatformError::Prepare { .. } => "prepare_failed".into(),
        PlatformError::Discovery { .. } => "discovery_failed".into(),
        PlatformError::Helper { .. } => "helper_failed".into(),
        PlatformError::Unsupported { .. } => "unsupported".into(),
        PlatformError::Io { .. } => "io_failed".into(),
    }
}

fn platform_hint(e: &PlatformError) -> &'static str {
    match e {
        PlatformError::Safety(s) => safety_hint(s),
        PlatformError::PermissionDenied { .. } => {
            "Approve the system authorization prompt. On Linux ensure polkit's pkexec is installed; on Windows approve UAC; on macOS enter an administrator password."
        }
        PlatformError::AuthorizationUnavailable { .. } => {
            "Install a polkit authentication agent (Linux), run from an interactive desktop session, or run ONYX once as root from a terminal."
        }
        PlatformError::OpenFailed { .. } | PlatformError::Prepare { .. } => {
            "Close any programs using the device, re-plug it, and try again. Some card readers do not support raw writes."
        }
        PlatformError::Discovery { .. } => {
            "Reconnect the device and refresh. If you are in a container or sandbox, device access may be restricted."
        }
        PlatformError::Helper { .. } => {
            "Make sure the ONYX helper binary is intact. Check the system log for details."
        }
        PlatformError::Unsupported { .. } => {
            "This operating system does not have an ONYX storage backend in this build."
        }
        PlatformError::Io { .. } => "Check the device connection and try again.",
    }
}

fn failure_message(f: &Failure) -> (String, String, String, Option<u64>) {
    match f {
        Failure::Engine(e) => (
            e.to_string(),
            e.recovery_hint().to_string(),
            e.code().to_string(),
            e.bytes_written(),
        ),
        Failure::Platform(e) => (
            e.to_string(),
            platform_hint(e).to_string(),
            platform_code(e),
            None,
        ),
        Failure::Safety(e) => (
            e.to_string(),
            safety_hint(e).to_string(),
            "safety_denied".to_string(),
            None,
        ),
        Failure::Message {
            message,
            hint,
            code,
        } => (message.clone(), hint.clone(), code.clone(), None),
    }
}

fn emit_failure(emit: &mut dyn FnMut(JobEvent), f: Failure) {
    let (message, hint, code, bytes_written) = failure_message(&f);
    let cancelled = matches!(
        &f,
        Failure::Engine(EngineError::Cancelled { .. })
            | Failure::Engine(EngineError::VerificationCancelled { .. })
    );
    if cancelled {
        emit(JobEvent::Cancelled {
            message,
            hint,
            code,
            bytes_written,
        });
    } else {
        emit(JobEvent::Failed {
            message,
            hint,
            code,
            bytes_written,
        });
    }
}

fn open_image_checked(req: &JobRequest) -> Result<PathBuf, Failure> {
    let path = Path::new(&req.image_path);
    let canonical = fs::canonicalize(path).map_err(|e| EngineError::ImageOpen {
        message: format!("{}: {e}", path.display()),
        source: e,
    })?;
    let meta = fs::metadata(&canonical).map_err(|e| EngineError::ImageOpen {
        message: format!("{}: {e}", canonical.display()),
        source: e,
    })?;
    if !meta.file_type().is_file() {
        return Err(EngineError::NotRegularFile.into());
    }
    if meta.len() == 0 {
        return Err(EngineError::EmptyImage.into());
    }
    if meta.len() != req.image_size {
        return Err(EngineError::ImageChanged {
            expected: req.image_size,
            actual: meta.len(),
        }
        .into());
    }
    Ok(canonical)
}

fn check_expected_hash(
    req: &JobRequest,
    image_path: &Path,
    cancel: &AtomicBool,
    emit: &mut dyn FnMut(JobEvent),
) -> Result<(), Failure> {
    let Some(expected_hex) = req.image_sha256.as_deref() else {
        return Ok(());
    };
    let expected = from_hex(expected_hex).ok_or_else(|| Failure::Message {
        message: "The image checksum recorded by the interface is malformed.".into(),
        hint: "Re-select the image so ONYX can inspect it again.".into(),
        code: "bad_request".into(),
    })?;
    let mut tracker = Tracker::start(Phase::Preparing, req.image_size);
    emit(JobEvent::Progress {
        progress: tracker.observe(0),
    });
    let digest = sha256_file(image_path, 4 * 1024 * 1024, cancel, &mut |done, _| {
        emit(JobEvent::Progress {
            progress: tracker.observe(done),
        });
    })?;
    if digest != expected {
        return Err(EngineError::ImageHashMismatch.into());
    }
    Ok(())
}

fn run_job_inner(
    req: &JobRequest,
    cancel: &AtomicBool,
    emit: &mut dyn FnMut(JobEvent),
) -> Result<(FlashReport, Device), Failure> {
    if req.version != PROTOCOL_VERSION {
        return Err(Failure::Message {
            message: "The job request uses an unsupported protocol version.".into(),
            hint: "Update ONYX so the interface and helper match.".into(),
            code: "bad_request".into(),
        });
    }
    if req.target.platform == PlatformKind::Simulation && !req.simulation {
        return Err(Failure::Safety(SafetyError::InvalidDevicePath {
            path: "simulation target without simulation flag".into(),
        }));
    }
    if req.target.platform != PlatformKind::Simulation && req.simulation {
        return Err(Failure::Safety(SafetyError::InvalidDevicePath {
            path: "simulation flag with a real device".into(),
        }));
    }

    // 1. Independent safety validation of the target and capacity.
    check_target(&req.target, req.image_size)?;

    // 2. Validate the image file: canonical regular file with expected size.
    let image_path = open_image_checked(req)?;

    // 3. Re-hash the image if the UI provided a checksum. This closes the gap
    //    between selecting an image and authorizing the write.
    check_expected_hash(req, &image_path, cancel, emit)?;

    let options = &req.options;
    let control_dir = PathBuf::from(&req.control_dir);

    if req.simulation {
        // Simulation: write to a regular sparse file in the private control dir.
        let sim_path = control_dir.join(SIM_TARGET_FILE);
        let capacity = req.target.size_bytes.max(req.image_size);
        let mut target = FileTarget::create(&sim_path, capacity).map_err(|e| Failure::Message {
            message: format!("Could not create the simulation target: {e}"),
            hint: "Check that the temporary directory is writable and has free space.".into(),
            code: "simulation_create_failed".into(),
        })?;
        emit(JobEvent::Message {
            text: "Formatting the simulation target: clearing existing partition tables and \
                   filesystem signatures."
                .into(),
        });
        format_target(&mut target, cancel, &mut |p| {
            emit(JobEvent::Progress { progress: p });
        })?;
        emit(JobEvent::Message {
            text: "Target formatted. Writing the image from byte zero.".into(),
        });
        let result = flash_image(&image_path, &mut target, options, cancel, &mut |p| {
            emit(JobEvent::Progress { progress: p });
        });
        let _ = fs::remove_file(&sim_path);
        let report = result?;
        if let (Some(expected), Some(actual)) =
            (req.image_sha256.as_deref(), report.source_sha256.as_deref())
        {
            if expected != actual {
                return Err(EngineError::ImageHashMismatch.into());
            }
        }
        return Ok((report, req.target.clone()));
    }

    // 4. Re-discover and re-validate the real target immediately before writing.
    let current = revalidate_device(&req.target, req.image_size)?;
    if current.id.key != req.target.id.key
        || current.id.path != req.target.id.path
        || current.size_bytes != req.target.size_bytes
        || current.is_system
    {
        return Err(Failure::Safety(SafetyError::DeviceChanged {
            detail: "the device no longer matches the confirmed target".into(),
        }));
    }

    // 5. Prepare: unmount mounted volumes and disable swap on the target.
    let prepared = platform::prepare_device(&current)?;
    if !prepared.unmounted.is_empty() || !prepared.swaps_disabled.is_empty() {
        let mut parts = Vec::new();
        if !prepared.unmounted.is_empty() {
            parts.push(format!("unmounted {}", prepared.unmounted.join(", ")));
        }
        if !prepared.swaps_disabled.is_empty() {
            parts.push(format!(
                "disabled swap on {}",
                prepared.swaps_disabled.join(", ")
            ));
        }
        emit(JobEvent::Message {
            text: format!("Prepared target: {}.", parts.join("; ")),
        });
    }

    // 6. Re-validate once more after unmounting, then open exclusively.
    let current = revalidate_device(&current, req.image_size)?;
    let mut target = platform::open_target(&current)?;

    emit(JobEvent::Message {
        text: format!("Opened {} exclusively for raw writing.", current.id.path),
    });

    // 7. Format first: clear existing partition tables and filesystem
    //    signatures so the target is treated as empty before the raw image is
    //    written. This is the pre-write format shown in the confirmation
    //    dialog; it is not a secure erase.
    emit(JobEvent::Message {
        text: "Formatting target: clearing existing partition tables and filesystem signatures."
            .into(),
    });
    format_target(target.as_mut(), cancel, &mut |p| {
        emit(JobEvent::Progress { progress: p });
    })?;
    emit(JobEvent::Message {
        text: "Target formatted. Writing the image from byte zero.".into(),
    });

    // 8. Flash and verify.
    let report = flash_image(&image_path, target.as_mut(), options, cancel, &mut |p| {
        emit(JobEvent::Progress { progress: p });
    })?;

    // 9. If the image changed between the hash check and writing, report it.
    if let (Some(expected), Some(actual)) =
        (req.image_sha256.as_deref(), report.source_sha256.as_deref())
    {
        if expected != actual {
            return Err(EngineError::ImageHashMismatch.into());
        }
    }

    Ok((report, current))
}

/// Execute a job, invoking `emit` with progress/result events. Returns `true`
/// if the job completed successfully (including being cancelled cleanly).
pub fn run_job(
    req: &JobRequest,
    emit: &mut dyn FnMut(JobEvent),
    cancel: &AtomicBool,
    privileged: bool,
) -> bool {
    emit(JobEvent::Started {
        privileged,
        simulated: req.simulation,
    });
    let result = run_job_inner(req, cancel, emit);
    match result {
        Ok((report, device)) => {
            emit(JobEvent::Complete { report, device });
            true
        }
        Err(failure) => {
            emit_failure(emit, failure);
            false
        }
    }
}

// ---------------------------------------------------------------------------
// Job monitor used by the UI
// ---------------------------------------------------------------------------

enum MonitorMode {
    InProcess {
        rx: Receiver<JobEvent>,
        join: Option<JoinHandle<()>>,
    },
    Helper {
        process: platform::HelperProcess,
        tail: StatusTail,
        log_path: PathBuf,
        cancel_path: PathBuf,
        cancel_deadline: Option<Instant>,
        terminated: bool,
        exited: bool,
    },
}

/// Read the tail of the helper diagnostic log for display when the privileged
/// helper exits without a terminal status event.
fn read_helper_diagnostics(path: &Path) -> Option<String> {
    let bytes = fs::read(path).ok()?;
    let text = String::from_utf8_lossy(&bytes);
    let lines: Vec<&str> = text
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .collect();
    let start = lines.len().saturating_sub(4);
    let tail = lines[start..].join(" | ");
    let cleaned: String = tail.chars().filter(|c| !c.is_control()).collect();
    let cleaned = cleaned.trim();
    if cleaned.is_empty() {
        None
    } else {
        Some(cleaned.chars().take(600).collect())
    }
}

/// Build the failure event emitted when the helper exits without writing a
/// terminal status event. Include captured helper diagnostics when available
/// so startup, validation and panic failures are not hidden behind a generic
/// exit code.
fn helper_exit_failure(code: i32, diagnostics: Option<&str>) -> JobEvent {
    match code {
        126 => JobEvent::Failed {
            message: "Authorization was cancelled or not granted.".into(),
            hint: "Approve the polkit authorization prompt to let ONYX access the device."
                .into(),
            code: "helper_exited".into(),
            bytes_written: None,
        },
        127 => JobEvent::Failed {
            message: "Not authorized to perform the raw device operation.".into(),
            hint: "An administrator must authorize ONYX. On Linux, ensure an authentication agent and pkexec are installed.".into(),
            code: "helper_exited".into(),
            bytes_written: None,
        },
        _ => {
            let details = diagnostics.map(str::trim).filter(|d| !d.is_empty());
            let message = match details {
                Some(details) => format!(
                    "The privileged ONYX helper exited before finishing (code {code}). Helper output: {details}"
                ),
                None => format!(
                    "The privileged ONYX helper exited before finishing (code {code})."
                ),
            };
            let hint = if details.is_some() {
                "The helper output explains what failed before the operation could run. Fix the issue and try again."
            } else {
                "Try again. If this persists, launch ONYX from a terminal so helper diagnostics can be collected."
            };
            JobEvent::Failed {
                message,
                hint: hint.into(),
                code: "helper_exited".into(),
                bytes_written: None,
            }
        }
    }
}

/// Handle returned to the UI when a job starts. `poll()` drains events without
/// blocking; `cancel()` requests cancellation cooperatively.
pub struct JobMonitor {
    mode: MonitorMode,
    control_dir: PathBuf,
    cancel: Arc<AtomicBool>,
    finished: bool,
    privileged: bool,
    saw_terminal: bool,
}

impl JobMonitor {
    pub fn start(job: NewJob) -> Result<Self, String> {
        let control_dir = create_control_dir()?;
        let request = JobRequest {
            version: PROTOCOL_VERSION,
            image_path: job.image_path,
            image_size: job.image_size,
            image_sha256: job.image_sha256,
            target: job.target,
            options: job.options,
            control_dir: control_dir.to_string_lossy().into_owned(),
            simulation: job.simulation,
        };
        let cancel = Arc::new(AtomicBool::new(false));
        let privileged = platform::is_privileged();

        if request.simulation || privileged {
            let (tx, rx) = mpsc::channel::<JobEvent>();
            let req = request.clone();
            let cancel_thread = cancel.clone();
            let thread_name = if request.simulation {
                "onyx-sim"
            } else {
                "onyx-flash"
            };
            let handle = std::thread::Builder::new()
                .name(thread_name.into())
                .spawn(move || {
                    let mut emit = |ev: JobEvent| {
                        let _ = tx.send(ev);
                    };
                    run_job(&req, &mut emit, &cancel_thread, privileged);
                });
            let handle = match handle {
                Ok(h) => h,
                Err(e) => {
                    let _ = fs::remove_dir_all(&control_dir);
                    return Err(format!("could not start the worker thread: {e}"));
                }
            };
            return Ok(Self {
                mode: MonitorMode::InProcess {
                    rx,
                    join: Some(handle),
                },
                control_dir,
                cancel,
                finished: false,
                privileged,
                saw_terminal: false,
            });
        }

        // Real device without root: launch the elevated helper.
        let request_path = control_dir.join(REQUEST_FILE);
        if let Err(e) = write_request_file(&request_path, &request) {
            let _ = fs::remove_dir_all(&control_dir);
            return Err(e);
        }
        let process = match platform::HelperProcess::launch(&request_path) {
            Ok(p) => p,
            Err(e) => {
                let _ = fs::remove_dir_all(&control_dir);
                return Err(format!("Could not start the authorized helper: {e}"));
            }
        };
        let status_path = control_dir.join(STATUS_FILE);
        let log_path = control_dir.join(HELPER_LOG_FILE);
        let cancel_path = control_dir.join(CANCEL_FILE);
        Ok(Self {
            mode: MonitorMode::Helper {
                process,
                tail: StatusTail::new(status_path),
                log_path,
                cancel_path,
                cancel_deadline: None,
                terminated: false,
                exited: false,
            },
            control_dir,
            cancel,
            finished: false,
            privileged: true,
            saw_terminal: false,
        })
    }

    pub fn privileged(&self) -> bool {
        self.privileged
    }

    pub fn is_finished(&self) -> bool {
        self.finished
    }

    /// Drain all events currently available.
    pub fn poll(&mut self) -> Vec<JobEvent> {
        let mut out = Vec::new();
        if self.finished {
            return out;
        }
        let mut finished = self.finished;
        let mut saw_terminal = self.saw_terminal;
        match &mut self.mode {
            MonitorMode::InProcess { rx, join } => loop {
                match rx.try_recv() {
                    Ok(ev) => {
                        if ev.is_terminal() {
                            saw_terminal = true;
                            finished = true;
                        }
                        out.push(ev);
                    }
                    Err(TryRecvError::Empty) => break,
                    Err(TryRecvError::Disconnected) => {
                        if !saw_terminal {
                            finished = true;
                            saw_terminal = true;
                            out.push(JobEvent::Failed {
                                message: "The flashing worker stopped unexpectedly.".into(),
                                hint: "Try again. If the problem persists, check the ONYX log."
                                    .into(),
                                code: "worker_stopped".into(),
                                bytes_written: None,
                            });
                        }
                        if let Some(join) = join.take() {
                            let _ = join.join();
                        }
                        break;
                    }
                }
            },
            MonitorMode::Helper {
                process,
                tail,
                log_path,
                cancel_deadline,
                terminated,
                exited,
                cancel_path: _,
            } => {
                for ev in tail.poll() {
                    if ev.is_terminal() {
                        saw_terminal = true;
                        finished = true;
                    }
                    out.push(ev);
                }

                if !finished {
                    // If cancellation has been pending for too long, terminate
                    // the helper. It normally exits cooperatively well before
                    // this deadline after seeing the cancel file or SIGTERM.
                    if self.cancel.load(Ordering::Relaxed) && !*terminated {
                        if let Some(deadline) = cancel_deadline {
                            if Instant::now() >= *deadline {
                                process.terminate();
                                *terminated = true;
                            }
                        }
                    }
                    if !*exited {
                        match process.try_wait() {
                            Ok(Some(_exit)) => *exited = true,
                            Ok(None) => {}
                            Err(_) => *exited = true,
                        }
                    }
                    if *exited {
                        // One final drain after the helper has exited.
                        for ev in tail.poll() {
                            if ev.is_terminal() {
                                saw_terminal = true;
                                finished = true;
                            }
                            out.push(ev);
                        }
                        if !finished {
                            // The helper is gone without a terminal event.
                            saw_terminal = true;
                            finished = true;
                            if self.cancel.load(Ordering::Relaxed) || *terminated {
                                out.push(JobEvent::Cancelled {
                                    message: "The operation was cancelled by the user.".into(),
                                    hint: "The target may contain a partial image. Run the write again to complete it.".into(),
                                    code: "cancelled".into(),
                                    bytes_written: None,
                                });
                            } else {
                                let code = process.exit_code().unwrap_or(-1);
                                let diagnostics = read_helper_diagnostics(log_path);
                                out.push(helper_exit_failure(code, diagnostics.as_deref()));
                            }
                        }
                    }
                }
            }
        }
        self.finished = finished;
        self.saw_terminal = saw_terminal;
        out
    }

    /// Request cooperative cancellation.
    pub fn cancel(&mut self) {
        if self.finished {
            return;
        }
        if self.cancel.swap(true, Ordering::Relaxed) {
            return;
        }
        if let MonitorMode::Helper {
            cancel_path,
            cancel_deadline,
            ..
        } = &mut self.mode
        {
            let _ = fs::write(&cancel_path, b"cancel\n");
            *cancel_deadline = Some(Instant::now() + Duration::from_secs(4));
        }
    }
}

impl Drop for JobMonitor {
    fn drop(&mut self) {
        if !self.finished {
            self.cancel();
        }
        let mut safe_to_remove = true;
        match &mut self.mode {
            MonitorMode::InProcess { join, .. } => {
                if let Some(j) = join.take() {
                    let _ = j.join();
                }
            }
            MonitorMode::Helper {
                process, exited, ..
            } => {
                if !*exited {
                    // If the job already emitted a terminal event the helper is
                    // on its way out. If the monitor is dropped mid-job (e.g. the
                    // window closed), give cooperative cancellation a moment
                    // before terminating and reaping the child.
                    let wait_for = if self.finished {
                        Duration::from_millis(500)
                    } else {
                        Duration::from_millis(1500)
                    };
                    let deadline = Instant::now() + wait_for;
                    loop {
                        match process.try_wait() {
                            Ok(Some(_)) | Err(_) => {
                                *exited = true;
                                break;
                            }
                            Ok(None) => {
                                if Instant::now() >= deadline {
                                    process.terminate();
                                    let reap_deadline = Instant::now() + Duration::from_millis(400);
                                    while Instant::now() < reap_deadline {
                                        match process.try_wait() {
                                            Ok(Some(_)) | Err(_) => {
                                                *exited = true;
                                                break;
                                            }
                                            Ok(None) => {
                                                thread::sleep(Duration::from_millis(10));
                                            }
                                        }
                                    }
                                    break;
                                }
                                thread::sleep(Duration::from_millis(10));
                            }
                        }
                    }
                }
                safe_to_remove = *exited;
            }
        }
        if safe_to_remove {
            let _ = fs::remove_dir_all(&self.control_dir);
        }
    }
}

/// Helper-side check used by `src/helper.rs` to re-validate the control
/// directory and request file ownership before creating the status file.
pub fn validate_control_dir(dir: &Path, expected_uid: Option<u32>) -> Result<(), String> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let meta = fs::symlink_metadata(dir)
            .map_err(|e| format!("control directory is unavailable: {e}"))?;
        if !meta.file_type().is_dir() {
            return Err("control directory is not a directory".into());
        }
        if let Some(uid) = expected_uid {
            if meta.uid() != uid {
                return Err("control directory is owned by a different user".into());
            }
        }
        if meta.mode() & 0o077 != 0 {
            return Err("control directory is accessible by other users".into());
        }
        Ok(())
    }
    #[cfg(not(unix))]
    {
        let _ = expected_uid;
        let meta = fs::symlink_metadata(dir)
            .map_err(|e| format!("control directory is unavailable: {e}"))?;
        if !meta.file_type().is_dir() {
            return Err("control directory is not a directory".into());
        }
        Ok(())
    }
}

/// Build a deterministic filename for a request log (diagnostics only).
pub fn request_debug_path(control_dir: &Path) -> PathBuf {
    control_dir.join("request.json")
}

/// Helper function for tests: synchronous in-process execution.
pub fn run_job_blocking(req: &JobRequest, cancel: &AtomicBool) -> Vec<JobEvent> {
    let mut events = Vec::new();
    let mut emit = |ev: JobEvent| events.push(ev);
    run_job(req, &mut emit, cancel, false);
    events
}

/// Use the same event channel type in tests.
pub fn in_process_channel() -> (mpsc::Sender<JobEvent>, Receiver<JobEvent>) {
    mpsc::channel()
}

/// Convert a digest to hex (re-export convenience for the helper UI).
pub fn digest_hex(digest: &[u8; 32]) -> String {
    to_hex(digest)
}

/// Validate a job request without executing it. Used by the helper before it
/// opens any device.
pub fn validate_request_metadata(req: &JobRequest) -> EngineResult<()> {
    if req.version != PROTOCOL_VERSION {
        return Err(EngineError::Other {
            message: "unsupported protocol version".into(),
        });
    }
    if req.image_sha256.is_some() && from_hex(req.image_sha256.as_deref().unwrap_or("")).is_none() {
        return Err(EngineError::Other {
            message: "malformed image checksum".into(),
        });
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::verify::VerifyMode;
    use crate::platform::mock;
    use tempfile::tempdir;

    fn sim_job(dir: &Path, image_bytes: usize) -> JobRequest {
        let img = dir.join("test.img");
        let data: Vec<u8> = (0..image_bytes).map(|i| (i % 251) as u8).collect();
        fs::write(&img, &data).unwrap();
        let hash = to_hex(&crate::engine::checksum::sha256_bytes(&data));
        let control = dir.join("control");
        fs::create_dir_all(&control).unwrap();
        JobRequest {
            version: PROTOCOL_VERSION,
            image_path: img.to_string_lossy().into_owned(),
            image_size: data.len() as u64,
            image_sha256: Some(hash),
            target: mock::simulation_device(32_000_000_000),
            options: FlashOptions {
                buffer_size: 4096,
                verify: VerifyMode::ByteForByte,
                compute_sha256: true,
            },
            control_dir: control.to_string_lossy().into_owned(),
            simulation: true,
        }
    }

    #[test]
    fn simulation_job_completes_with_verified_report() {
        let dir = tempdir().unwrap();
        let req = sim_job(dir.path(), 50_000);
        let cancel = AtomicBool::new(false);
        let events = run_job_blocking(&req, &cancel);
        assert!(matches!(
            events.first(),
            Some(JobEvent::Started {
                simulated: true,
                ..
            })
        ));
        let complete = events
            .iter()
            .find_map(|e| match e {
                JobEvent::Complete { report, device } => Some((report, device)),
                _ => None,
            })
            .expect("job should complete");
        assert_eq!(complete.0.bytes_written, 50_000);
        assert!(complete.0.verification.as_ref().unwrap().hashes_match());
        assert_eq!(complete.1.platform, PlatformKind::Simulation);
        assert!(!Path::new(&req.control_dir).join(SIM_TARGET_FILE).exists());
        assert!(!events.iter().any(|e| matches!(e, JobEvent::Failed { .. })));
        let messages: Vec<&str> = events
            .iter()
            .filter_map(|e| match e {
                JobEvent::Message { text } => Some(text.as_str()),
                _ => None,
            })
            .collect();
        assert!(
            messages
                .iter()
                .any(|m| m.contains("Formatting the simulation target")),
            "job must format the target before writing: {messages:?}"
        );
        assert!(
            messages.iter().any(|m| m.contains("Target formatted")),
            "format completion must be reported: {messages:?}"
        );
    }

    #[test]
    fn simulation_job_detects_corrupted_expected_hash() {
        let dir = tempdir().unwrap();
        let mut req = sim_job(dir.path(), 10_000);
        req.image_sha256 = Some("0".repeat(64));
        let events = run_job_blocking(&req, &AtomicBool::new(false));
        assert!(events.iter().any(|e| matches!(
            e,
            JobEvent::Failed { code, .. } if code == "image_hash_mismatch"
        )));
        assert!(
            !events
                .iter()
                .any(|e| matches!(e, JobEvent::Complete { .. }))
        );
    }

    #[test]
    fn simulation_job_rejects_system_disk_target() {
        let dir = tempdir().unwrap();
        let mut req = sim_job(dir.path(), 4096);
        let devs = mock::mock_devices();
        req.target = devs.iter().find(|d| d.is_system).unwrap().clone();
        req.simulation = false;
        let events = run_job_blocking(&req, &AtomicBool::new(false));
        assert!(events.iter().any(|e| matches!(
            e,
            JobEvent::Failed { code, .. } if code == "safety_denied"
        )));
    }

    #[test]
    fn simulation_flag_cannot_be_used_with_a_real_device() {
        let dir = tempdir().unwrap();
        let mut req = sim_job(dir.path(), 4096);
        req.target = mock::mock_devices()
            .into_iter()
            .find(|d| d.removable && d.name.contains("32"))
            .unwrap();
        req.simulation = true;
        let events = run_job_blocking(&req, &AtomicBool::new(false));
        assert!(events.iter().any(|e| matches!(e, JobEvent::Failed { .. })));
        assert!(
            !events
                .iter()
                .any(|e| matches!(e, JobEvent::Complete { .. }))
        );
    }

    #[test]
    fn simulation_job_rejects_image_size_mismatch() {
        let dir = tempdir().unwrap();
        let mut req = sim_job(dir.path(), 4096);
        req.image_size += 1;
        let events = run_job_blocking(&req, &AtomicBool::new(false));
        assert!(events.iter().any(|e| matches!(
            e,
            JobEvent::Failed { code, .. } if code == "image_changed"
        )));
    }

    #[test]
    fn simulation_job_respects_pre_cancellation() {
        let dir = tempdir().unwrap();
        let req = sim_job(dir.path(), 100_000);
        let cancel = AtomicBool::new(true);
        let events = run_job_blocking(&req, &cancel);
        assert!(
            events
                .iter()
                .any(|e| matches!(e, JobEvent::Cancelled { .. }))
        );
        assert!(
            !events
                .iter()
                .any(|e| matches!(e, JobEvent::Complete { .. }))
        );
    }

    #[test]
    fn status_writer_and_tail_roundtrip_events() {
        let dir = tempdir().unwrap();
        let path = dir.path().join(STATUS_FILE);
        let mut writer = StatusWriter::create(&path, None).unwrap();
        let evs = vec![
            JobEvent::Started {
                privileged: true,
                simulated: false,
            },
            JobEvent::Progress {
                progress: Progress {
                    phase: Phase::Writing,
                    bytes_done: 10,
                    total: 100,
                    speed_bps: 5.0,
                    average_bps: 5.0,
                    eta_secs: Some(18.0),
                    elapsed_secs: 2.0,
                },
            },
            JobEvent::Message {
                text: "hello".into(),
            },
        ];
        for ev in &evs {
            writer.emit(ev);
        }
        // Simulate a partially-written trailing line to prove the tail waits.
        let partial = br#"{"event":"message","text":"par"#;
        writer.file.write_all(partial).unwrap();
        writer.file.flush().unwrap();

        let mut tail = StatusTail::new(path.clone());
        let got = tail.poll();
        assert_eq!(got.len(), 3);
        match &got[1] {
            JobEvent::Progress { progress } => assert_eq!(progress.bytes_done, 10),
            other => panic!("unexpected {other:?}"),
        }
        // Complete the line later.
        let mut f = OpenOptions::new().append(true).open(&path).unwrap();
        f.write_all(b"tial\"}\n").unwrap();
        let got = tail.poll();
        assert_eq!(got.len(), 1);
        assert!(matches!(&got[0], JobEvent::Message { text } if text == "partial"));
    }

    #[test]
    fn status_writer_and_tail_roundtrip_terminal_events() {
        use crate::engine::verify::VerificationReport;

        let dir = tempdir().unwrap();
        let path = dir.path().join(STATUS_FILE);
        let mut writer = StatusWriter::create(&path, None).unwrap();
        let device = mock::simulation_device(1_000_000_000);
        let hash = "ab".repeat(32);
        let report = FlashReport {
            bytes_written: 4096,
            elapsed_secs: 0.25,
            average_bps: 16_384.0,
            source_sha256: Some(hash.clone()),
            verification: Some(VerificationReport {
                mode: VerifyMode::ByteForByte,
                source_sha256: hash.clone(),
                target_sha256: hash.clone(),
                bytes_verified: 4096,
                elapsed_secs: 0.1,
                average_bps: 40_960.0,
            }),
        };
        writer.emit(&JobEvent::Complete {
            report,
            device: device.clone(),
        });
        writer.emit(&JobEvent::Cancelled {
            message: "cancelled".into(),
            hint: "partial image".into(),
            code: "cancelled".into(),
            bytes_written: Some(2048),
        });
        writer.emit(&JobEvent::Failed {
            message: "failed".into(),
            hint: "retry".into(),
            code: "format_failed".into(),
            bytes_written: Some(512),
        });
        // A corrupt line must be skipped without losing following events.
        writer.file.write_all(b"not valid json\n").unwrap();
        writer.file.flush().unwrap();

        let mut tail = StatusTail::new(path);
        let got = tail.poll();
        assert_eq!(got.len(), 3);
        match &got[0] {
            JobEvent::Complete {
                report,
                device: got_device,
            } => {
                assert_eq!(report.bytes_written, 4096);
                assert_eq!(report.source_sha256.as_deref(), Some(hash.as_str()));
                assert_eq!(
                    report.verification.as_ref().unwrap().mode,
                    VerifyMode::ByteForByte
                );
                assert_eq!(got_device.id.key, device.id.key);
                assert_eq!(got_device.size_bytes, device.size_bytes);
            }
            other => panic!("unexpected {other:?}"),
        }
        assert!(matches!(
            &got[1],
            JobEvent::Cancelled {
                bytes_written: Some(2048),
                code,
                ..
            } if code == "cancelled"
        ));
        assert!(matches!(
            &got[2],
            JobEvent::Failed {
                bytes_written: Some(512),
                code,
                ..
            } if code == "format_failed"
        ));
    }

    #[test]
    fn status_writer_refuses_preexisting_file() {
        let dir = tempdir().unwrap();
        let path = dir.path().join(STATUS_FILE);
        fs::write(&path, b"keep").unwrap();
        let err = match StatusWriter::create(&path, None) {
            Ok(_) => panic!("existing status file must not be reused"),
            Err(e) => e,
        };
        assert_eq!(err.kind(), io::ErrorKind::AlreadyExists);
        assert_eq!(fs::read(&path).unwrap(), b"keep");
    }

    #[test]
    fn helper_exit_failure_includes_captured_diagnostics() {
        match helper_exit_failure(
            2,
            Some("onyx helper: cannot create status file: Permission denied"),
        ) {
            JobEvent::Failed {
                message,
                hint,
                code,
                bytes_written,
            } => {
                assert!(message.contains("code 2"));
                assert!(message.contains("cannot create status file"));
                assert!(hint.contains("helper output"));
                assert_eq!(code, "helper_exited");
                assert!(bytes_written.is_none());
            }
            other => panic!("unexpected {other:?}"),
        }

        match helper_exit_failure(126, None) {
            JobEvent::Failed { message, code, .. } => {
                assert!(message.contains("Authorization was cancelled"));
                assert_eq!(code, "helper_exited");
            }
            other => panic!("unexpected {other:?}"),
        }
    }

    #[test]
    fn helper_diagnostics_reads_the_tail_only() {
        let dir = tempdir().unwrap();
        let path = dir.path().join(HELPER_LOG_FILE);
        fs::write(
            &path,
            "line one\nline two\nline three\nline four\nline five\n",
        )
        .unwrap();
        assert_eq!(
            read_helper_diagnostics(&path).as_deref(),
            Some("line two | line three | line four | line five")
        );
        fs::write(&path, "  \n\n").unwrap();
        assert_eq!(read_helper_diagnostics(&path), None);
    }

    #[test]
    fn in_process_monitor_runs_simulation_to_completion() {
        let dir = tempdir().unwrap();
        let img = dir.path().join("img.raw");
        std::fs::write(&img, vec![3u8; 40_000]).unwrap();
        let job = NewJob {
            image_path: img.to_string_lossy().into_owned(),
            image_size: 40_000,
            image_sha256: None,
            target: mock::simulation_device(1_000_000_000),
            options: FlashOptions {
                buffer_size: 4096,
                verify: VerifyMode::ByteForByte,
                compute_sha256: true,
            },
            simulation: true,
        };
        let mut mon = JobMonitor::start(job).unwrap();
        let deadline = Instant::now() + Duration::from_secs(10);
        let mut done = false;
        let mut events = Vec::new();
        while Instant::now() < deadline && !done {
            for ev in mon.poll() {
                if ev.is_terminal() {
                    done = true;
                }
                events.push(ev);
            }
            if !done {
                std::thread::sleep(Duration::from_millis(2));
            }
        }
        assert!(done, "monitor did not finish in time");
        assert!(mon.is_finished());
        assert!(
            events
                .iter()
                .any(|e| matches!(e, JobEvent::Complete { .. }))
        );
        assert!(!events.iter().any(|e| matches!(e, JobEvent::Failed { .. })));
    }
}
