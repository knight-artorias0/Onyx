//! Application controller for the ONYX desktop interface.
//!
//! [`OnyxApp`] owns all UI state and orchestrates background work (image
//! inspection/hashing, device discovery, flashing through [`JobMonitor`],
//! buffer benchmarks). The UI modules under `crate::ui` render state and call
//! the action methods defined here.

pub mod state;

use crate::config::Settings;
use crate::engine::bench::benchmark_buffer;
use crate::engine::checksum::{sha256_file, to_hex};
use crate::engine::image::inspect_image;
use crate::engine::progress::Phase;
use crate::engine::runner::{JobEvent, JobMonitor, NewJob};
use crate::engine::verify::VerifyMode;
use crate::platform::types::{SafetyError, revalidate};
use crate::platform::{self, Device, Discovery, PlatformKind, mock};
use crate::ui;
use eframe::CreationContext;
use state::*;
use std::fs;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{self, TryRecvError};
use std::thread;
use std::time::{Duration, Instant};

pub struct OnyxApp {
    pub state: AppState,
}

impl OnyxApp {
    pub fn new(cc: &CreationContext<'_>) -> Self {
        ui::theme::install(&cc.egui_ctx);
        let settings = Settings::load();
        Self {
            state: AppState::new(settings),
        }
    }

    pub fn notice_info(&mut self, text: impl Into<String>) {
        self.state.notice = Some(Notice::info(text));
    }

    pub fn notice_error(&mut self, text: impl Into<String>) {
        self.state.notice = Some(Notice::error(text));
    }

    // ------------------------------------------------------------------
    // Background work: image hashing
    // ------------------------------------------------------------------

    pub fn start_hash_if_needed(&mut self) {
        if !self.state.settings.hash_before_flash {
            return;
        }
        let Some(sel) = self.state.image.selected.as_ref() else {
            return;
        };
        if sel.sha256.is_some() || sel.hash.is_some() || sel.hash_error.is_some() {
            return;
        }
        let path = sel.info.path.clone();
        let total = sel.info.size;
        let done = Arc::new(AtomicU64::new(0));
        let cancel = Arc::new(AtomicBool::new(false));
        let (tx, rx) = mpsc::channel();
        let done_thread = done.clone();
        let cancel_thread = cancel.clone();
        let spawned = thread::Builder::new()
            .name("onyx-hash".into())
            .spawn(move || {
                let result = sha256_file(&path, 4 * 1024 * 1024, &cancel_thread, &mut |d, _| {
                    done_thread.store(d, Ordering::Relaxed);
                })
                .map(|digest| to_hex(&digest))
                .map_err(|e| format!("{}\n{}", e, e.recovery_hint()));
                let _ = tx.send(result);
            });
        match spawned {
            Ok(_) => {
                if let Some(sel) = self.state.image.selected.as_mut() {
                    sel.hash_error = None;
                    sel.hash = Some(HashTask {
                        done,
                        total,
                        cancel,
                        rx,
                    });
                }
            }
            Err(e) => {
                if let Some(sel) = self.state.image.selected.as_mut() {
                    sel.hash_error = Some(format!("Could not start the checksum worker: {e}"));
                }
            }
        }
    }

    /// Cancel any running checksum task (used when the image changes or the
    /// pre-flash checksum setting is turned off).
    fn cancel_hash_task(&mut self) {
        if let Some(sel) = self.state.image.selected.as_mut() {
            if let Some(task) = sel.hash.take() {
                task.cancel.store(true, Ordering::Relaxed);
            }
        }
    }

    // ------------------------------------------------------------------
    // Image selection
    // ------------------------------------------------------------------

    /// Inspect an image path in the foreground (header read only) and start
    /// background hashing when configured.
    pub fn load_image(&mut self, path: PathBuf) {
        if self.state.job_active() {
            return;
        }
        self.cancel_hash_task();
        match inspect_image(&path) {
            Ok(info) => {
                self.state.image.error = None;
                self.state.image.selected = Some(ImageSelection {
                    info,
                    sha256: None,
                    hash: None,
                    hash_error: None,
                });
                self.state.screen = Screen::Image;
                self.start_hash_if_needed();
            }
            Err(e) => {
                self.state.image.selected = None;
                self.state.image.error = Some(format!("{}\n{}", e, e.recovery_hint()));
                self.state.screen = Screen::Image;
            }
        }
    }

