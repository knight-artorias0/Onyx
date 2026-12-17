//! macOS disk discovery from Disk Arbitration metadata and mounted volumes.

use super::cf::{DaSession, get_bool, get_i64, get_string};
use crate::platform::{BusType, Device, DeviceId, Discovery, PlatformError, PlatformKind, Volume};
use std::collections::HashMap;
use std::ffi::CStr;
use std::fs;
use std::os::raw::c_char;

const DA_MEDIA_NAME: &str = "DADiskDescriptionMediaName";
const DA_MEDIA_SIZE: &str = "DADiskDescriptionMediaSize";
const DA_MEDIA_WHOLE: &str = "DADiskDescriptionMediaWhole";
const DA_MEDIA_REMOVABLE: &str = "DADiskDescriptionMediaRemovable";
const DA_MEDIA_EJECTABLE: &str = "DADiskDescriptionMediaEjectable";
const DA_MEDIA_READ_ONLY: &str = "DADiskDescriptionMediaReadOnly";
const DA_MEDIA_UUID: &str = "DADiskDescriptionMediaUUID";
const DA_DEVICE_MODEL: &str = "DADiskDescriptionDeviceModel";
const DA_DEVICE_VENDOR: &str = "DADiskDescriptionDeviceVendor";
const DA_DEVICE_PROTOCOL: &str = "DADiskDescriptionDeviceProtocol";
const DA_DEVICE_GUID: &str = "DADiskDescriptionDeviceGUID";

#[derive(Clone, Debug)]
struct MountInfo {
    source: String,
    mountpoint: String,
    fs_type: String,
}

fn c_array_to_string(raw: &[c_char]) -> String {
    // SAFETY: getfsstat fills these fixed arrays with NUL-terminated paths.
    let cstr = unsafe { CStr::from_ptr(raw.as_ptr()) };
    cstr.to_string_lossy().into_owned()
}

fn list_mounts() -> Vec<MountInfo> {
    // SAFETY: passing null with size 0 asks getfsstat for the mount count.
    let count = unsafe { libc::getfsstat(std::ptr::null_mut(), 0, libc::MNT_NOWAIT) };
    if count <= 0 {
        return Vec::new();
    }
    let mut buf: Vec<libc::statfs> = vec![unsafe { std::mem::zeroed() }; count as usize];
    let bytes = (buf.len() * std::mem::size_of::<libc::statfs>()) as libc::c_int;
    // SAFETY: buf has room for `count` statfs records.
    let filled = unsafe { libc::getfsstat(buf.as_mut_ptr(), bytes, libc::MNT_NOWAIT) };
    if filled <= 0 {
        return Vec::new();
    }
    let filled = (filled as usize).min(buf.len());
    buf[..filled]
        .iter()
        .map(|entry| MountInfo {
            source: c_array_to_string(&entry.f_mntfromname),
            mountpoint: c_array_to_string(&entry.f_mntonname),
            fs_type: c_array_to_string(&entry.f_fstypename),
        })
        .collect()
}

/// Strip a partition suffix from a `/dev/diskNsM` path, returning `diskN`.
pub(crate) fn whole_disk_from_source(source: &str) -> Option<String> {
    let name = source.strip_prefix("/dev/")?;
    let rest = name.strip_prefix("disk")?;
    let digits_len = rest.chars().take_while(|c| c.is_ascii_digit()).count();
    if digits_len == 0 {
        return None;
    }
    Some(format!("disk{}", &rest[..digits_len]))
}

fn volume_name_from_source(source: &str) -> String {
    source.strip_prefix("/dev/").unwrap_or(source).to_string()
}

fn map_protocol(protocol: &str) -> BusType {
    let p = protocol.to_ascii_lowercase();
    if p.contains("usb") {
        BusType::Usb
    } else if p.contains("thunderbolt") {
        BusType::Thunderbolt
    } else if p.contains("sd") || p.contains("mmc") {
        BusType::SdCard
    } else if p.contains("nvme") || p.contains("pci-express") || p.contains("apple fabric") {
        BusType::Nvme
    } else if p.contains("sas") {
        BusType::Sas
    } else if p.contains("sata") || p.contains("ata") {
        BusType::Sata
    } else if p.contains("virtual") || p.contains("disk image") {
        BusType::Virtual
    } else {
        BusType::Unknown
    }
}

fn disk_names_from_dev() -> Vec<String> {
    let mut names = Vec::new();
    if let Ok(entries) = fs::read_dir("/dev") {
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            let Some(rest) = name.strip_prefix("disk") else {
                continue;
            };
            if !rest.is_empty() && rest.chars().all(|c| c.is_ascii_digit()) {
                names.push(name);
            }
        }
    }
    names.sort();
    names.dedup();
    names
}

