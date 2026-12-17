//! Mock storage devices for automated tests and safe UI development.
//!
//! Nothing in this module touches real hardware. None of these devices can be
//! opened as a raw target; only `simulation_device` is recognised by the
//! simulation runner, which writes to a regular temporary file.

use super::types::*;

/// Capacity reported by the simulated target (32 GB).
pub const SIMULATION_CAPACITY: u64 = 32_000_000_000;

/// A clearly labelled, non-destructive simulation target.
pub fn simulation_device(capacity: u64) -> Device {
    let capacity = capacity.max(1_000_000_000);
    Device {
        id: DeviceId {
            key: "simulation:onyx-target".to_string(),
            path: "simulation://onyx".to_string(),
            size: capacity,
            serial: Some("SIM-0000-ONYX".to_string()),
            wwn: None,
        },
        name: "ONYX Simulation Target".to_string(),
        model: "Regular file (simulation)".to_string(),
        vendor: Some("ONYX".to_string()),
        serial: Some("SIM-0000-ONYX".to_string()),
        size_bytes: capacity,
        removable: true,
        bus: BusType::Simulation,
        link_speed_mbps: None,
        is_system: false,
        system_reason: None,
        read_only: false,
        volumes: Vec::new(),
        platform: PlatformKind::Simulation,
        identity_strong: false,
    }
}

fn volume(name: &str, device: &str, mountpoint: Option<&str>, fs: &str) -> Volume {
    Volume {
        name: name.to_string(),
        path: device.to_string(),
        mountpoint: mountpoint.map(str::to_string),
        fs_type: Some(fs.to_string()),
        label: None,
        is_swap: false,
        mounted: mountpoint.is_some(),
    }
}

/// A representative set of fake devices covering every safety class.
pub fn mock_devices() -> Vec<Device> {
    vec![
        Device {
            id: DeviceId {
                key: "serial:MOCK-USB-32G".to_string(),
                path: "/dev/sdb".to_string(),
                size: 32_000_000_000,
                serial: Some("MOCK-USB-32G".to_string()),
                wwn: None,
            },
            name: "Mock Flash 32".to_string(),
            model: "Mock Flash 32".to_string(),
            vendor: Some("ONYX Labs".to_string()),
            serial: Some("MOCK-USB-32G".to_string()),
            size_bytes: 32_000_000_000,
            removable: true,
            bus: BusType::Usb,
            link_speed_mbps: None,
            is_system: false,
            system_reason: None,
            read_only: false,
            volumes: vec![volume(
                "sdb1",
                "/dev/sdb1",
                Some("/run/media/user/ONYX"),
                "vfat",
            )],
            platform: PlatformKind::Linux,
            identity_strong: true,
        },
        Device {
            id: DeviceId {
                key: "serial:MOCK-NVME-SYS".to_string(),
                path: "/dev/nvme0n1".to_string(),
                size: 1_024_210_987_520,
                serial: Some("MOCK-NVME-SYS".to_string()),
                wwn: None,
            },
            name: "Mock NVMe System".to_string(),
            model: "Mock NVMe System".to_string(),
            vendor: Some("ONYX Labs".to_string()),
            serial: Some("MOCK-NVME-SYS".to_string()),
            size_bytes: 1_024_210_987_520,
            removable: false,
            bus: BusType::Nvme,
            link_speed_mbps: None,
            is_system: true,
            system_reason: Some("contains the running system's root filesystem".to_string()),
            read_only: false,
            volumes: vec![
                volume("nvme0n1p1", "/dev/nvme0n1p1", Some("/boot/efi"), "vfat"),
                volume("nvme0n1p2", "/dev/nvme0n1p2", Some("/"), "ext4"),
            ],
            platform: PlatformKind::Linux,
            identity_strong: true,
        },
        Device {
            id: DeviceId {
                key: "wwn:mock-sata-data".to_string(),
                path: "/dev/sda".to_string(),
                size: 2_000_398_934_016,
                serial: None,
                wwn: Some("mock-sata-data".to_string()),
            },
            name: "Mock SATA Archive".to_string(),
            model: "Mock SATA Archive".to_string(),
            vendor: Some("ONYX Labs".to_string()),
            serial: None,
            size_bytes: 2_000_398_934_016,
            removable: false,
            bus: BusType::Sata,
            link_speed_mbps: None,
            is_system: false,
            system_reason: None,
            read_only: false,
            volumes: vec![volume("sda1", "/dev/sda1", Some("/mnt/archive"), "ext4")],
            platform: PlatformKind::Linux,
            identity_strong: true,
        },
        Device {
            id: DeviceId {
                key: "serial:MOCK-SD-RO".to_string(),
                path: "/dev/mmcblk0".to_string(),
                size: 16_000_000_000,
                serial: Some("MOCK-SD-RO".to_string()),
                wwn: None,
            },
            name: "Mock SD Card".to_string(),
            model: "Mock SD Card".to_string(),
            vendor: Some("ONYX Labs".to_string()),
            serial: Some("MOCK-SD-RO".to_string()),
            size_bytes: 16_000_000_000,
            removable: true,
            bus: BusType::SdCard,
            link_speed_mbps: None,
            is_system: false,
            system_reason: None,
            read_only: true,
            volumes: Vec::new(),
            platform: PlatformKind::Linux,
            identity_strong: true,
        },
        Device {
            id: DeviceId {
                key: "serial:MOCK-USB-4G".to_string(),
                path: "/dev/sdc".to_string(),
                size: 4_000_000_000,
                serial: Some("MOCK-USB-4G".to_string()),
                wwn: None,
            },
            name: "Mock Flash 4".to_string(),
            model: "Mock Flash 4".to_string(),
            vendor: Some("ONYX Labs".to_string()),
            serial: Some("MOCK-USB-4G".to_string()),
            size_bytes: 4_000_000_000,
            removable: true,
            bus: BusType::Usb,
            link_speed_mbps: None,
            is_system: false,
            system_reason: None,
            read_only: false,
            volumes: Vec::new(),
            platform: PlatformKind::Linux,
            identity_strong: true,
        },
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mock_set_covers_every_safety_class() {
        let devs = mock_devices();
        assert!(devs.iter().any(|d| d.is_system));
        assert!(devs.iter().any(|d| d.read_only));
        assert!(
            devs.iter()
                .any(|d| !d.is_system && !d.removable && !d.bus.is_external())
        );
        assert!(devs.iter().any(|d| d.removable && d.bus == BusType::Usb));
        assert!(devs.iter().all(|d| d.platform == PlatformKind::Linux));
    }

    #[test]
    fn mock_keys_are_unique() {
        let devs = mock_devices();
        let mut keys: Vec<_> = devs.iter().map(|d| d.id.key.clone()).collect();
        keys.sort();
        keys.dedup();
        assert_eq!(keys.len(), devs.len());
    }

    #[test]
    fn simulation_device_is_never_a_linux_path() {
        let sim = simulation_device(0);
        assert_eq!(sim.platform, PlatformKind::Simulation);
        assert_eq!(sim.media_kind(), MediaKind::Virtual);
        assert!(sim.size_bytes >= 1_000_000_000);
        assert_eq!(sim.node_label(), "simulation target");
    }
}