    /// Open the native file picker on a background thread.
    pub fn begin_pick_image(&mut self) {
        if self.state.image.picker_open || self.state.image.picker_rx.is_some() {
            return;
        }
        let (tx, rx) = mpsc::channel();
        let spawned = thread::Builder::new()
            .name("onyx-picker".into())
            .spawn(move || {
                let picked = rfd::FileDialog::new()
                    .set_title("Choose a disk image")
                    .add_filter("Disk images", &["iso", "img", "raw", "ima", "bin"])
                    .add_filter("All files", &["*"])
                    .pick_file();
                let _ = tx.send(picked);
            });
        match spawned {
            Ok(_) => {
                self.state.image.picker_rx = Some(rx);
                self.state.image.picker_open = true;
            }
            Err(e) => {
                self.state.image.picker_open = false;
                self.notice_error(format!("Could not open the file picker: {e}"));
            }
        }
    }

    pub fn clear_image(&mut self) {
        if self.state.job_active() {
            return;
        }
        self.cancel_hash_task();
        self.state.image.selected = None;
        self.state.image.error = None;
    }

    // ------------------------------------------------------------------
    // Device discovery
    // ------------------------------------------------------------------

    fn merge_discovery(&self, mut discovery: Discovery) -> Discovery {
        if self.state.settings.simulation_enabled {
            let sim = mock::simulation_device(mock::SIMULATION_CAPACITY);
            if !discovery.devices.iter().any(|d| d.id.key == sim.id.key) {
                discovery.devices.push(sim);
            }
        }
        if self.state.devices.demo_devices {
            for d in mock::mock_devices() {
                if !discovery.devices.iter().any(|x| x.id.key == d.id.key) {
                    discovery.devices.push(d);
                }
            }
            if !discovery
                .warnings
                .iter()
                .any(|w| w.contains("ONYX_DEMO_DEVICES"))
            {
                discovery.warnings.push(
                    "ONYX_DEMO_DEVICES is set: mock devices are shown for interface \
                     development and cannot be flashed."
                        .to_string(),
                );
            }
        }
        discovery
    }

    pub fn start_scan(&mut self) {
        if self.state.devices.scan_rx.is_some() {
            return;
        }
        let (tx, rx) = mpsc::channel();
        let spawned = thread::Builder::new()
            .name("onyx-discover".into())
            .spawn(move || {
                let out = platform::discover().map_err(|e| e.to_string());
                let _ = tx.send(out);
            });
        match spawned {
            Ok(_) => {
                self.state.devices.scan_rx = Some(rx);
                self.state.devices.scanning = true;
            }
            Err(e) => {
                self.state.devices.last_error =
                    Some(format!("Could not start the device scan: {e}"));
            }
        }
    }

    /// Perform a fresh discovery synchronously and update the shared list.
    fn scan_sync(&mut self) -> Result<Vec<Device>, String> {
        let raw = platform::discover().map_err(|e| e.to_string())?;
        let merged = self.merge_discovery(raw);
        let devices = merged.devices.clone();
        self.state.devices.discovery = merged;
        self.state.devices.last_scan = Some(Instant::now());
        self.state.devices.last_error = None;
        Ok(devices)
    }

    fn handle_scan_result(&mut self, result: Result<Discovery, String>) {
        self.state.devices.scan_rx = None;
        self.state.devices.scanning = false;
        self.state.devices.last_scan = Some(Instant::now());
        match result {
            Ok(raw) => {
                let merged = self.merge_discovery(raw);
                self.state.devices.discovery = merged;
                self.state.devices.last_error = None;
                if let Some(key) = self.state.devices.selected_key.clone() {
                    let still_there = self
                        .state
                        .devices
                        .discovery
                        .devices
                        .iter()
                        .any(|d| d.id.key == key);
                    if !still_there {
                        self.state.devices.selected_key = None;
                        self.notice_info("The selected device is no longer connected.");
                    }
                }
            }
            Err(e) => {
                self.state.devices.last_error = Some(e);
            }
        }
    }

    pub fn select_device(&mut self, key: Option<String>) {
        self.state.devices.selected_key = key;
    }

