//! Windows storage discovery via SetupAPI, storage IOCTLs and volume extents.
//!
//! The disk interface class gives us the devices the PnP manager knows about;
//! the duplicate probing pass over `\\.\PhysicalDriveN` is a fallback for
//! virtual or unusual devices that the class enumerator does not expose.

use super::util::{
    Aligned, OwnedHandle, from_wide, ioctl_bytes, last_error_code, struct_bytes, to_wide,
    try_open_query, wide_ptr_to_string,
};
use crate::platform::{BusType, Device, DeviceId, Discovery, PlatformError, PlatformKind, Volume};
use std::collections::{BTreeSet, HashMap};
use std::mem::size_of;
use std::ptr;
use windows_sys::Win32::Devices::DeviceAndDriverInstallation::{
    DIGCF_DEVICEINTERFACE, DIGCF_PRESENT, HDEVINFO, SP_DEVICE_INTERFACE_DATA,
    SP_DEVICE_INTERFACE_DETAIL_DATA_W, SetupDiDestroyDeviceInfoList, SetupDiEnumDeviceInterfaces,
    SetupDiGetClassDevsW, SetupDiGetDeviceInterfaceDetailW,
};
use windows_sys::Win32::Foundation::{ERROR_NO_MORE_ITEMS, HANDLE, INVALID_HANDLE_VALUE};
use windows_sys::Win32::Storage::FileSystem::{
    BusTypeAta, BusTypeAtapi, BusTypeFileBackedVirtual, BusTypeMmc, BusTypeNvme, BusTypeSas,
    BusTypeSata, BusTypeScsi, BusTypeSd, BusTypeUsb, BusTypeVirtual, GetLogicalDriveStringsW,
    GetVolumeInformationW, IOCTL_VOLUME_GET_VOLUME_DISK_EXTENTS,
};
use windows_sys::Win32::System::Ioctl::{
    DISK_EXTENT, GET_LENGTH_INFORMATION, GUID_DEVINTERFACE_DISK, IOCTL_DISK_GET_LENGTH_INFO,
    IOCTL_DISK_IS_WRITABLE, IOCTL_STORAGE_GET_DEVICE_NUMBER, IOCTL_STORAGE_GET_HOTPLUG_INFO,
    IOCTL_STORAGE_QUERY_PROPERTY, PropertyStandardQuery, STORAGE_DEVICE_DESCRIPTOR,
    STORAGE_DEVICE_NUMBER, STORAGE_HOTPLUG_INFO, STORAGE_PROPERTY_QUERY, StorageDeviceProperty,
    VOLUME_DISK_EXTENTS,
};

fn detail_struct_size() -> u32 {
    // sizeof(SP_DEVICE_INTERFACE_DETAIL_DATA_W): 8 on 64-bit, 6 on 32-bit W.
    if cfg!(target_pointer_width = "64") {
        8
    } else {
        6
    }
}

/// Enumerate disk interface paths through SetupAPI.
fn setupapi_disk_interfaces() -> (Vec<String>, Option<String>) {
    let mut paths = Vec::new();
    // SAFETY: all pointers and flags follow the SetupAPI contract; the info
    // set is destroyed before returning.
    unsafe {
        let devs: HDEVINFO = SetupDiGetClassDevsW(
            &GUID_DEVINTERFACE_DISK,
            ptr::null(),
            ptr::null_mut(),
            DIGCF_PRESENT | DIGCF_DEVICEINTERFACE,
        );
        if devs == INVALID_HANDLE_VALUE as HDEVINFO {
            return (
                paths,
                Some(format!(
                    "SetupAPI disk enumeration failed (error {}); using direct drive probing.",
                    last_error_code()
                )),
            );
        }
        let mut index = 0u32;
        loop {
            let mut iface: SP_DEVICE_INTERFACE_DATA = std::mem::zeroed();
            iface.cbSize = size_of::<SP_DEVICE_INTERFACE_DATA>() as u32;
            let ok = SetupDiEnumDeviceInterfaces(
                devs,
                ptr::null(),
                &GUID_DEVINTERFACE_DISK,
                index,
                &mut iface,
            );
            if ok == 0 {
                if last_error_code() != ERROR_NO_MORE_ITEMS {
                    // Stop on unexpected errors, but keep what was enumerated.
                }
                break;
            }
            index += 1;

            let mut required = 0u32;
            let _ = SetupDiGetDeviceInterfaceDetailW(
                devs,
                &iface,
                ptr::null_mut(),
                0,
                &mut required,
                ptr::null_mut(),
            );
            if required < 8 {
                continue;
            }
            let words = (required as usize).div_ceil(4);
            let mut buffer = vec![0u32; words];
            let detail = buffer.as_mut_ptr() as *mut SP_DEVICE_INTERFACE_DETAIL_DATA_W;
            (*detail).cbSize = detail_struct_size();
            let ok = SetupDiGetDeviceInterfaceDetailW(
                devs,
                &iface,
                detail,
                required,
                ptr::null_mut(),
                ptr::null_mut(),
            );
            if ok != 0 {
                // DevicePath starts immediately after the 4-byte cbSize field.
                let path_ptr = (buffer.as_ptr() as *const u8).add(4) as *const u16;
                let path = wide_ptr_to_string(path_ptr);
                if !path.is_empty() {
                    paths.push(path);
                }
            }
        }
        SetupDiDestroyDeviceInfoList(devs);
    }
    (paths, None)
}

