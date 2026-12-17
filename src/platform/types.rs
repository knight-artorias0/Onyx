//! Platform-neutral storage device model and target-safety rules.
//!
//! These types are serialised across the privilege boundary (UI → root helper),
//! so the helper can independently validate every field before touching a
//! device. Never trust a `Device` value just because it came from the UI.

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PlatformKind {
    Linux,
    Windows,
    MacOs,
    Simulation,
    Unsupported,
}

impl PlatformKind {
    pub fn current() -> Self {
        #[cfg(target_os = "linux")]
        {
            Self::Linux
        }
        #[cfg(windows)]
        {
            Self::Windows
        }
        #[cfg(target_os = "macos")]
        {
            Self::MacOs
        }
        #[cfg(not(any(target_os = "linux", windows, target_os = "macos")))]
        {
            Self::Unsupported
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Linux => "Linux",
            Self::Windows => "Windows",
            Self::MacOs => "macOS",
            Self::Simulation => "Simulation",
            Self::Unsupported => "Unsupported platform",
        }
    }

    /// Whether this platform backend is implemented in this build.
    pub fn implemented(self) -> bool {
        matches!(self, Self::Linux | Self::Windows | Self::MacOs)
    }

    /// Human-readable description of the privilege mechanism for this platform.
    pub fn authorization_label(self) -> &'static str {
        match self {
            Self::Linux => "polkit",
            Self::Windows => "UAC elevation",
            Self::MacOs => "Authorization Services",
            Self::Simulation => "not required (simulation)",
            Self::Unsupported => "unavailable",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BusType {
    Usb,
    Thunderbolt,
    SdCard,
    Nvme,
    Sata,
    Sas,
    Virtual,
    Simulation,
    Unknown,
}

impl BusType {
    pub fn label(self) -> &'static str {
        match self {
            Self::Usb => "USB",
            Self::Thunderbolt => "Thunderbolt",
            Self::SdCard => "SD card",
            Self::Nvme => "NVMe",
            Self::Sata => "SATA",
            Self::Sas => "SAS",
            Self::Virtual => "Virtual",
            Self::Simulation => "Simulation",
            Self::Unknown => "Unknown bus",
        }
    }

    /// Buses that are normally external, even when the kernel's `removable`
    /// flag is 0 (common for USB hard drives and SSDs).
    pub fn is_external(self) -> bool {
        matches!(self, Self::Usb | Self::Thunderbolt | Self::SdCard)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MediaKind {
    Removable,
    External,
    Internal,
    Virtual,
}

impl MediaKind {
    pub fn label(self) -> &'static str {
        match self {
            Self::Removable => "Removable",
            Self::External => "External",
            Self::Internal => "Internal",
            Self::Virtual => "Simulation",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Volume {
    /// Kernel or platform volume name, e.g. `sdb1`.
    pub name: String,
    /// Device node for the partition/volume.
    pub path: String,
    pub mountpoint: Option<String>,
    pub fs_type: Option<String>,
    pub label: Option<String>,
    pub is_swap: bool,
    pub mounted: bool,
}

/// Stable identity of a target. `key` is derived from a hardware serial or
/// WWID when available; otherwise it falls back to a path-based identity and
/// `identity_strong` is false.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeviceId {
    pub key: String,
    pub path: String,
    pub size: u64,
    pub serial: Option<String>,
    pub wwn: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Device {
    pub id: DeviceId,
    /// Friendly display name (usually the model).
    pub name: String,
    pub model: String,
    pub vendor: Option<String>,
    pub serial: Option<String>,
    pub size_bytes: u64,
    /// Kernel-reported removable flag, or the nearest equivalent.
    pub removable: bool,
    pub bus: BusType,
    /// Negotiated link speed in Mbps when the platform reports it (USB only).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub link_speed_mbps: Option<u32>,
    pub is_system: bool,
    pub system_reason: Option<String>,
    pub read_only: bool,
    pub volumes: Vec<Volume>,
    pub platform: PlatformKind,
    /// False when identity relies on path/size/model rather than a serial/WWID.
    pub identity_strong: bool,
}

impl Device {
    pub fn media_kind(&self) -> MediaKind {
        if self.platform == PlatformKind::Simulation {
            MediaKind::Virtual
        } else if self.removable {
            MediaKind::Removable
        } else if self.bus.is_external() {
            MediaKind::External
        } else {
            MediaKind::Internal
        }
    }

    /// Can this device be offered as a target at all, ignoring image size?
    pub fn eligibility(&self) -> Result<(), SafetyError> {
        if self.platform != PlatformKind::Simulation && self.is_system {
            return Err(SafetyError::SystemDisk {
                reason: self
                    .system_reason
                    .clone()
                    .unwrap_or_else(|| "backing the running operating system".to_string()),
            });
        }
        if self.read_only {
            return Err(SafetyError::ReadOnly);
        }
        if self.platform != PlatformKind::Simulation && !(self.removable || self.bus.is_external())
        {
            return Err(SafetyError::FixedInternal);
        }
        Ok(())
    }

    /// Compact bus label that includes the negotiated USB generation when
    /// known, e.g. `USB 2.0`, otherwise the plain bus label.
    pub fn bus_link_label(&self) -> String {
        match self.link_speed_mbps {
            Some(mbps) if mbps > 0 => match mbps {
                1..=12 => "USB 1.1".to_string(),
                480 => "USB 2.0".to_string(),
                5_000 => "USB 3.0".to_string(),
                10_000 => "USB 3.1".to_string(),
                20_000 => "USB 3.2".to_string(),
                other => format!("USB {other} Mbps"),
            },
            _ => self.bus.label().to_string(),
        }
    }

    /// Human-readable link label with speed, e.g. `USB 2.0 (480 Mbps)`.
    pub fn link_label(&self) -> Option<String> {
        let mbps = self.link_speed_mbps.filter(|m| *m > 0)?;
        let speed = if mbps >= 1_000 {
            format!("{:.0} Gbps", mbps as f64 / 1000.0)
        } else {
            format!("{mbps} Mbps")
        };
        Some(format!("{} ({speed})", self.bus_link_label()))
    }

    /// True for a USB 1.x/2.0 link, where sequential writes are typically
    /// limited to a few MB/s by the drive and bus rather than by ONYX.
    pub fn slow_usb(&self) -> bool {
        self.bus == BusType::Usb && matches!(self.link_speed_mbps, Some(m) if m > 0 && m <= 480)
    }

    /// Short device node label for compact UI (e.g. `sdb`, `disk2`, `PhysicalDrive2`).
    pub fn node_label(&self) -> String {
        match self.platform {
            PlatformKind::Linux => self
                .id
                .path
                .strip_prefix("/dev/")
                .unwrap_or(&self.id.path)
                .to_string(),
            PlatformKind::MacOs => self
                .id
                .path
                .strip_prefix("/dev/")
                .unwrap_or(&self.id.path)
                .to_string(),
            PlatformKind::Windows => self
                .id
                .path
                .strip_prefix(r"\\.\")
                .unwrap_or(&self.id.path)
                .to_string(),
            _ => "simulation target".to_string(),
        }
    }

    /// Text the user must type to confirm destruction (short, unambiguous).
    pub fn confirmation_phrase(&self) -> String {
        match self.platform {
            PlatformKind::Simulation => "SIMULATE".to_string(),
            _ => self.node_label(),
        }
    }

    /// Short identifier for display: serial, WWID, or the path-based fallback.
    pub fn identifier_label(&self) -> String {
        if let Some(serial) = self.serial.as_deref().filter(|s| !s.is_empty()) {
            format!("Serial {serial}")
        } else if let Some(wwn) = self.id.wwn.as_deref().filter(|s| !s.is_empty()) {
            format!("WWID {wwn}")
        } else {
            format!("Path identity {}", self.id.path)
        }
    }

    pub fn mounted_volumes(&self) -> Vec<&Volume> {
        self.volumes.iter().filter(|v| v.mounted).collect()
    }

    pub fn swap_volumes(&self) -> Vec<&Volume> {
        self.volumes.iter().filter(|v| v.is_swap).collect()
    }
}

/// Result of a device scan.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Discovery {
    pub devices: Vec<Device>,
    pub warnings: Vec<String>,
    pub platform: PlatformKind,
}

impl Discovery {
    pub fn empty(platform: PlatformKind) -> Self {
        Self {
            devices: Vec::new(),
            warnings: Vec::new(),
            platform,
        }
    }
}

#[derive(Clone, Debug, thiserror::Error, PartialEq, Eq)]
pub enum SafetyError {
    #[error(
        "This device appears to back the running operating system ({reason}). ONYX will not write to it."
    )]
    SystemDisk { reason: String },

    #[error(
        "This device is classified as fixed internal storage. ONYX only writes to removable or external devices."
    )]
    FixedInternal,

    #[error("This device is read-only.")]
    ReadOnly,

    #[error("The image ({image} bytes) is larger than the target ({target} bytes).")]
    ImageTooLarge { image: u64, target: u64 },

    #[error("The target reports zero or unknown capacity.")]
    UnknownCapacity,

    #[error("The device path is not a valid raw-device path for this platform: {path}")]
    InvalidDevicePath { path: String },

    #[error("The target device changed since it was selected: {detail}")]
    DeviceChanged { detail: String },

    #[error("The target device is no longer connected.")]
    NotConnected,

    #[error("The target device is busy: {detail}")]
    Busy { detail: String },

    #[error("Simulation targets are disabled in settings.")]
    SimulationDisabled,
}

/// Validate a raw-device path for the given platform. This is deliberately
/// strict: paths come from our own discovery, never from user input, and are
/// re-checked in the privileged helper.
pub fn validate_device_path(platform: PlatformKind, path: &str) -> Result<(), SafetyError> {
    let invalid = || SafetyError::InvalidDevicePath {
        path: path.to_string(),
    };
    if path.is_empty() || path.contains("..") || path.contains('\0') {
        return Err(invalid());
    }
    match platform {
        PlatformKind::Linux => {
            let Some(rest) = path.strip_prefix("/dev/") else {
                return Err(invalid());
            };
            if rest.is_empty()
                || rest.contains('/')
                || !rest
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-' || c == '.')
            {
                return Err(invalid());
            }
            // Only whole-disk-style names, never partitions or special devices.
            let ok_prefix = ["sd", "nvme", "mmcblk", "vd", "xvd", "hd"]
                .iter()
                .any(|p| rest.starts_with(p));
            if !ok_prefix {
                return Err(invalid());
            }
            // Reject partition suffixes like sdb1 or nvme0n1p1.
            if rest.starts_with("nvme") || rest.starts_with("mmcblk") {
                if rest.contains('p') {
                    return Err(invalid());
                }
            } else {
                let suffix = &rest[2..];
                if suffix.is_empty() || !suffix.chars().all(|c| c.is_ascii_lowercase()) {
                    return Err(invalid());
                }
            }
            Ok(())
        }
        PlatformKind::Windows => {
            let Some(rest) = path.strip_prefix(r"\\.\PhysicalDrive") else {
                return Err(invalid());
            };
            if rest.is_empty() || !rest.chars().all(|c| c.is_ascii_digit()) {
                return Err(invalid());
            }
            Ok(())
        }
        PlatformKind::MacOs => {
            let Some(rest) = path.strip_prefix("/dev/") else {
                return Err(invalid());
            };
            let Some(num) = rest
                .strip_prefix("rdisk")
                .or_else(|| rest.strip_prefix("disk"))
            else {
                return Err(invalid());
            };
            if num.is_empty() || !num.chars().all(|c| c.is_ascii_digit()) {
                return Err(invalid());
            }
            Ok(())
        }
        PlatformKind::Simulation => {
            if path == "simulation://onyx" {
                Ok(())
            } else {
                Err(invalid())
            }
        }
        PlatformKind::Unsupported => Err(invalid()),
    }
}

/// The complete safety gate applied before any write. `image_size` is checked
/// against the target's reported capacity.
pub fn check_target(device: &Device, image_size: u64) -> Result<(), SafetyError> {
    validate_device_path(device.platform, &device.id.path)?;
    if device.platform == PlatformKind::Simulation {
        if device.size_bytes == 0 {
            return Err(SafetyError::UnknownCapacity);
        }
        if image_size > device.size_bytes {
            return Err(SafetyError::ImageTooLarge {
                image: image_size,
                target: device.size_bytes,
            });
        }
        return Ok(());
    }
    device.eligibility()?;
    if device.size_bytes == 0 {
        return Err(SafetyError::UnknownCapacity);
    }
    if image_size > device.size_bytes {
        return Err(SafetyError::ImageTooLarge {
            image: image_size,
            target: device.size_bytes,
        });
    }
    Ok(())
}

/// Find a device in a fresh discovery by its stable key.
pub fn find_device<'a>(devices: &'a [Device], key: &str) -> Option<&'a Device> {
    devices.iter().find(|d| d.id.key == key)
}

