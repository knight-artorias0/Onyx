//! Image inspection: format recognition and read-only boot-structure analysis.
//!
//! ONYX writes images raw, so inspection is strictly read-only and never
//! rewrites partition tables. The analysis below only *reads* the first
//! megabyte to report which structures are present. It cannot prove that a
//! computer will boot from the result.

use crate::engine::errors::{EngineError, EngineResult};
use serde::{Deserialize, Serialize};
use std::fs::File;
use std::io::Read;
use std::path::{Path, PathBuf};

/// Bytes read from the start of an image for inspection. Large enough for the
/// ISO 9660 volume descriptor (32 KiB), a GPT header and the default 128-entry
/// GPT partition array (16 KiB).
pub const INSPECT_BYTES: usize = 1024 * 1024;

/// Sector size assumed when locating structures inside an image file.
pub const SECTOR: u64 = 512;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ImageFormat {
    /// ISO 9660 and/or UDF optical disc image.
    Iso,
    /// Generic disk image (often a hybrid ISO or a single-board computer image).
    Img,
    /// Raw block-for-block image.
    Raw,
}

impl ImageFormat {
    pub fn short(self) -> &'static str {
        match self {
            Self::Iso => "ISO",
            Self::Img => "IMG",
            Self::Raw => "RAW",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Iso => "ISO 9660 / UDF disc image",
            Self::Img => "Disk image",
            Self::Raw => "Raw block image",
        }
    }
}

/// Boot-related structures found by read-only inspection.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct BootInfo {
    /// Valid MBR partition table (including a protective MBR when GPT is present).
    pub mbr: bool,
    pub protective_mbr: bool,
    /// Primary GPT header ("EFI PART") found at LBA 1.
    pub gpt: bool,
    /// EFI System Partition entry found in the GPT or MBR.
    pub efi_system_partition: bool,
    /// BIOS boot partition (GPT type 21686148-…) found.
    pub bios_boot_partition: bool,
    /// Non-zero legacy boot code in the first 440 bytes (with a valid table).
    pub bios_boot_code: bool,
    /// ISO 9660 primary volume descriptor found.
    pub iso9660: bool,
    /// UDF volume recognition sequence found.
    pub udf: bool,
    /// Image carries both optical descriptors and a disk partition table.
    pub hybrid: bool,
}

impl BootInfo {
    pub fn has_any_structure(&self) -> bool {
        self.mbr || self.gpt || self.iso9660 || self.udf
    }

    /// Compact labels for UI chips, ordered from most specific to least.
    pub fn chips(&self) -> Vec<&'static str> {
        let mut chips = Vec::new();
        if self.gpt {
            chips.push("GPT");
        }
        if self.mbr {
            if self.protective_mbr && self.gpt {
                chips.push("Protective MBR");
            } else {
                chips.push("MBR");
            }
        }
        if self.efi_system_partition {
            chips.push("EFI System Partition");
        }
        if self.bios_boot_partition {
            chips.push("BIOS boot partition");
        }
        if self.bios_boot_code {
            chips.push("BIOS boot code");
        }
        if self.iso9660 {
            chips.push("ISO 9660");
        }
        if self.udf {
            chips.push("UDF");
        }
        if self.hybrid {
            chips.push("Hybrid");
        }
        chips
    }
}

#[derive(Clone, Debug)]
pub struct ImageInfo {
    pub path: PathBuf,
    pub name: String,
    pub size: u64,
    pub format: ImageFormat,
    pub boot: BootInfo,
    /// Human-readable cautions. Warnings never block flashing.
    pub warnings: Vec<String>,
    /// True when the boot analysis inspected the full GPT entry array.
    pub gpt_entries_inspected: bool,
}

impl ImageInfo {
    pub fn has_warnings(&self) -> bool {
        !self.warnings.is_empty()
    }