    /// Open the destructive confirmation dialog after re-validating the chosen
    /// target against a fresh device scan.
    pub fn request_confirmation(&mut self, device: Device) {
        let Some(image_size) = self.state.image.selected.as_ref().map(|s| s.info.size) else {
            self.notice_error("Choose a source image before selecting a target.");
            self.state.screen = Screen::Image;
            return;
        };
        if device.platform == PlatformKind::Simulation && !self.state.settings.simulation_enabled {
            self.notice_error(SafetyError::SimulationDisabled.to_string());
            return;
        }
        let fresh = match self.scan_sync() {
            Ok(d) => d,
            Err(e) => {
                self.notice_error(format!("Could not verify the device list: {e}"));
                return;
            }
        };
        match revalidate(&device, &fresh, image_size) {
            Ok(current) => {
                self.state.confirm = Some(ConfirmState {
                    device: current,
                    verify: self.state.settings.verify_mode,
                    typed: String::new(),
                    acknowledged: false,
                    error: None,
                    focus_pending: true,
                });
            }
            Err(e) => {
                if matches!(
                    e,
                    SafetyError::NotConnected | SafetyError::DeviceChanged { .. }
                ) {
                    self.state.devices.selected_key = None;
                }
                self.notice_error(e.to_string());
            }
        }
    }

    // ------------------------------------------------------------------
    // Job control
    // ------------------------------------------------------------------

    /// Start flashing the selected image to `device`. Returns an error string
    /// suitable for display in the confirmation dialog.
    pub fn start_flash(&mut self, device: Device) -> Result<(), String> {
        self.start_flash_with_verify(device, None)
    }

    /// Start flashing, optionally overriding the verification mode chosen in
    /// the confirmation dialog for this job only.
    pub fn start_flash_with_verify(
        &mut self,
        device: Device,
        verify: Option<VerifyMode>,
    ) -> Result<(), String> {
        let Some(sel) = self.state.image.selected.as_ref() else {
            return Err("Choose a source image first.".to_string());
        };
        if self.state.job_active() {
            return Err("A flash operation is already running.".to_string());
        }
        if self.state.settings.hash_before_flash {
            if let Some(err) = sel.hash_error.as_ref() {
                return Err(format!(
                    "The image checksum failed, so ONYX will not write it: {err}"
                ));
            }
            if sel.sha256.is_none() {
                return Err(
                    "ONYX is still computing the image checksum. Wait for it to finish, \
                     or turn off pre-flash checksums in Settings."
                        .to_string(),
                );
            }
        }
        let image_name = sel.info.name.clone();
        let image_size = sel.info.size;
        let image_path = sel.info.path.to_string_lossy().into_owned();
        let image_sha256 = if self.state.settings.hash_before_flash {
            sel.sha256.clone()
        } else {
            None
        };
        let mut options = self.state.settings.flash_options();
        if let Some(mode) = verify {
            options.verify = mode;
        }
        let simulation = device.platform == PlatformKind::Simulation;
        let job = NewJob {
            image_path,
            image_size,
            image_sha256,
            target: device.clone(),
            options,
            simulation,
        };
        let monitor = JobMonitor::start(job)?;
        let privileged = monitor.privileged();
        self.state.notice = None;
        self.state.confirm = None;
        self.state.job = Some(JobUi {
            monitor: Some(monitor),
            progress: None,
            messages: Vec::new(),
            started: Instant::now(),
            privileged,
            simulated: simulation,
            cancelling: false,
            outcome: None,
            target: device,
            image_name,
            image_size,
            started_instant: Instant::now(),
        });
        self.state.screen = Screen::Flashing;
        Ok(())
    }

    pub fn cancel_job(&mut self) {
        if let Some(job) = self.state.job.as_mut() {
            if job.cancelling || job.outcome.is_some() {
                return;
            }
            job.cancelling = true;
            if let Some(monitor) = job.monitor.as_mut() {
                monitor.cancel();
            }
        }
    }

