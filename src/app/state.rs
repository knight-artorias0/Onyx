//! UI-side state for every ONYX screen.

use crate::config::Settings;
use crate::engine::bench::BufferBenchmark;
use crate::engine::flash::FlashReport;
use crate::engine::image::ImageInfo;
use crate::engine::progress::Progress;
use crate::engine::runner::JobMonitor;
use crate::engine::verify::VerifyMode;
use crate::platform::{Device, Discovery, PlatformKind};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64};
use std::sync::mpsc::Receiver;
use std::time::Instant;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Screen {
    Home,
    Image,
    Device,
    Flashing,
    Verification,
    Completion,
    Settings,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NoticeKind {
    Info,
    Error,
}

#[derive(Clone, Debug)]
pub struct Notice {
    pub kind: NoticeKind,
    pub text: String,
    pub created: Instant,
}

impl Notice {
    pub fn info(text: impl Into<String>) -> Self {
        Self {
            kind: NoticeKind::Info,
            text: text.into(),
            created: Instant::now(),
        }
    }

    pub fn error(text: impl Into<String>) -> Self {
        Self {
            kind: NoticeKind::Error,
            text: text.into(),
            created: Instant::now(),
        }
    }
}

pub struct HashTask {
    pub done: Arc<AtomicU64>,
    pub total: u64,
    pub cancel: Arc<AtomicBool>,
    pub rx: Receiver<Result<String, String>>,
}

pub struct ImageSelection {
    pub info: ImageInfo,
    pub sha256: Option<String>,
    pub hash: Option<HashTask>,
    pub hash_error: Option<String>,
}

impl ImageSelection {
    /// Fraction 0..=1 of optional background hashing progress.
    pub fn hash_fraction(&self) -> Option<f32> {
        let task = self.hash.as_ref()?;
        if task.total == 0 {
            return Some(0.0);
        }
        let done = task.done.load(std::sync::atomic::Ordering::Relaxed);
        Some((done as f64 / task.total as f64).clamp(0.0, 1.0) as f32)
    }
}

pub struct ImageUi {
    pub selected: Option<ImageSelection>,
    pub error: Option<String>,
    pub picker_rx: Option<Receiver<Option<PathBuf>>>,
    pub picker_open: bool,
}

impl Default for ImageUi {
    fn default() -> Self {
        Self {
            selected: None,
            error: None,
            picker_rx: None,
            picker_open: false,
        }
    }
}

pub struct DeviceUi {
    pub discovery: Discovery,
    pub scanning: bool,
    pub scan_rx: Option<Receiver<Result<Discovery, String>>>,
    pub last_scan: Option<Instant>,
    pub last_error: Option<String>,
    pub selected_key: Option<String>,
    pub demo_devices: bool,
}

impl DeviceUi {
    pub fn new() -> Self {
        let demo_devices = std::env::var("ONYX_DEMO_DEVICES")
            .map(|v| matches!(v.as_str(), "1" | "true" | "yes"))
            .unwrap_or(false);
        Self {
            discovery: Discovery::empty(PlatformKind::current()),
            scanning: false,
            scan_rx: None,
            last_scan: None,
            last_error: None,
            selected_key: None,
            demo_devices,
        }
    }

    pub fn selected(&self) -> Option<&Device> {
        let key = self.selected_key.as_deref()?;
        self.discovery.devices.iter().find(|d| d.id.key == key)
    }

    pub fn selected_cloned(&self) -> Option<Device> {
        self.selected().cloned()
    }
}

pub struct BenchUi {
    pub rx: Option<Receiver<Result<BufferBenchmark, String>>>,
    pub cancel: Option<Arc<AtomicBool>>,
    pub started: Option<Instant>,
    pub result: Option<BufferBenchmark>,
    pub error: Option<String>,
}

impl Default for BenchUi {
    fn default() -> Self {
        Self {
            rx: None,
            cancel: None,
            started: None,
            result: None,
            error: None,
        }
    }
}

impl BenchUi {
    pub fn running(&self) -> bool {
        self.rx.is_some()
    }
}

#[derive(Clone, Debug)]
pub enum JobOutcome {
    Complete {
        report: FlashReport,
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

pub struct JobUi {
    pub monitor: Option<JobMonitor>,
    pub progress: Option<Progress>,
    pub messages: Vec<String>,
    pub started: Instant,
    pub privileged: bool,
    pub simulated: bool,
    pub cancelling: bool,
    pub outcome: Option<JobOutcome>,
    pub target: Device,
    pub image_name: String,
    pub image_size: u64,
    pub started_instant: Instant,
}

impl JobUi {
    pub fn active(&self) -> bool {
        self.monitor.is_some() && self.outcome.is_none()
    }

    pub fn elapsed_secs(&self) -> f64 {
        self.started_instant.elapsed().as_secs_f64()
    }
}

pub struct ConfirmState {
    pub device: Device,
    /// Verification mode for this job, initialised from Settings and
    /// adjustable in the confirmation dialog.
    pub verify: VerifyMode,
    pub typed: String,
    pub acknowledged: bool,
    pub error: Option<String>,
    pub focus_pending: bool,
}

pub struct AppState {
    pub settings: Settings,
    pub screen: Screen,
    pub settings_return: Screen,
    pub image: ImageUi,
    pub devices: DeviceUi,
    pub job: Option<JobUi>,
    pub confirm: Option<ConfirmState>,
    pub bench: BenchUi,
    pub notice: Option<Notice>,
    pub show_drop_overlay: bool,
    pub frame_index: u64,
}

impl AppState {
    pub fn new(settings: Settings) -> Self {
        Self {
            settings,
            screen: Screen::Home,
            settings_return: Screen::Home,
            image: ImageUi::default(),
            devices: DeviceUi::new(),
            job: None,
            confirm: None,
            bench: BenchUi::default(),
            notice: None,
            show_drop_overlay: false,
            frame_index: 0,
        }
    }

    pub fn job_active(&self) -> bool {
        self.job.as_ref().map(|j| j.active()).unwrap_or(false)
    }
}