    /// A bounded, honest note about what ONYX can and cannot conclude.
    pub fn bootability_note(&self) -> &'static str {
        "These are read-only observations of the image's boot structures. \
         ONYX preserves them by writing raw and never rebuilds partition tables. \
         Actual bootability depends on your firmware, Secure Boot policy and hardware \
         and cannot be guaranteed by a successful write or matching checksum."
    }
}

/// Detect an image format from its leading bytes and, as a fallback, its file
/// extension.
pub fn detect_format(head: &[u8], extension: Option<&str>) -> ImageFormat {
    let boot = analyze_boot(head).boot;
    if boot.iso9660 || boot.udf {
        return ImageFormat::Iso;
    }
    match extension.map(str::to_ascii_lowercase).as_deref() {
        Some("iso") if !boot.gpt && !boot.mbr => ImageFormat::Iso,
        Some("img") => ImageFormat::Img,
        Some("raw") | Some("dd") | Some("bin") | Some("dsk") | Some("hdd") => ImageFormat::Raw,
        _ => ImageFormat::Raw,
    }
}

struct BootAnalysis {
    boot: BootInfo,
    gpt_entries_inspected: bool,
    ext4_like: bool,
    squashfs_like: bool,
    fat_boot_sector: bool,
}

/// GUIDs are stored with the first three fields little-endian.
const ESP_GUID: [u8; 16] = [
    0x28, 0x73, 0x2A, 0xC1, 0x1F, 0xF8, 0xD2, 0x11, 0xBA, 0x4B, 0x00, 0xA0, 0xC9, 0x3E, 0xC9, 0x3B,
];
const BIOS_BOOT_GUID: [u8; 16] = [
    0x48, 0x61, 0x68, 0x21, 0x49, 0x64, 0x6F, 0x6E, 0x74, 0x4E, 0x65, 0x65, 0x64, 0x45, 0x46, 0x49,
];

fn le_u32(bytes: &[u8]) -> u32 {
    u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]])
}

fn le_u64(bytes: &[u8]) -> u64 {
    u64::from_le_bytes([
        bytes[0], bytes[1], bytes[2], bytes[3], bytes[4], bytes[5], bytes[6], bytes[7],
    ])
}