    fn handle_job_event(&mut self, event: JobEvent) {
        match event {
            JobEvent::Started {
                privileged,
                simulated,
            } => {
                if let Some(job) = self.state.job.as_mut() {
                    job.privileged = privileged;
                    job.simulated = simulated;
                }
            }
            JobEvent::Progress { progress } => {
                let phase = progress.phase;
                if let Some(job) = self.state.job.as_mut() {
                    job.progress = Some(progress);
                }
                if phase == Phase::Verifying && self.state.screen == Screen::Flashing {
                    self.state.screen = Screen::Verification;
                }
            }
            JobEvent::Message { text } => {
                if let Some(job) = self.state.job.as_mut() {
                    job.messages.push(text);
                    if job.messages.len() > 8 {
                        job.messages.remove(0);
                    }
                }
            }
            JobEvent::Complete { report, device } => {
                if let Some(job) = self.state.job.as_mut() {
                    job.target = device;
                    job.outcome = Some(JobOutcome::Complete { report });
                    job.cancelling = false;
                }
                self.state.screen = Screen::Completion;
            }
            JobEvent::Cancelled {
                message,
                hint,
                code,
                bytes_written,
            } => {
                if let Some(job) = self.state.job.as_mut() {
                    job.outcome = Some(JobOutcome::Cancelled {
                        message,
                        hint,
                        code,
                        bytes_written,
                    });
                    job.cancelling = false;
                }
                self.state.screen = Screen::Completion;
            }
            JobEvent::Failed {
                message,
                hint,
                code,
                bytes_written,
            } => {
                if let Some(job) = self.state.job.as_mut() {
                    job.outcome = Some(JobOutcome::Failed {
                        message,
                        hint,
                        code,
                        bytes_written,
                    });
                    job.cancelling = false;
                }
                self.state.screen = Screen::Completion;
            }
        }
    }

    fn poll_job(&mut self) {
        let events = match self.state.job.as_mut().and_then(|j| j.monitor.as_mut()) {
            Some(monitor) => monitor.poll(),
            None => Vec::new(),
        };
        for event in events {
            self.handle_job_event(event);
        }
        let finished = self
            .state
            .job
            .as_ref()
            .map(|j| j.outcome.is_some())
            .unwrap_or(false);
        if finished {
            if let Some(job) = self.state.job.as_mut() {
                if let Some(monitor) = job.monitor.take() {
                    drop(monitor);
                }
            }
        }
    }

    // ------------------------------------------------------------------
    // Benchmark
    // ------------------------------------------------------------------

    pub fn start_benchmark(&mut self) {
        if self.state.bench.rx.is_some() {
            return;
        }
        let buffer_size = self.state.settings.buffer_size;
        let cancel = Arc::new(AtomicBool::new(false));
        let cancel_thread = cancel.clone();
        let (tx, rx) = mpsc::channel();
        let spawned = thread::Builder::new()
            .name("onyx-bench".into())
            .spawn(move || {
                let dir = std::env::temp_dir();
                let result = benchmark_buffer(&dir, buffer_size, 32 * 1024 * 1024, &cancel_thread)
                    .map_err(|e| format!("{}\n{}", e, e.recovery_hint()));
                let _ = tx.send(result);
            });
        match spawned {
            Ok(_) => {
                self.state.bench.rx = Some(rx);
                self.state.bench.cancel = Some(cancel);
                self.state.bench.started = Some(Instant::now());
                self.state.bench.result = None;
                self.state.bench.error = None;
            }
            Err(e) => {
                self.state.bench.error = Some(format!("Could not start the benchmark: {e}"));
            }
        }
    }

    fn poll_bench(&mut self) {
        let polled = self.state.bench.rx.as_ref().map(|rx| match rx.try_recv() {
            Ok(r) => Some(r),
            Err(TryRecvError::Empty) => None,
            Err(TryRecvError::Disconnected) => {
                Some(Err("The benchmark worker stopped unexpectedly.".to_string()))
            }
        });
        match polled {
            Some(Some(result)) => {
                self.state.bench.rx = None;
                self.state.bench.cancel = None;
                self.state.bench.started = None;
                match result {
                    Ok(r) => {
                        self.state.bench.result = Some(r);
                        self.state.bench.error = None;
                    }
                    Err(e) => {
                        self.state.bench.error = Some(e);
                    }
                }
            }
            Some(None) => {}
            None => {}
        }
    }

    // ------------------------------------------------------------------
    // Settings
    // ------------------------------------------------------------------

