//! Linux storage discovery through sysfs and `/proc`.
//!
//! ONYX avoids shelling out to `lsblk` or `udisksctl`: it reads the kernel's
//! sysfs view directly, which is available without privileges and gives us the
//! stable device topology needed to identify system disks safely.

use crate::platform::{BusType, Device, DeviceId, Discovery, PlatformError, PlatformKind, Volume};
use std::collections::{BTreeSet, HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};

const SECTOR: u64 = 512;

// ---------------------------------------------------------------------------
// /proc parsing
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct MountEntry {
    pub major: u32,
    pub minor: u32,
    pub mount_point: String,
    pub fs_type: String,
    pub source: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct SwapEntry {
    pub path: String,
}

/// Decode the octal escapes used in `/proc/self/mountinfo` (`\040` for space,
/// `\011` tab, `\012` newline, `\134` backslash).
pub(crate) fn decode_octal(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'\\'
            && i + 3 < bytes.len()
            && bytes[i + 1..i + 4]
                .iter()
                .all(|b| (b'0'..=b'7').contains(b))
        {
            let v =
                ((bytes[i + 1] - b'0') << 6) | ((bytes[i + 2] - b'0') << 3) | (bytes[i + 3] - b'0');
            out.push(v);
            i += 4;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Parse `/proc/self/mountinfo`.
pub(crate) fn parse_mountinfo(text: &str) -> Vec<MountEntry> {
    let mut out = Vec::new();
    for line in text.lines() {
        let mut it = line.split(' ');
        let (_id, _parent, mm, _root, mount_point, _opts) = match (
            it.next(),
            it.next(),
            it.next(),
            it.next(),
            it.next(),
            it.next(),
        ) {
            (Some(a), Some(b), Some(c), Some(d), Some(e), Some(f)) => (a, b, c, d, e, f),
            _ => continue,
        };
        let Some((major, minor)) = mm.split_once(':') else {
            continue;
        };
        let (Ok(major), Ok(minor)) = (major.parse::<u32>(), minor.parse::<u32>()) else {
            continue;
        };
        // Skip optional fields up to the "-" separator.
        let mut sep = None;
        for field in it.by_ref() {
            if field == "-" {
                sep = Some(());
                break;
            }
        }
        if sep.is_none() {
            continue;
        }
        let (Some(fs_type), Some(source)) = (it.next(), it.next()) else {
            continue;
        };
        out.push(MountEntry {
            major,
            minor,
            mount_point: decode_octal(mount_point),
            fs_type: fs_type.to_string(),
            source: decode_octal(source),
        });
    }
    out
}

/// Parse `/proc/swaps`.
pub(crate) fn parse_swaps(text: &str) -> Vec<SwapEntry> {
    let mut out = Vec::new();
    for line in text.lines().skip(1) {
        if let Some(path) = line.split_whitespace().next() {
            if !path.is_empty() {
                out.push(SwapEntry {
                    path: path.to_string(),
                });
            }
        }
    }
    out
}

// ---------------------------------------------------------------------------
// sysfs helpers
// ---------------------------------------------------------------------------

fn read_trim(path: impl AsRef<Path>) -> Option<String> {
    let s = fs::read_to_string(path.as_ref()).ok()?;
    let s = s.trim();
    if s.is_empty() {
        None
    } else {
        Some(s.to_string())
    }
}

fn read_u64(path: impl AsRef<Path>) -> Option<u64> {
    read_trim(path)?.parse().ok()
}

fn read_dev_numbers(path: impl AsRef<Path>) -> Option<(u32, u32)> {
    let s = read_trim(path)?;
    let (maj, min) = s.split_once(':')?;
    Some((maj.parse().ok()?, min.parse().ok()?))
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

/// Classify the bus from the canonical sysfs path and kernel name.
pub(crate) fn classify_bus(canonical: &Path, name: &str) -> BusType {
    let s = canonical.to_string_lossy();
    if s.contains("/usb") {
        BusType::Usb
    } else if s.contains("/thunderbolt") {
        BusType::Thunderbolt
    } else if s.contains("/mmc") || name.starts_with("mmcblk") {
        BusType::SdCard
    } else if s.contains("/nvme") || name.starts_with("nvme") {
        BusType::Nvme
    } else if s.contains("/virtio") || name.starts_with("vd") || name.starts_with("xvd") {
        BusType::Virtual
    } else if s.contains("/sas") || s.contains("/sas_") {
        BusType::Sas
    } else if s.contains("/ata") || name.starts_with("sd") || name.starts_with("hd") {
        BusType::Sata
    } else {
        BusType::Unknown
    }
}

/// Parse the kernel's USB `speed` attribute (Mbps, possibly decimal).
pub(crate) fn parse_usb_speed_mbps(text: &str) -> Option<u32> {
    let value: f64 = text.trim().parse().ok()?;
    if !value.is_finite() || value <= 0.0 {
        return None;
    }
    Some(value.round() as u32)
}

/// Walk up from a block device's sysfs path to the USB interface/device and
/// read the negotiated link speed. Returns `None` for non-USB buses.
fn usb_link_speed_mbps(canonical: &Path, bus: BusType) -> Option<u32> {
    if bus != BusType::Usb {
        return None;
    }
    canonical
        .ancestors()
        .filter_map(|dir| read_trim(dir.join("speed")))
        .find_map(|text| parse_usb_speed_mbps(&text))
}

fn is_whole_disk_sysfs(canonical: &Path, name: &str) -> bool {
    let link = Path::new("/sys/block").join(name);
    fs::canonicalize(link)
        .map(|target| target == canonical)
        .unwrap_or(false)
}

/// Return the whole-disk name if `canonical` is a whole disk or a partition
/// inside `/sys/devices/...`. On modern kernels partitions resolve to
/// `<disk-dir>/<part>` with no `/block/` path segment, so we confirm against
/// the real `/sys/block` symlinks rather than string-matching the path.
pub(crate) fn disk_name_from_sysfs(canonical: &Path) -> Option<String> {
    if canonical.join("partition").exists() {
        let parent = canonical.parent()?;
        let name = parent.file_name()?.to_str()?;
        if is_candidate_disk(name) && is_whole_disk_sysfs(parent, name) {
            return Some(name.to_string());
        }
        return None;
    }
    let name = canonical.file_name()?.to_str()?;
    if is_candidate_disk(name) && is_whole_disk_sysfs(canonical, name) {
        return Some(name.to_string());
    }
    None
}

/// Resolve a block device (partition, DM device, MD array, …) to the set of
/// physical whole-disk names backing it.
pub(crate) fn physical_disks_for(major: u32, minor: u32) -> BTreeSet<String> {
    let mut out = BTreeSet::new();
    let start = PathBuf::from(format!("/sys/dev/block/{major}:{minor}"));
    let Ok(canon) = fs::canonicalize(start) else {
        return out;
    };
    let mut seen: HashSet<PathBuf> = HashSet::new();
    let mut stack = vec![canon];
    while let Some(path) = stack.pop() {
        if !seen.insert(path.clone()) {
            continue;
        }
        if let Some(disk) = disk_name_from_sysfs(&path) {
            out.insert(disk);
            continue;
        }
        // Virtual devices (dm, md, …) expose their backing devices in `slaves`.
        if let Ok(entries) = fs::read_dir(path.join("slaves")) {
            for entry in entries.flatten() {
                if let Ok(target) = fs::canonicalize(entry.path()) {
                    stack.push(target);
                }
            }
        }
    }
    out
}

fn is_critical_mount(mount_point: &str) -> bool {
    mount_point == "/"
        || mount_point == "/boot"
        || mount_point.starts_with("/boot/")
        || mount_point == "/efi"
        || mount_point == "/usr"
        || mount_point == "/var"
        || mount_point == "/home"
}

/// Whole disks that back the running system's critical filesystems or active
/// swap. These are protected from flashing even if they look removable (e.g. a
/// live USB system).
pub(crate) fn system_disks(mounts: &[MountEntry], swaps: &[SwapEntry]) -> HashMap<String, String> {
    let mut protected = HashMap::new();
    for m in mounts {
        if is_critical_mount(&m.mount_point) {
            for disk in physical_disks_for(m.major, m.minor) {
                protected.entry(disk).or_insert_with(|| {
                    format!("contains the mounted filesystem at {}", m.mount_point)
                });
            }
        }
    }
    for s in swaps {
        // /proc/swaps uses /dev/... paths; resolve through /sys/class/block.
        let name = s.path.rsplit('/').next().unwrap_or("");
        if name.is_empty() {
            continue;
        }
        if let Some((maj, min)) = read_dev_numbers(format!("/sys/class/block/{name}/dev")) {
            for disk in physical_disks_for(maj, min) {
                protected
                    .entry(disk)
                    .or_insert_with(|| format!("provides active swap ({})", s.path));
            }
        }
    }
    protected
}

fn is_candidate_disk(name: &str) -> bool {
    const SKIP_PREFIXES: &[&str] = &[
        "loop", "ram", "zram", "sr", "fd", "dm-", "md", "nbd", "rbd", "mtdblock", "nullb", "ublk",
        "zram",
    ];
    if SKIP_PREFIXES.iter().any(|p| name.starts_with(p)) {
        return false;
    }
    ["sd", "nvme", "mmcblk", "vd", "xvd", "hd"]
        .iter()
        .any(|p| name.starts_with(p))
}

fn labels_by_path() -> HashMap<String, String> {
    let mut out = HashMap::new();
    if let Ok(entries) = fs::read_dir("/dev/disk/by-label") {
        for entry in entries.flatten() {
            let label = entry.file_name().to_string_lossy().replace("\\x20", " ");
            if let Ok(target) = fs::canonicalize(entry.path()) {
                out.insert(target.to_string_lossy().into_owned(), label);
            }
        }
    }
    out
}

fn first_nonempty(candidates: &[Option<String>]) -> Option<String> {
    candidates.iter().flatten().find(|s| !s.is_empty()).cloned()
}

fn collect_volumes(
    name: &str,
    disk_path: &str,
    mounts: &HashMap<(u32, u32), Vec<MountEntry>>,
    swap_paths: &HashSet<String>,
    labels: &HashMap<String, String>,
) -> Vec<Volume> {
    let mut volumes = Vec::new();
    let block_dir = Path::new("/sys/block").join(name);
    let mut part_names: Vec<String> = Vec::new();
    if let Ok(entries) = fs::read_dir(&block_dir) {
        for entry in entries.flatten() {
            let part = entry.file_name().to_string_lossy().into_owned();
            if part != name && entry.path().join("partition").exists() {
                part_names.push(part);
            }
        }
    }
    part_names.sort();
    // Add the whole disk itself if it is mounted or used as swap directly.
    part_names.push(name.to_string());

    for part in part_names {
        let part_path = format!("/dev/{part}");
        let Some((maj, min)) = read_dev_numbers(format!("/sys/class/block/{part}/dev")) else {
            continue;
        };
        let mounted_list = mounts.get(&(maj, min));
        let is_swap = swap_paths.contains(&part_path);
        let mounted = mounted_list.map(|m| !m.is_empty()).unwrap_or(false) || is_swap;
        if !mounted && part != name {
            // Still list unmounted partitions? They don't need action and add
            // noise, so only list partitions that are mounted or swap.
            continue;
        }
        if part == name && !mounted {
            continue;
        }
        let mountpoint = mounted_list
            .and_then(|m| m.first())
            .map(|m| m.mount_point.clone());
        let fs_type = mounted_list
            .and_then(|m| m.first())
            .map(|m| m.fs_type.clone());
        let label = labels.get(&part_path).cloned();
        let _ = disk_path;
        volumes.push(Volume {
            name: part,
            path: part_path,
            mountpoint,
            fs_type,
            label,
            is_swap,
            mounted,
        });
    }
    volumes
}

fn device_from_sysfs(
    name: &str,
    mounts: &HashMap<(u32, u32), Vec<MountEntry>>,
    swaps: &HashSet<String>,
    protected: &HashMap<String, String>,
    labels: &HashMap<String, String>,
) -> Option<Device> {
    let block = Path::new("/sys/block").join(name);
    let size = read_u64(block.join("size"))?.checked_mul(SECTOR)?;
    if size == 0 {
        return None;
    }
    let removable = read_trim(block.join("removable")).as_deref() == Some("1");
    let read_only = read_trim(block.join("ro")).as_deref() == Some("1");
    let canonical = fs::canonicalize(&block).unwrap_or_else(|_| block.clone());
    let bus = classify_bus(&canonical, name);
    let link_speed_mbps = usb_link_speed_mbps(&canonical, bus);

    let dev_dir = block.join("device");
    let vendor = read_trim(dev_dir.join("vendor"));
    let model = first_nonempty(&[
        read_trim(dev_dir.join("model")),
        read_trim(dev_dir.join("name")),
        Some(name.to_string()),
    ])
    .unwrap_or_else(|| "Storage device".to_string());

    let serial = first_nonempty(&[
        read_trim(dev_dir.join("serial")),
        read_trim(dev_dir.join("../serial")),
        read_trim(block.join("serial")),
    ])
    .and_then(sanitize_id);
    let wwn = first_nonempty(&[
        read_trim(block.join("wwid")),
        read_trim(dev_dir.join("wwid")),
        read_trim(dev_dir.join("wwn")),
    ])
    .and_then(sanitize_id);

    let path = format!("/dev/{name}");
    let key = if let Some(serial) = &serial {
        format!("serial:{serial}")
    } else if let Some(wwn) = &wwn {
        format!("wwn:{wwn}")
    } else {
        format!("path:{path}:{size}:{model}")
    };
    let identity_strong = serial.is_some() || wwn.is_some();

    let volumes = collect_volumes(name, &path, mounts, swaps, labels);
    let (is_system, system_reason) = match protected.get(name) {
        Some(reason) => (true, Some(reason.clone())),
        None => (false, None),
    };

    let display_name = if bus == BusType::Usb && model == "Storage device" {
        "USB storage device".to_string()
    } else {
        model.clone()
    };

    Some(Device {
        id: DeviceId {
            key,
            path,
            size,
            serial: serial.clone(),
            wwn,
        },
        name: display_name,
        model,
        vendor,
        serial,
        size_bytes: size,
        removable,
        bus,
        link_speed_mbps,
        is_system,
        system_reason,
        read_only,
        volumes,
        platform: PlatformKind::Linux,
        identity_strong,
    })
}

/// Discover whole-disk devices visible in sysfs.
pub fn discover() -> Result<Discovery, PlatformError> {
    let entries = fs::read_dir("/sys/block").map_err(|e| PlatformError::Discovery {
        message: format!("cannot read /sys/block: {e}"),
    })?;

    let mounts_text = fs::read_to_string("/proc/self/mountinfo").unwrap_or_default();
    let swaps_text = fs::read_to_string("/proc/swaps").unwrap_or_default();
    let mount_list = parse_mountinfo(&mounts_text);
    let swap_list = parse_swaps(&swaps_text);

    let mut mounts_by_dev: HashMap<(u32, u32), Vec<MountEntry>> = HashMap::new();
    for m in &mount_list {
        mounts_by_dev
            .entry((m.major, m.minor))
            .or_default()
            .push(m.clone());
    }
    let swap_paths: HashSet<String> = swap_list.iter().map(|s| s.path.clone()).collect();
    let protected = system_disks(&mount_list, &swap_list);
    let labels = labels_by_path();

    let mut devices = Vec::new();
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        if !is_candidate_disk(&name) {
            continue;
        }
        if let Some(dev) =
            device_from_sysfs(&name, &mounts_by_dev, &swap_paths, &protected, &labels)
        {
            devices.push(dev);
        }
    }
    devices.sort_by(|a, b| a.id.path.cmp(&b.id.path));

    let mut warnings = Vec::new();
    if devices.is_empty() {
        warnings.push(
            "No whole-disk devices were found in /sys/block. Running inside a restricted \
             container or sandbox can hide devices."
                .to_string(),
        );
    }

    Ok(Discovery {
        devices,
        warnings,
        platform: PlatformKind::Linux,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const MOUNTINFO: &str = "\
36 35 98:0 / / rw,relatime shared:1 - ext4 /dev/sda2 rw,errors=remount-ro
37 36 8:1 / /boot rw,relatime shared:2 - vfat /dev/sda1 rw
38 36 253:0 / /home rw shared:3 - xfs /dev/mapper/vg-home rw
39 36 0:42 / /run/user/1000 rw shared:4 - tmpfs tmpfs rw
40 36 8:17 / /run/media/user/My\\040Drive rw shared:5 - vfat /dev/sdb1 rw
41 36 8:33 / /run/media/user/\\134weird rw shared:6 - ntfs /dev/sdc1 rw
";

    #[test]
    fn mountinfo_parser_handles_optional_fields_and_escapes() {
        let mounts = parse_mountinfo(MOUNTINFO);
        assert_eq!(mounts.len(), 6);
        assert_eq!(mounts[0].mount_point, "/");
        assert_eq!(mounts[0].fs_type, "ext4");
        assert_eq!(mounts[0].source, "/dev/sda2");
        assert_eq!((mounts[0].major, mounts[0].minor), (98, 0));
        assert_eq!(mounts[4].mount_point, "/run/media/user/My Drive");
        assert_eq!(mounts[5].mount_point, "/run/media/user/\\weird");
    }

    #[test]
    fn mountinfo_parser_ignores_malformed_lines() {
        let mounts = parse_mountinfo("garbage\n1 2 notmajor:minor / / rw - ext4 /dev/sda1\n");
        assert!(mounts.is_empty());
    }

    #[test]
    fn swaps_parser_skips_header() {
        let swaps = parse_swaps(
            "Filename\t\t\t\tType\t\tSize\t\tUsed\t\tPriority\n/dev/sda3 partition\t\t8388604\t0\t-2\n",
        );
        assert_eq!(swaps.len(), 1);
        assert_eq!(swaps[0].path, "/dev/sda3");
    }

    #[test]
    fn decode_octal_handles_common_escapes() {
        assert_eq!(decode_octal("My\\040Drive"), "My Drive");
        assert_eq!(decode_octal("a\\011b\\012c"), "a\tb\nc");
        assert_eq!(decode_octal("plain"), "plain");
        assert_eq!(decode_octal("\\134"), "\\");
    }

    #[test]
    fn bus_classification_prefers_usb_and_thunderbolt() {
        let usb = Path::new(
            "/sys/devices/pci0000:00/0000:00:14.0/usb1/1-1/1-1:1.0/host6/target6:0:0/6:0:0:0/block/sdb",
        );
        assert_eq!(classify_bus(usb, "sdb"), BusType::Usb);

        let tb = Path::new(
            "/sys/devices/pci0000:00/0000:00:1c.0/0000:03:00.0/thunderbolt/domain0/0-0/0-0:1.0/nvme/nvme0/block/nvme0n1",
        );
        assert_eq!(classify_bus(tb, "nvme0n1"), BusType::Thunderbolt);

        let nvme =
            Path::new("/sys/devices/pci0000:00/0000:00:1d.0/0000:04:00.0/nvme/nvme0/block/nvme0n1");
        assert_eq!(classify_bus(nvme, "nvme0n1"), BusType::Nvme);

        let ata = Path::new(
            "/sys/devices/pci0000:00/0000:00:17.0/ata1/host0/target0:0:0/0:0:0:0/block/sda",
        );
        assert_eq!(classify_bus(ata, "sda"), BusType::Sata);

        let mmc =
            Path::new("/sys/devices/platform/fe330000.mmc/mmc_host/mmc0/mmc0:0001/block/mmcblk0");
        assert_eq!(classify_bus(mmc, "mmcblk0"), BusType::SdCard);

        let virt = Path::new("/sys/devices/pci0000:00/0000:00:06.0/virtio0/block/vda");
        assert_eq!(classify_bus(virt, "vda"), BusType::Virtual);
    }

    #[test]
    fn parses_usb_link_speed_attributes() {
        assert_eq!(parse_usb_speed_mbps("480\n"), Some(480));
        assert_eq!(parse_usb_speed_mbps("5000"), Some(5000));
        assert_eq!(parse_usb_speed_mbps("1.5"), Some(2));
        assert_eq!(parse_usb_speed_mbps("0"), None);
        assert_eq!(parse_usb_speed_mbps("-1"), None);
        assert_eq!(parse_usb_speed_mbps("unknown"), None);
    }

    #[test]
    fn candidate_filter_excludes_virtual_and_optical_disks() {
        for good in ["sda", "sdb", "nvme0n1", "mmcblk0", "vda", "xvdq", "hda"] {
            assert!(is_candidate_disk(good), "{good}");
        }
        for bad in [
            "loop0", "ram0", "zram0", "sr0", "dm-0", "md0", "nbd0", "rbd0", "fd0",
        ] {
            assert!(!is_candidate_disk(bad), "{bad}");
        }
    }

    #[test]
    fn disk_name_from_sysfs_extracts_whole_disk() {
        assert_eq!(
            disk_name_from_sysfs(Path::new("/sys/devices/pci/block/sdnotreal/sdnotreal1")),
            None
        );
        assert_eq!(
            disk_name_from_sysfs(Path::new("/sys/devices/virtual/block/dm-0")),
            None
        );
        assert_eq!(
            disk_name_from_sysfs(Path::new("/sys/devices/virtual/block/loop0")),
            None
        );
        assert_eq!(disk_name_from_sysfs(Path::new("/not/sysfs")), None);
    }

    #[test]
    fn sanitize_ids_strips_controls_and_limits_length() {
        assert_eq!(sanitize_id("  ABC\x01DEF \n".into()), Some("ABCDEF".into()));
        assert_eq!(sanitize_id("   ".into()), None);
        assert_eq!(sanitize_id("x".repeat(300).into()).unwrap().len(), 128);
    }

    #[test]
    fn critical_mounts_are_broad_but_not_everything() {
        assert!(is_critical_mount("/"));
        assert!(is_critical_mount("/boot"));
        assert!(is_critical_mount("/boot/efi"));
        assert!(is_critical_mount("/home"));
        assert!(is_critical_mount("/var"));
        assert!(!is_critical_mount("/run/media/user/USB"));
        assert!(!is_critical_mount("/mnt/data"));
    }
}