/// Independently re-check that `expected` still matches a freshly discovered
/// device: key, path, capacity and safety. Returns the fresh device record.
pub fn revalidate(
    expected: &Device,
    fresh: &[Device],
    image_size: u64,
) -> Result<Device, SafetyError> {
    let current = find_device(fresh, &expected.id.key).ok_or(SafetyError::NotConnected)?;
    if current.id.path != expected.id.path {
        return Err(SafetyError::DeviceChanged {
            detail: format!(
                "it reconnected at {} instead of {}; re-select it",
                current.id.path, expected.id.path
            ),
        });
    }
    if current.size_bytes != expected.size_bytes {
        return Err(SafetyError::DeviceChanged {
            detail: format!(
                "capacity changed from {} to {} bytes",
                expected.size_bytes, current.size_bytes
            ),
        });
    }
    if let (Some(a), Some(b)) = (&expected.serial, &current.serial) {
        if a != b {
            return Err(SafetyError::DeviceChanged {
                detail: "hardware serial changed".to_string(),
            });
        }
    }
    check_target(current, image_size)?;
    Ok(current.clone())
}

/// Group devices by their safety status for the UI.
pub fn partition_devices(devices: &[Device]) -> (Vec<Device>, Vec<Device>) {
    let mut eligible = Vec::new();
    let mut protected = Vec::new();
    for d in devices {
        if d.eligibility().is_ok() {
            eligible.push(d.clone());
        } else {
            protected.push(d.clone());
        }
    }
    eligible.sort_by(|a, b| {
        b.removable
            .cmp(&a.removable)
            .then_with(|| a.bus.label().cmp(b.bus.label()))
            .then_with(|| a.name.cmp(&b.name))
    });
    protected.sort_by(|a, b| a.name.cmp(&b.name));
    (eligible, protected)
}