    /// Apply, persist and react to a settings change.
    pub fn apply_settings(&mut self, mut new: Settings) {
        new.normalize();
        let old = self.state.settings.clone();
        if new == old {
            return;
        }
        self.state.settings = new.clone();
        if let Err(e) = new.save() {
            self.notice_error(format!(
                "Settings applied for this session, but could not be saved: {e}"
            ));
        }

        if old.hash_before_flash && !new.hash_before_flash {
            self.cancel_hash_task();
            if let Some(sel) = self.state.image.selected.as_mut() {
                sel.hash_error = None;
            }
        } else if !old.hash_before_flash && new.hash_before_flash {
            if let Some(sel) = self.state.image.selected.as_mut() {
                sel.hash_error = None;
            }
            self.start_hash_if_needed();
        }

        if old.simulation_enabled != new.simulation_enabled {
            let mut discovery = self.state.devices.discovery.clone();
            if new.simulation_enabled {
                if !discovery
                    .devices
                    .iter()
                    .any(|d| d.platform == PlatformKind::Simulation)
                {
                    discovery
                        .devices
                        .push(mock::simulation_device(mock::SIMULATION_CAPACITY));
                }
            } else {
                let had_sim_selected = self
                    .state
                    .devices
                    .selected_key
                    .as_deref()
                    .map(|k| k == "simulation:onyx-target")
                    .unwrap_or(false);
                discovery
                    .devices
                    .retain(|d| d.platform != PlatformKind::Simulation);
                if had_sim_selected {
                    self.state.devices.selected_key = None;
                    self.notice_info("The simulation target was disabled.");
                }
            }
            self.state.devices.discovery = discovery;
        }
    }

    // ------------------------------------------------------------------
    // Navigation
    // ------------------------------------------------------------------

    pub fn open_settings(&mut self) {
        if self.state.job_active() || self.state.screen == Screen::Settings {
            return;
        }
        self.state.settings_return = self.state.screen;
        self.state.screen = Screen::Settings;
    }

    pub fn close_settings(&mut self) {
        if self.state.screen == Screen::Settings {
            self.state.screen = self.state.settings_return;
        }
    }

    pub fn navigate_home(&mut self) {
        if self.state.job_active() {
            return;
        }
        if let Some(job) = self.state.job.as_ref() {
            if job.outcome.is_some() {
                self.state.job = None;
                self.state.devices.selected_key = None;
            }
        }
        self.state.screen = Screen::Home;
    }

    pub fn go_to_image(&mut self) {
        if self.state.job_active() {
            return;
        }
        self.state.screen = Screen::Image;
    }

    pub fn go_to_device(&mut self) {
        if self.state.job_active() {
            return;
        }
        self.state.screen = Screen::Device;
        self.start_scan();
    }

    /// "Flash another": keep the inspected image, clear the target and return
    /// to device selection.
    pub fn flash_another(&mut self) {
        if self.state.job_active() {
            return;
        }
        self.state.job = None;
        self.state.devices.selected_key = None;
        if self.state.image.selected.is_some() {
            self.state.screen = Screen::Device;
            self.start_scan();
        } else {
            self.state.screen = Screen::Home;
        }
    }

    /// After a failed/cancelled job, return to target selection. The image and
    /// its checksum stay selected; the old target must be chosen again.
    pub fn retry_with_another_target(&mut self) {
        if self.state.job_active() {
            return;
        }
        self.state.job = None;
        self.state.devices.selected_key = None;
        if self.state.image.selected.is_some() {
            self.state.screen = Screen::Device;
            self.start_scan();
        } else {
            self.state.screen = Screen::Home;
        }
    }

    // ------------------------------------------------------------------
    // Frame tick
    // ------------------------------------------------------------------