#[allow(non_upper_case_globals)]
fn map_bus(bus: i32) -> BusType {
    match bus {
        BusTypeUsb => BusType::Usb,
        BusTypeNvme => BusType::Nvme,
        BusTypeSd | BusTypeMmc => BusType::SdCard,
        BusTypeSata | BusTypeAta | BusTypeAtapi | BusTypeScsi => BusType::Sata,
        BusTypeSas => BusType::Sas,
        BusTypeVirtual | BusTypeFileBackedVirtual => BusType::Virtual,
        _ => BusType::Unknown,
    }
}

fn read_ascii_field(buf: &[u8], offset: u32) -> Option<String> {
    if offset == 0 || offset as usize >= buf.len() {
        return None;
    }
    let tail = &buf[offset as usize..];
    let end = tail.iter().position(|b| *b == 0).unwrap_or(tail.len());
    let text = String::from_utf8_lossy(&tail[..end]);
    let cleaned: String = text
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

struct DiskInfo {
    path: String,
    size: u64,
    model: String,
    vendor: Option<String>,
    serial: Option<String>,
    bus: BusType,
    removable: bool,
    read_only: bool,
}

fn query_descriptor(
    handle: HANDLE,
) -> Option<(String, Option<String>, Option<String>, BusType, bool)> {
    let mut query = STORAGE_PROPERTY_QUERY::default();
    query.PropertyId = StorageDeviceProperty;
    query.QueryType = PropertyStandardQuery;
    let mut out = Aligned::<8192>::zeroed();
    // SAFETY: query is a plain repr(C) struct with no uninitialised padding
    // after default(), and out is 8-byte aligned and large enough.
    let input = unsafe { struct_bytes(&query) };
    let _ = ioctl_bytes(handle, IOCTL_STORAGE_QUERY_PROPERTY, input, &mut out.0).ok()?;
    let desc = out.0.as_ptr() as *const STORAGE_DEVICE_DESCRIPTOR;
    // SAFETY: descriptor header is valid for the returned output buffer.
    let (vendor_off, product_off, serial_off, bus, removable) = unsafe {
        (
            (*desc).VendorIdOffset,
            (*desc).ProductIdOffset,
            (*desc).SerialNumberOffset,
            (*desc).BusType,
            (*desc).RemovableMedia != 0,
        )
    };
    let vendor = read_ascii_field(&out.0, vendor_off);
    let product = read_ascii_field(&out.0, product_off).unwrap_or_else(|| "Storage device".into());
    let serial = read_ascii_field(&out.0, serial_off).and_then(sanitize_id);
    Some((product, vendor, serial, map_bus(bus), removable))
}

fn query_hotplug_removable(handle: HANDLE) -> bool {
    let mut info = STORAGE_HOTPLUG_INFO::default();
    // SAFETY: plain POD output buffer, no input.
    let bytes = unsafe {
        std::slice::from_raw_parts_mut(
            &mut info as *mut STORAGE_HOTPLUG_INFO as *mut u8,
            size_of::<STORAGE_HOTPLUG_INFO>(),
        )
    };
    match ioctl_bytes(handle, IOCTL_STORAGE_GET_HOTPLUG_INFO, &[], bytes) {
        Ok(_) => info.MediaRemovable != 0 || info.MediaHotplug != 0,
        Err(_) => false,
    }
}

fn query_size(handle: HANDLE) -> Option<u64> {
    let mut out = Aligned::<8>::zeroed();
    ioctl_bytes(handle, IOCTL_DISK_GET_LENGTH_INFO, &[], &mut out.0).ok()?;
    let len = out.0.as_ptr() as *const GET_LENGTH_INFORMATION;
    // SAFETY: aligned buffer holds GET_LENGTH_INFORMATION.
    let size = unsafe { (*len).Length };
    if size > 0 { Some(size as u64) } else { None }
}

fn query_read_only(handle: HANDLE) -> bool {
    let mut out = Aligned::<8>::zeroed();
    match ioctl_bytes(handle, IOCTL_DISK_IS_WRITABLE, &[], &mut out.0) {
        Ok(_) => false,
        Err(e) => e.raw_os_error().map(|c| c as u32) == Some(super::util::ERROR_WRITE_PROTECT),
    }
}

fn disk_number_for_interface(interface_path: &str) -> Option<u32> {
    let handle = try_open_query(interface_path)?;
    let owned = OwnedHandle::new(handle);
    let mut out = Aligned::<32>::zeroed();
    ioctl_bytes(
        owned.raw(),
        IOCTL_STORAGE_GET_DEVICE_NUMBER,
        &[],
        &mut out.0,
    )
    .ok()?;
    let num = out.0.as_ptr() as *const STORAGE_DEVICE_NUMBER;
    // SAFETY: aligned buffer holds STORAGE_DEVICE_NUMBER.
    let (device_type, number, partition) = unsafe {
        (
            (*num).DeviceType,
            (*num).DeviceNumber,
            (*num).PartitionNumber,
        )
    };
    // FILE_DEVICE_DISK == 7, partition 0 means the whole disk.
    if device_type == 7 && partition == 0 {
        Some(number)
    } else {
        None
    }
}

fn probe_disk(number: u32) -> Option<DiskInfo> {
    let path = format!(r"\\.\PhysicalDrive{number}");
    let handle = try_open_query(&path)?;
    let owned = OwnedHandle::new(handle);
    let raw = owned.raw();

    // Verify the path really refers to this whole disk.
    let mut num_out = Aligned::<32>::zeroed();
    ioctl_bytes(raw, IOCTL_STORAGE_GET_DEVICE_NUMBER, &[], &mut num_out.0).ok()?;
    let num = num_out.0.as_ptr() as *const STORAGE_DEVICE_NUMBER;
    // SAFETY: aligned output buffer.
    let (device_type, device_number, partition) = unsafe {
        (
            (*num).DeviceType,
            (*num).DeviceNumber,
            (*num).PartitionNumber,
        )
    };
    if device_type != 7 || device_number != number || partition != 0 {
        return None;
    }

    let size = query_size(raw)?;
    let (model, vendor, serial, bus, desc_removable) = query_descriptor(raw)?;
    let hotplug = query_hotplug_removable(raw);
    let read_only = query_read_only(raw);
    let removable = desc_removable || hotplug || matches!(bus, BusType::Usb | BusType::SdCard);

    Some(DiskInfo {
        path,
        size,
        model,
        vendor,
        serial,
        bus,
        removable,
        read_only,
    })
}

/// Drive letters backing the running Windows installation.
fn system_drive_letters() -> BTreeSet<char> {
    let mut letters = BTreeSet::new();
    for key in ["SystemRoot", "SystemDrive", "windir"] {
        if let Ok(value) = std::env::var(key) {
            if let Some(first) = value.chars().find(|c| c.is_ascii_alphabetic()) {
                letters.insert(first.to_ascii_uppercase());
            }
        }
    }
    if letters.is_empty() {
        letters.insert('C');
    }
    letters
}

struct VolumeScan {
    by_disk: HashMap<u32, Vec<Volume>>,
    system_disks: HashMap<u32, String>,
}

fn volume_disk_extents(volume_device: &str) -> Vec<u32> {
    let Some(handle) = try_open_query(volume_device) else {
        return Vec::new();
    };
    let owned = OwnedHandle::new(handle);
    let mut out = Aligned::<2048>::zeroed();
    if ioctl_bytes(
        owned.raw(),
        IOCTL_VOLUME_GET_VOLUME_DISK_EXTENTS,
        &[],
        &mut out.0,
    )
    .is_err()
    {
        return Vec::new();
    }
    let header = out.0.as_ptr() as *const VOLUME_DISK_EXTENTS;
    // SAFETY: aligned output buffer; extent count is bounded by buffer size.
    let count = unsafe { (*header).NumberOfDiskExtents as usize };
    let max_extents = (out.0.len() - 8) / size_of::<DISK_EXTENT>();
    let mut disks = Vec::new();
    let extents_ptr = unsafe { ptr::addr_of!((*header).Extents) as *const DISK_EXTENT };
    for i in 0..count.min(max_extents) {
        // SAFETY: i is within the returned extent count and the buffer.
        let disk = unsafe { (*extents_ptr.add(i)).DiskNumber };
        if !disks.contains(&disk) {
            disks.push(disk);
        }
    }
    disks
}

fn scan_volumes() -> VolumeScan {
    let system_letters = system_drive_letters();
    let mut by_disk: HashMap<u32, Vec<Volume>> = HashMap::new();
    let mut system_disks: HashMap<u32, String> = HashMap::new();

    let mut buffer = vec![0u16; 1024];
    // SAFETY: valid output buffer.
    let chars =
        unsafe { GetLogicalDriveStringsW(buffer.len() as u32, buffer.as_mut_ptr()) } as usize;
    if chars == 0 {
        return VolumeScan {
            by_disk,
            system_disks,
        };
    }
    let roots: Vec<String> = buffer[..chars.min(buffer.len())]
        .split(|c| *c == 0)
        .filter(|part| !part.is_empty())
        .map(|part| from_wide(part))
        .collect();

    for root in roots {
        let Some(letter) = root.chars().next().filter(|c| c.is_ascii_alphabetic()) else {
            continue;
        };
        let letter_upper = letter.to_ascii_uppercase();
        let volume_device = format!(r"\\.\{letter_upper}:");
        let disks = volume_disk_extents(&volume_device);
        if disks.is_empty() {
            continue;
        }

        let root_wide = to_wide(&root);
        let mut label_buf = vec![0u16; 261];
        let mut fs_buf = vec![0u16; 261];
        // SAFETY: all buffers are valid and sized; optional out-pointers null.
        let ok = unsafe {
            GetVolumeInformationW(
                root_wide.as_ptr(),
                label_buf.as_mut_ptr(),
                label_buf.len() as u32,
                ptr::null_mut(),
                ptr::null_mut(),
                ptr::null_mut(),
                fs_buf.as_mut_ptr(),
                fs_buf.len() as u32,
            )
        };
        let (label, fs_type) = if ok != 0 {
            let label = from_wide(&label_buf);
            let fs = from_wide(&fs_buf);
            (
                if label.is_empty() { None } else { Some(label) },
                if fs.is_empty() { None } else { Some(fs) },
            )
        } else {
            (None, None)
        };

        let volume = Volume {
            name: format!("{letter_upper}:"),
            path: volume_device,
            mountpoint: Some(root.clone()),
            fs_type,
            label,
            is_swap: false,
            mounted: true,
        };
        for disk in &disks {
            by_disk.entry(*disk).or_default().push(volume.clone());
            if system_letters.contains(&letter_upper) {
                system_disks.entry(*disk).or_insert_with(|| {
                    format!("contains the running Windows installation ({})", root)
                });
            }
        }
    }
    VolumeScan {
        by_disk,
        system_disks,
    }
}

/// Discover whole-disk devices on Windows.
pub fn discover() -> Result<Discovery, PlatformError> {
    let mut warnings = Vec::new();
    let (interfaces, setup_warning) = setupapi_disk_interfaces();
    if let Some(w) = setup_warning {
        warnings.push(w);
    }

    let mut numbers = BTreeSet::new();
    for interface in &interfaces {
        if let Some(n) = disk_number_for_interface(interface) {
            numbers.insert(n);
        }
    }
    // Fallback/verification probing of standard physical drive paths.
    for n in 0..=63u32 {
        numbers.insert(n);
    }

    let volumes = scan_volumes();
    let mut devices = Vec::new();
    for n in numbers {
        let Some(info) = probe_disk(n) else {
            continue;
        };
        let system_reason = volumes.system_disks.get(&n).cloned();
        let is_system = system_reason.is_some();
        let key = if let Some(serial) = &info.serial {
            format!("serial:{serial}")
        } else {
            format!("path:{}:{}:{}", info.path, info.size, info.model)
        };
        let identity_strong = info.serial.is_some();
        let display_name = if info.model.trim().is_empty() {
            "Storage device".to_string()
        } else {
            info.model.clone()
        };
        devices.push(Device {
            id: DeviceId {
                key,
                path: info.path,
                size: info.size,
                serial: info.serial.clone(),
                wwn: None,
            },
            name: display_name,
            model: info.model,
            vendor: info.vendor,
            serial: info.serial,
            size_bytes: info.size,
            removable: info.removable,
            bus: info.bus,
            link_speed_mbps: None,
            is_system,
            system_reason,
            read_only: info.read_only,
            volumes: volumes.by_disk.get(&n).cloned().unwrap_or_default(),
            platform: PlatformKind::Windows,
            identity_strong,
        });
    }
    devices.sort_by(|a, b| a.id.path.cmp(&b.id.path));
    if devices.is_empty() {
        warnings.push(
            "No physical disks were reported by Windows. Running without administrator rights can hide some storage metadata."
                .to_string(),
        );
    }

    Ok(Discovery {
        devices,
        warnings,
        platform: PlatformKind::Windows,
    })
}