/// Convenience map for tests and diagnostics.
pub fn device_map(devices: &[Device]) -> BTreeMap<String, Device> {
    devices
        .iter()
        .map(|d| (d.id.key.clone(), d.clone()))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::platform::mock;

    #[test]
    fn linux_paths_must_be_whole_disks_under_dev() {
        assert!(validate_device_path(PlatformKind::Linux, "/dev/sdb").is_ok());
        assert!(validate_device_path(PlatformKind::Linux, "/dev/nvme0n1").is_ok());
        assert!(validate_device_path(PlatformKind::Linux, "/dev/mmcblk0").is_ok());
        assert!(validate_device_path(PlatformKind::Linux, "/dev/vda").is_ok());
        // partitions
        assert!(validate_device_path(PlatformKind::Linux, "/dev/sdb1").is_err());
        assert!(validate_device_path(PlatformKind::Linux, "/dev/nvme0n1p1").is_err());
        assert!(validate_device_path(PlatformKind::Linux, "/dev/mmcblk0p1").is_err());
        // traversal and injection attempts
        assert!(validate_device_path(PlatformKind::Linux, "/dev/../etc/passwd").is_err());
        assert!(validate_device_path(PlatformKind::Linux, "/etc/passwd").is_err());
        assert!(validate_device_path(PlatformKind::Linux, "/dev/sdb; rm -rf /").is_err());
        assert!(validate_device_path(PlatformKind::Linux, "/dev/sdb\n").is_err());
        assert!(validate_device_path(PlatformKind::Linux, "/dev/loop0").is_err());
        assert!(validate_device_path(PlatformKind::Linux, "/dev/sr0").is_err());
        assert!(validate_device_path(PlatformKind::Linux, "/dev/").is_err());
        assert!(validate_device_path(PlatformKind::Linux, "").is_err());
    }

    #[test]
    fn windows_paths_are_strict_physical_drive_numbers() {
        assert!(validate_device_path(PlatformKind::Windows, r"\\.\PhysicalDrive2").is_ok());
        assert!(validate_device_path(PlatformKind::Windows, r"\\.\PhysicalDrive0").is_ok());
        assert!(validate_device_path(PlatformKind::Windows, r"\\.\PhysicalDrive").is_err());
        assert!(validate_device_path(PlatformKind::Windows, r"\\.\PhysicalDrive2x").is_err());
        assert!(validate_device_path(PlatformKind::Windows, r"C:\Windows").is_err());
        assert!(validate_device_path(PlatformKind::Windows, r"\\.\PhysicalDrive2\..\x").is_err());
    }

    #[test]
    fn macos_paths_are_disks_or_raw_disks() {
        assert!(validate_device_path(PlatformKind::MacOs, "/dev/disk2").is_ok());
        assert!(validate_device_path(PlatformKind::MacOs, "/dev/rdisk2").is_ok());
        assert!(validate_device_path(PlatformKind::MacOs, "/dev/disk2s1").is_err());
        assert!(validate_device_path(PlatformKind::MacOs, "/dev/rdisk2s1").is_err());
        assert!(validate_device_path(PlatformKind::MacOs, "/dev/../disk2").is_err());
        assert!(validate_device_path(PlatformKind::MacOs, "/Volumes/USB").is_err());
    }

    #[test]
    fn system_disk_is_always_rejected() {
        let devs = mock::mock_devices();
        let internal = devs.iter().find(|d| d.is_system).unwrap();
        assert_eq!(
            check_target(internal, 1),
            Err(SafetyError::SystemDisk {
                reason: internal.system_reason.clone().unwrap()
            })
        );
        assert!(matches!(
            internal.eligibility(),
            Err(SafetyError::SystemDisk { .. })
        ));
    }

    #[test]
    fn fixed_internal_and_read_only_are_rejected() {
        let devs = mock::mock_devices();
        let fixed = devs
            .iter()
            .find(|d| !d.is_system && !d.removable && !d.bus.is_external())
            .unwrap();
        assert_eq!(check_target(fixed, 1), Err(SafetyError::FixedInternal));
        let ro = devs.iter().find(|d| d.read_only).unwrap();
        assert_eq!(check_target(ro, 1), Err(SafetyError::ReadOnly));
    }

    #[test]
    fn removable_usb_passes_for_fitting_image() {
        let devs = mock::mock_devices();
        let usb = devs
            .iter()
            .find(|d| d.removable && d.name.contains("32"))
            .unwrap();
        assert!(check_target(usb, 1_000_000).is_ok());
        assert!(check_target(usb, usb.size_bytes).is_ok());
        assert_eq!(
            check_target(usb, usb.size_bytes + 1),
            Err(SafetyError::ImageTooLarge {
                image: usb.size_bytes + 1,
                target: usb.size_bytes
            })
        );
    }

    #[test]
    fn simulation_target_is_checked_but_has_no_real_path() {
        let sim = mock::simulation_device(8_000_000_000);
        assert!(check_target(&sim, 1_000_000).is_ok());
        assert!(matches!(
            check_target(&sim, 9_000_000_000),
            Err(SafetyError::ImageTooLarge { .. })
        ));
        assert_eq!(sim.confirmation_phrase(), "SIMULATE");
    }

    #[test]
    fn revalidation_detects_removal_path_change_and_capacity_change() {
        let devs = mock::mock_devices();
        let usb_index = devs
            .iter()
            .position(|d| d.removable && d.name.contains("32"))
            .unwrap();
        let usb = devs[usb_index].clone();

        // unchanged
        let fresh = revalidate(&usb, &devs, 1_000).unwrap();
        assert_eq!(fresh.id.key, usb.id.key);

        // removed
        let mut without = devs.clone();
        without.remove(usb_index);
        assert_eq!(
            revalidate(&usb, &without, 1_000),
            Err(SafetyError::NotConnected)
        );

        // reconnected at another path
        let mut moved = devs.clone();
        moved[usb_index].id.path = "/dev/sdc".into();
        assert!(matches!(
            revalidate(&usb, &moved, 1_000),
            Err(SafetyError::DeviceChanged { .. })
        ));

        // capacity differs
        let mut resized = devs.clone();
        resized[usb_index].size_bytes -= 4096;
        assert!(matches!(
            revalidate(&usb, &resized, 1_000),
            Err(SafetyError::DeviceChanged { .. })
        ));

        // became protected system disk
        let mut protected = devs.clone();
        protected[usb_index].is_system = true;
        assert!(matches!(
            revalidate(&usb, &protected, 1_000),
            Err(SafetyError::SystemDisk { .. })
        ));

        // image too large
        assert!(matches!(
            revalidate(&usb, &devs, usb.size_bytes + 1),
            Err(SafetyError::ImageTooLarge { .. })
        ));
    }

    #[test]
    fn partition_devices_hides_internal_storage() {
        let devs = mock::mock_devices();
        let (eligible, protected) = partition_devices(&devs);
        assert!(eligible.iter().all(|d| !d.is_system && !d.read_only));
        assert!(protected.iter().any(|d| d.is_system));
        assert!(protected.iter().any(|d| d.read_only));
        assert!(!eligible.iter().any(|d| d.id.key == "mock:nvme-system"));
    }

    #[test]
    fn usb_link_speed_labels_and_slow_flag() {
        let mut dev = mock::mock_devices()
            .into_iter()
            .find(|d| d.bus == BusType::Usb)
            .unwrap();
        dev.link_speed_mbps = Some(480);
        assert_eq!(dev.bus_link_label(), "USB 2.0");
        assert_eq!(dev.link_label().as_deref(), Some("USB 2.0 (480 Mbps)"));
        assert!(dev.slow_usb());

        dev.link_speed_mbps = Some(5_000);
        assert_eq!(dev.bus_link_label(), "USB 3.0");
        assert_eq!(dev.link_label().as_deref(), Some("USB 3.0 (5 Gbps)"));
        assert!(!dev.slow_usb());

        dev.link_speed_mbps = None;
        assert_eq!(dev.bus_link_label(), "USB");
        assert_eq!(dev.link_label(), None);
        assert!(!dev.slow_usb());
    }

    #[test]
    fn media_classification_is_descriptive() {
        let devs = mock::mock_devices();
        let usb = devs.iter().find(|d| d.removable).unwrap();
        assert_eq!(usb.media_kind(), MediaKind::Removable);
        let sim = mock::simulation_device(1000);
        assert_eq!(sim.media_kind(), MediaKind::Virtual);
    }
}