/// Read-only analysis of the structures in `head`.
fn analyze_boot(head: &[u8]) -> BootAnalysis {
    let mut boot = BootInfo::default();
    let mut gpt_entries_inspected = true;
    let mut ext4_like = false;
    let mut squashfs_like = false;
    let mut fat_boot_sector = false;

    if head.len() >= 512 {
        let signature = head[510] == 0x55 && head[511] == 0xAA;

        // MBR partition table.
        let mut valid_entries = 0u32;
        for i in 0..4 {
            let off = 446 + i * 16;
            let ptype = head[off + 4];
            let sectors = le_u32(&head[off + 12..off + 16]);
            if ptype != 0 && sectors > 0 {
                valid_entries += 1;
            }
            if ptype == 0xEE {
                boot.protective_mbr = true;
            }
            if ptype == 0xEF {
                boot.efi_system_partition = true;
            }
        }
        if signature && valid_entries > 0 {
            boot.mbr = true;
            boot.bios_boot_code = head[..440].iter().any(|b| *b != 0);
        }

        // FAT boot sector heuristic (a filesystem volume, not a disk image).
        if signature && valid_entries == 0 {
            let has_fat = (head.len() >= 62 && matches!(&head[54..62], b"FAT12   " | b"FAT16   "))
                || (head.len() >= 90 && &head[82..90] == b"FAT32   ");
            fat_boot_sector = has_fat;
        }
    }

    // GPT header at LBA 1 (signature needs bytes 512..520; the full header
    // extends to byte 600).
    if head.len() >= 520 && &head[512..520] == b"EFI PART" {
        boot.gpt = true;
        if head.len() < 600 {
            gpt_entries_inspected = false;
        } else {
            let header_size = le_u32(&head[512 + 12..512 + 16]) as usize;
            let entries_lba = le_u64(&head[512 + 72..512 + 80]);
            let entry_count = le_u32(&head[512 + 80..512 + 84]);
            let entry_size = le_u32(&head[512 + 84..512 + 88]) as usize;
            let sane_header = header_size >= 92 && header_size <= 512;
            let sane_entries = entry_size >= 128
                && entry_size % 8 == 0
                && entry_size <= 4096
                && entry_count <= 4096;

            if !sane_header || !sane_entries {
                gpt_entries_inspected = false;
            } else {
                let start = entries_lba.saturating_mul(SECTOR);
                let table_len = (entry_count as usize).saturating_mul(entry_size);
                match usize::try_from(start)
                    .ok()
                    .and_then(|s| s.checked_add(table_len).map(|end| (s, end)))
                {
                    Some((s, end)) if end <= head.len() => {
                        for i in 0..entry_count as usize {
                            let entry = &head[s + i * entry_size..s + i * entry_size + 16];
                            if entry == ESP_GUID {
                                boot.efi_system_partition = true;
                            }
                            if entry == BIOS_BOOT_GUID {
                                boot.bios_boot_partition = true;
                            }
                        }
                    }
                    _ => {
                        gpt_entries_inspected = false;
                    }
                }
            }
        }
    }

    // ISO 9660 / UDF volume descriptors start at sector 16 (byte 32768).
    const VD_OFFSETS: [usize; 3] = [32768, 34816, 36864];
    for off in VD_OFFSETS {
        if head.len() >= off + 6 {
            let sig = &head[off..off + 5];
            let standard_id = &head[off + 1..off + 6];
            if (sig[0] == 0x01 || sig[0] == 0x02 || sig[0] == 0xFF || sig[0] == 0x00)
                && standard_id == b"CD001"
            {
                boot.iso9660 = true;
            }
            if sig == b"BEA01" {
                boot.udf = true;
            }
            if (sig == b"NSR02" || sig == b"NSR03") && off != 32768 {
                boot.udf = true;
            }
        }
    }

    // ext4 superblock at byte 1024 + 56.
    if head.len() >= 1082 && head[1080] == 0x53 && head[1081] == 0xEF {
        ext4_like = true;
    }
    if head.len() >= 4 && &head[..4] == b"hsqs" {
        squashfs_like = true;
    }

    boot.hybrid = (boot.iso9660 || boot.udf) && (boot.mbr || boot.gpt);

    BootAnalysis {
        boot,
        gpt_entries_inspected,
        ext4_like,
        squashfs_like,
        fat_boot_sector,
    }
}

fn extension_of(path: &Path) -> Option<String> {
    path.extension()
        .and_then(|e| e.to_str())
        .map(|s| s.to_ascii_lowercase())
}