fn sanitize_id(s: String) -> Option<String> {
    let cleaned: String = s
        .chars()
        .filter(|c| !c.is_control())
        .collect::<String>()
        .trim()
        .to_string();
    if cleaned.is_empty() {
        None
    } else {
        Some(cleaned.chars().take(128).collect())
    }
}

/// Discover whole-disk devices on macOS.
pub fn discover() -> Result<Discovery, PlatformError> {
    let names = disk_names_from_dev();
    let mounts = list_mounts();

    let mut volumes_by_disk: HashMap<String, Vec<Volume>> = HashMap::new();
    let mut system_disks: HashMap<String, String> = HashMap::new();
    for m in &mounts {
        let Some(whole) = whole_disk_from_source(&m.source) else {
            continue;
        };
        let volume = Volume {
            name: volume_name_from_source(&m.source),
            path: m.source.clone(),
            mountpoint: if m.mountpoint.is_empty() {
                None
            } else {
                Some(m.mountpoint.clone())
            },
            fs_type: if m.fs_type.is_empty() {
                None
            } else {
                Some(m.fs_type.clone())
            },
            label: None,
            is_swap: false,
            mounted: true,
        };
        volumes_by_disk
            .entry(whole.clone())
            .or_default()
            .push(volume);
        if m.mountpoint == "/" || m.mountpoint.starts_with("/System/Volumes") {
            system_disks.entry(whole).or_insert_with(|| {
                format!("contains the mounted system volume ({})", m.mountpoint)
            });
        }
    }

    let session = DaSession::new().ok_or_else(|| PlatformError::Discovery {
        message: "Disk Arbitration session could not be created".into(),
    })?;

    let mut devices = Vec::new();
    for name in names {
        let Some(dict) = session.description(&name) else {
            continue;
        };
        if get_bool(&dict, DA_MEDIA_WHOLE) == Some(false) {
            continue;
        }
        let size = get_i64(&dict, DA_MEDIA_SIZE)
            .and_then(|v| if v > 0 { Some(v as u64) } else { None })
            .unwrap_or(0);
        if size == 0 {
            continue;
        }
        let model = get_string(&dict, DA_DEVICE_MODEL)
            .or_else(|| get_string(&dict, DA_MEDIA_NAME))
            .unwrap_or_else(|| "Storage device".to_string());
        let vendor = get_string(&dict, DA_DEVICE_VENDOR);
        let protocol = get_string(&dict, DA_DEVICE_PROTOCOL).unwrap_or_default();
        let bus = map_protocol(&protocol);
        let removable = get_bool(&dict, DA_MEDIA_REMOVABLE).unwrap_or(false)
            || get_bool(&dict, DA_MEDIA_EJECTABLE).unwrap_or(false);
        let read_only = get_bool(&dict, DA_MEDIA_READ_ONLY).unwrap_or(false);
        let wwn = get_string(&dict, DA_MEDIA_UUID)
            .or_else(|| get_string(&dict, DA_DEVICE_GUID))
            .and_then(sanitize_id);
        let path = format!("/dev/{name}");
        let key = if let Some(w) = &wwn {
            format!("wwn:{w}")
        } else {
            format!("path:{path}:{size}:{model}")
        };
        let identity_strong = wwn.is_some();
        let system_reason = system_disks.get(&name).cloned();
        let is_system = system_reason.is_some();
        let display_name = if model.trim().is_empty() {
            "Storage device".to_string()
        } else {
            model.clone()
        };
        devices.push(Device {
            id: DeviceId {
                key,
                path,
                size,
                serial: None,
                wwn,
            },
            name: display_name,
            model,
            vendor,
            serial: None,
            size_bytes: size,
            removable,
            bus,
            link_speed_mbps: None,
            is_system,
            system_reason,
            read_only,
            volumes: volumes_by_disk.get(&name).cloned().unwrap_or_default(),
            platform: PlatformKind::MacOs,
            identity_strong,
        });
    }
    devices.sort_by(|a, b| a.id.path.cmp(&b.id.path));

    let mut warnings = Vec::new();
    if devices.is_empty() {
        warnings.push(
            "No whole-disk devices were exposed through /dev/disk*. Running in a sandboxed or restricted environment can hide disks."
                .to_string(),
        );
    }
    Ok(Discovery {
        devices,
        warnings,
        platform: PlatformKind::MacOs,
    })
}