    fn tick(&mut self, ctx: &egui::Context) {
        self.state.frame_index = self.state.frame_index.wrapping_add(1);

        // Expire transient notices.
        if let Some(notice) = &self.state.notice {
            let ttl = match notice.kind {
                NoticeKind::Info => Duration::from_secs(6),
                NoticeKind::Error => Duration::from_secs(14),
            };
            if notice.created.elapsed() > ttl {
                self.state.notice = None;
            }
        }

        // File picker.
        let picker_done: Option<Option<PathBuf>> =
            self.state
                .image
                .picker_rx
                .as_ref()
                .and_then(|rx| match rx.try_recv() {
                    Ok(v) => Some(v),
                    Err(TryRecvError::Empty) => None,
                    Err(TryRecvError::Disconnected) => Some(None),
                });
        if let Some(picked) = picker_done {
            self.state.image.picker_rx = None;
            self.state.image.picker_open = false;
            if let Some(path) = picked {
                self.load_image(path);
            }
        }

        // Background image hashing.
        let hash_poll = self.state.image.selected.as_ref().and_then(|sel| {
            sel.hash.as_ref().and_then(|task| match task.rx.try_recv() {
                Ok(r) => Some(r),
                Err(TryRecvError::Empty) => None,
                Err(TryRecvError::Disconnected) => {
                    Some(Err("The checksum worker stopped unexpectedly.".to_string()))
                }
            })
        });
        if let Some(result) = hash_poll {
            let mut failure = None;
            if let Some(sel) = self.state.image.selected.as_mut() {
                sel.hash = None;
                match result {
                    Ok(hex) => {
                        sel.sha256 = Some(hex);
                        sel.hash_error = None;
                    }
                    Err(e) => {
                        failure = Some(e.clone());
                        sel.hash_error = Some(e);
                    }
                }
            }
            if let Some(e) = failure {
                self.notice_error(format!("Could not checksum the image: {e}"));
            }
        }

        // Device discovery result and auto-refresh.
        let scan_poll = self
            .state
            .devices
            .scan_rx
            .as_ref()
            .and_then(|rx| match rx.try_recv() {
                Ok(r) => Some(r),
                Err(TryRecvError::Empty) => None,
                Err(TryRecvError::Disconnected) => Some(Err(
                    "The device scan worker stopped unexpectedly.".to_string(),
                )),
            });
        if let Some(result) = scan_poll {
            self.handle_scan_result(result);
        }
        if self.state.screen == Screen::Device
            && self.state.devices.scan_rx.is_none()
            && !self.state.devices.scanning
        {
            let due = match self.state.devices.last_scan {
                None => true,
                Some(at) => {
                    self.state.settings.auto_refresh && at.elapsed() >= Duration::from_millis(1800)
                }
            };
            if due {
                self.start_scan();
            }
        }

        // Flashing job events.
        self.poll_job();

        // Buffer benchmark.
        self.poll_bench();

        // Drag & dropped image files.
        self.state.show_drop_overlay = false;
        if !self.state.job_active() {
            let dropped: Vec<PathBuf> = ctx.input(|i| {
                i.raw
                    .dropped_files
                    .iter()
                    .map(|f| f.path().to_path_buf())
                    .collect()
            });
            if let Some(path) = dropped.into_iter().next() {
                self.load_image(path);
            }
            self.state.show_drop_overlay = ctx.input(|i| !i.raw.hovered_files.is_empty());
        }

        // Schedule the next logic tick while anything is in motion.
        let mut delay: Option<Duration> = None;
        let mut shorten = |d: Duration| {
            delay = Some(match delay {
                Some(cur) => cur.min(d),
                None => d,
            });
        };
        if self.state.job_active() {
            shorten(Duration::from_millis(33));
        }
        if self.state.screen == Screen::Device {
            if self.state.devices.scan_rx.is_some() {
                shorten(Duration::from_millis(90));
            } else if self.state.settings.auto_refresh {
                shorten(Duration::from_millis(250));
            } else {
                shorten(Duration::from_millis(500));
            }
        }
        if self.state.image.picker_open {
            shorten(Duration::from_millis(100));
        }
        if self
            .state
            .image
            .selected
            .as_ref()
            .and_then(|s| s.hash.as_ref())
            .is_some()
        {
            shorten(Duration::from_millis(100));
        }
        if self.state.bench.running() {
            shorten(Duration::from_millis(100));
        }
        if let Some(d) = delay {
            ctx.request_repaint_after(d);
        }
    }
}

impl eframe::App for OnyxApp {
    fn logic(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.tick(ctx);
    }

    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        ui::show(self, ui);
    }
}

/// Remove stale simulation files if a previous run crashed. Simulation files
/// live in private per-job directories under the system temp directory; we
/// never delete anything outside directories we created.
#[allow(dead_code)]
fn cleanup_stale_simulation_dirs() {
    let base = std::env::temp_dir();
    let Ok(entries) = fs::read_dir(&base) else {
        return;
    };
    let now = std::time::SystemTime::now();
    for entry in entries.flatten() {
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if !name.starts_with("onyx-job-") {
            continue;
        }
        let Ok(meta) = entry.metadata() else {
            continue;
        };
        if !meta.is_dir() {
            continue;
        }
        let Ok(modified) = meta.modified() else {
            continue;
        };
        if now
            .duration_since(modified)
            .map(|d| d > Duration::from_secs(24 * 3600))
            .unwrap_or(false)
        {
            let _ = fs::remove_dir_all(entry.path());
        }
    }
}