/// Inspect an image file without modifying it.
pub fn inspect_image(path: &Path) -> EngineResult<ImageInfo> {
    let file = File::open(path).map_err(|e| EngineError::ImageOpen {
        message: format!("{}: {e}", path.display()),
        source: e,
    })?;
    let meta = file.metadata().map_err(|e| EngineError::ImageOpen {
        message: format!("{}: {e}", path.display()),
        source: e,
    })?;
    if !meta.file_type().is_file() {
        return Err(EngineError::NotRegularFile);
    }
    let size = meta.len();
    if size == 0 {
        return Err(EngineError::EmptyImage);
    }

    let want = size.min(INSPECT_BYTES as u64) as usize;
    let mut head = vec![0u8; want];
    let mut file = file;
    let mut filled = 0usize;
    while filled < want {
        match file.read(&mut head[filled..]) {
            Ok(0) => break,
            Ok(n) => filled += n,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(e) => {
                return Err(EngineError::ImageOpen {
                    message: format!("{}: {e}", path.display()),
                    source: e,
                });
            }
        }
    }
    head.truncate(filled);

    let ext = extension_of(path);
    let analysis = analyze_boot(&head);
    let format = detect_format(&head, ext.as_deref());
    let mut warnings = Vec::new();

    if let Some(ext) = ext.as_deref() {
        match (ext, format) {
            ("iso", ImageFormat::Raw | ImageFormat::Img) => warnings.push(
                "The file has an .iso extension but no ISO 9660/UDF volume descriptor was found. \
                 It may be damaged or a different format."
                    .to_string(),
            ),
            ("img" | "raw" | "dd" | "bin", ImageFormat::Iso) => warnings.push(
                "ISO 9660/UDF volume descriptors were found despite the extension. \
                 ONYX treats it as an ISO image and writes it raw."
                    .to_string(),
            ),
            _ => {}
        }
    }

    if !analysis.boot.has_any_structure() {
        warnings.push(
            "No MBR, GPT, ISO 9660 or UDF boot structure was detected. Raw images can still \
             be valid for specialized hardware, but bootability cannot be assumed."
                .to_string(),
        );
    }
    if analysis.boot.gpt && !analysis.boot.protective_mbr {
        warnings.push(
            "A GPT header was found without a protective MBR. ONYX writes the image as-is \
             and does not rebuild the partition table."
                .to_string(),
        );
    }
    if analysis.boot.gpt && !analysis.gpt_entries_inspected {
        warnings.push(
            "The GPT partition array extends beyond the inspected header window; \
             EFI System Partition detection was skipped."
                .to_string(),
        );
    }
    if analysis.boot.iso9660 && !analysis.boot.hybrid && !analysis.boot.udf {
        warnings.push(
            "This is a plain ISO 9660 image without a hybrid MBR/GPT. Many UEFI systems can \
             boot it when written raw, but legacy BIOS boot is not guaranteed."
                .to_string(),
        );
    }
    if analysis.squashfs_like {
        warnings.push(
            "This looks like a SquashFS filesystem image rather than a complete disk image. \
             It is not expected to boot on its own."
                .to_string(),
        );
    }
    if analysis.ext4_like && !analysis.boot.gpt && !analysis.boot.mbr {
        warnings.push(
            "An ext4 superblock was detected without a partition table. This looks like a \
             filesystem image, not a full disk image."
                .to_string(),
        );
    }
    if analysis.fat_boot_sector && !analysis.boot.mbr && !analysis.boot.gpt {
        warnings.push(
            "A raw FAT boot sector was detected without a partition table. This looks like \
             a filesystem volume rather than a full disk image."
                .to_string(),
        );
    }
    if size % SECTOR != 0 {
        warnings.push(
            "The image size is not a multiple of 512 bytes. It will be written exactly as-is, \
             but some firmware may reject a trailing partial sector."
                .to_string(),
        );
    }

    let name = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("image")
        .to_string();

    Ok(ImageInfo {
        path: path.to_path_buf(),
        name,
        size,
        format,
        boot: analysis.boot,
        warnings,
        gpt_entries_inspected: analysis.gpt_entries_inspected,
    })
}

/// Check whether an image fits on a target. A raw image may be smaller than the
/// device (the remaining space is simply left untouched); it may never be
/// larger.
pub fn image_fits(image_size: u64, target_size: u64) -> bool {
    image_size > 0 && target_size > 0 && image_size <= target_size
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use tempfile::tempdir;

    fn put_u32(buf: &mut [u8], off: usize, v: u32) {
        buf[off..off + 4].copy_from_slice(&v.to_le_bytes());
    }
    fn put_u64(buf: &mut [u8], off: usize, v: u64) {
        buf[off..off + 8].copy_from_slice(&v.to_le_bytes());
    }

    fn gpt_image() -> Vec<u8> {
        let mut img = vec![0u8; 128 * 512];
        // protective MBR
        img[446 + 4] = 0xEE;
        put_u32(&mut img, 446 + 12, 127);
        img[510] = 0x55;
        img[511] = 0xAA;
        img[0..4].copy_from_slice(&[0x31, 0xC0, 0x8E, 0xD8]); // some boot code
        // GPT header
        img[512..520].copy_from_slice(b"EFI PART");
        put_u32(&mut img, 512 + 12, 92);
        put_u64(&mut img, 512 + 72, 2);
        put_u32(&mut img, 512 + 80, 128);
        put_u32(&mut img, 512 + 84, 128);
        // entry 0: ESP
        let e0 = 1024;
        img[e0..e0 + 16].copy_from_slice(&ESP_GUID);
        // entry 1: BIOS boot
        let e1 = 1024 + 128;
        img[e1..e1 + 16].copy_from_slice(&BIOS_BOOT_GUID);
        img
    }

    fn iso_image() -> Vec<u8> {
        let mut img = vec![0u8; 64 * 1024];
        img[32768] = 1;
        img[32769..32774].copy_from_slice(b"CD001");
        img
    }

    fn mbr_image() -> Vec<u8> {
        let mut img = vec![0u8; 64 * 512];
        img[446 + 4] = 0x0C;
        put_u32(&mut img, 446 + 8, 2048);
        put_u32(&mut img, 446 + 12, 10_000);
        img[0] = 0xFA;
        img[510] = 0x55;
        img[511] = 0xAA;
        img
    }

    #[test]
    fn detects_iso_from_volume_descriptor() {
        let img = iso_image();
        assert_eq!(detect_format(&img, None), ImageFormat::Iso);
        let b = analyze_boot(&img);
        assert!(b.boot.iso9660);
        assert!(!b.boot.hybrid);
        assert!(!b.boot.mbr);
    }

    #[test]
    fn detects_udf_volume_recognition_sequence() {
        let mut img = vec![0u8; 80 * 1024];
        img[32768..32773].copy_from_slice(b"BEA01");
        img[34816..34821].copy_from_slice(b"NSR02");
        let b = analyze_boot(&img);
        assert!(b.boot.udf);
        assert_eq!(detect_format(&img, Some("img")), ImageFormat::Iso);
    }

    #[test]
    fn detects_gpt_esp_and_bios_boot_partition() {
        let img = gpt_image();
        let b = analyze_boot(&img);
        assert!(b.boot.gpt);
        assert!(b.boot.mbr);
        assert!(b.boot.protective_mbr);
        assert!(b.boot.efi_system_partition);
        assert!(b.boot.bios_boot_partition);
        assert!(b.boot.bios_boot_code);
        assert!(b.gpt_entries_inspected);
        assert_eq!(detect_format(&img, Some("img")), ImageFormat::Img);
        assert_eq!(detect_format(&img, None), ImageFormat::Raw);
    }

    #[test]
    fn detects_legacy_mbr() {
        let img = mbr_image();
        let b = analyze_boot(&img);
        assert!(b.boot.mbr);
        assert!(!b.boot.gpt);
        assert!(!b.boot.protective_mbr);
        assert!(b.boot.bios_boot_code);
        assert_eq!(detect_format(&img, None), ImageFormat::Raw);
    }

    #[test]
    fn detects_hybrid_iso() {
        let mut img = iso_image();
        // overlay a protective MBR + GPT, then restore the ISO descriptor that
        // the GPT entry array overwrites at sector 16.
        let gpt = gpt_image();
        img[..gpt.len()].copy_from_slice(&gpt);
        img[32768] = 1;
        img[32769..32774].copy_from_slice(b"CD001");
        let b = analyze_boot(&img);
        assert!(b.boot.iso9660);
        assert!(b.boot.gpt && b.boot.mbr);
        assert!(b.boot.hybrid);
        assert_eq!(detect_format(&img, Some("raw")), ImageFormat::Iso);
    }

    #[test]
    fn extension_heuristics() {
        let empty = vec![0u8; 4096];
        assert_eq!(detect_format(&empty, Some("ISO")), ImageFormat::Iso);
        assert_eq!(detect_format(&empty, Some("img")), ImageFormat::Img);
        assert_eq!(detect_format(&empty, Some("raw")), ImageFormat::Raw);
        assert_eq!(detect_format(&empty, Some("dd")), ImageFormat::Raw);
        assert_eq!(detect_format(&empty, Some("xyz")), ImageFormat::Raw);
        assert_eq!(detect_format(&empty, None), ImageFormat::Raw);
    }

    #[test]
    fn truncated_gpt_header_is_handled_without_panic() {
        let mut img = vec![0u8; 600];
        img[512..520].copy_from_slice(b"EFI PART");
        let b = analyze_boot(&img);
        assert!(b.boot.gpt);
        assert!(!b.gpt_entries_inspected);
        assert!(!b.boot.efi_system_partition);
    }

    #[test]
    fn absurd_gpt_counts_are_disabled_not_allocated() {
        let mut img = gpt_image();
        put_u32(&mut img, 512 + 80, u32::MAX);
        let b = analyze_boot(&img);
        assert!(!b.gpt_entries_inspected);
    }

    #[test]
    fn fat_boot_sector_is_not_mistaken_for_mbr() {
        let mut img = vec![0u8; 512];
        img[0..3].copy_from_slice(&[0xEB, 0x3C, 0x90]);
        img[54..62].copy_from_slice(b"FAT16   ");
        img[510] = 0x55;
        img[511] = 0xAA;
        let b = analyze_boot(&img);
        assert!(!b.boot.mbr);
        assert!(b.fat_boot_sector);
    }

    #[test]
    fn inspect_reports_format_size_and_warnings() {
        let dir = tempdir().unwrap();
        let p = dir.path().join("plain.raw");
        std::fs::File::create(&p)
            .unwrap()
            .write_all(&vec![0u8; 8192])
            .unwrap();
        let info = inspect_image(&p).unwrap();
        assert_eq!(info.size, 8192);
        assert_eq!(info.format, ImageFormat::Raw);
        assert!(!info.boot.has_any_structure());
        assert!(info.warnings.iter().any(|w| w.contains("No MBR, GPT")));
        assert!(info.bootability_note().contains("cannot be guaranteed"));
    }

    #[test]
    fn inspect_gpt_and_iso_files() {
        let dir = tempdir().unwrap();
        let p = dir.path().join("disk.img");
        std::fs::write(&p, gpt_image()).unwrap();
        let info = inspect_image(&p).unwrap();
        assert_eq!(info.format, ImageFormat::Img);
        assert!(info.boot.efi_system_partition);
        assert!(info.boot.chips().contains(&"EFI System Partition"));

        let p = dir.path().join("installer.iso");
        std::fs::write(&p, iso_image()).unwrap();
        let info = inspect_image(&p).unwrap();
        assert_eq!(info.format, ImageFormat::Iso);
        assert!(info.warnings.iter().any(|w| w.contains("hybrid")));
    }

    #[test]
    fn iso_extension_without_iso_content_warns() {
        let dir = tempdir().unwrap();
        let p = dir.path().join("broken.iso");
        std::fs::write(&p, mbr_image()).unwrap();
        let info = inspect_image(&p).unwrap();
        assert_eq!(info.format, ImageFormat::Raw);
        assert!(info.warnings.iter().any(|w| w.contains(".iso extension")));
    }

    #[test]
    fn empty_and_directory_images_are_rejected() {
        let dir = tempdir().unwrap();
        let p = dir.path().join("empty.img");
        std::fs::write(&p, b"").unwrap();
        assert!(matches!(inspect_image(&p), Err(EngineError::EmptyImage)));
        assert!(matches!(
            inspect_image(dir.path()),
            Err(EngineError::NotRegularFile)
        ));
    }

    #[test]
    fn missing_image_errors_cleanly() {
        let dir = tempdir().unwrap();
        assert!(matches!(
            inspect_image(&dir.path().join("nope.iso")),
            Err(EngineError::ImageOpen { .. })
        ));
    }

    #[test]
    fn image_size_fit_checks() {
        assert!(image_fits(100, 100));
        assert!(image_fits(99, 100));
        assert!(!image_fits(101, 100));
        assert!(!image_fits(0, 100));
        assert!(!image_fits(100, 0));
    }
}
