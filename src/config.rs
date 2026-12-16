//! Persistent user settings for ONYX.
//!
//! Settings live in a small JSON file under the platform configuration
//! directory (`$XDG_CONFIG_HOME/onyx/settings.json`, `%APPDATA%\onyx`, or
//! `~/Library/Application Support/onyx`). Saves are atomic (temp file +
//! rename) and unknown/corrupt files fall back to safe defaults.

use crate::engine::flash::{BUFFER_OPTIONS, DEFAULT_BUFFER_SIZE, FlashOptions};
use crate::engine::verify::VerifyMode;
use serde::{Deserialize, Serialize};
use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};

pub const CURRENT_VERSION: u32 = 1;

/// User-adjustable preferences. Defaults are deliberately conservative.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    /// Readback verification mode. Default: byte-for-byte.
    pub verify_mode: VerifyMode,
    /// Sequential I/O buffer size in bytes. One of [`BUFFER_OPTIONS`].
    pub buffer_size: usize,
    /// Offer the clearly-labelled simulation target (writes to a temp file).
    pub simulation_enabled: bool,
    /// Poll for device changes while the device screen is open.
    pub auto_refresh: bool,
    /// Compute the image SHA-256 before flashing so the helper can re-check it.
    pub hash_before_flash: bool,
    /// Schema version for forward/backward compatibility.
    pub version: u32,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            verify_mode: VerifyMode::ByteForByte,
            buffer_size: DEFAULT_BUFFER_SIZE,
            simulation_enabled: true,
            auto_refresh: true,
            hash_before_flash: true,
            version: CURRENT_VERSION,
        }
    }
}

impl Settings {
    /// Clamp/normalise values after loading from disk or user interaction.
    pub fn normalize(&mut self) {
        if !BUFFER_OPTIONS.contains(&self.buffer_size) {
            // Choose the closest offered buffer size (defaulting to 8 MiB).
            self.buffer_size = BUFFER_OPTIONS
                .iter()
                .copied()
                .min_by_key(|opt| opt.abs_diff(self.buffer_size))
                .unwrap_or(DEFAULT_BUFFER_SIZE);
        }
        self.version = CURRENT_VERSION;
    }

    /// Build engine options from the current settings.
    pub fn flash_options(&self) -> FlashOptions {
        FlashOptions {
            buffer_size: self.buffer_size,
            verify: self.verify_mode,
            // Always compute the source digest while writing: it is used in
            // the completion report and verification regardless of the
            // optional pre-flash hash setting.
            compute_sha256: true,
        }
    }

    /// Standard configuration file path for the current user.
    pub fn default_path() -> Option<PathBuf> {
        let base = dirs::config_dir()?;
        Some(base.join("onyx").join("settings.json"))
    }

    /// Load settings from the default path, falling back to defaults.
    pub fn load() -> Self {
        match Self::default_path() {
            Some(path) => Self::load_from(&path).unwrap_or_default(),
            None => Self::default(),
        }
    }

    /// Load and normalise settings from `path`. A missing file yields defaults.
    pub fn load_from(path: &Path) -> io::Result<Self> {
        let text = match fs::read_to_string(path) {
            Ok(t) => t,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Self::default()),
            Err(e) => return Err(e),
        };
        let mut settings: Settings = serde_json::from_str(&text)
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
        settings.normalize();
        Ok(settings)
    }

    /// Atomically save to the default path.
    pub fn save(&self) -> Result<(), String> {
        let path = Self::default_path().ok_or_else(|| "no configuration directory".to_string())?;
        self.save_to(&path)
    }

    /// Atomically write settings to `path` (write sibling temp file, then
    /// rename over the destination).
    pub fn save_to(&self, path: &Path) -> Result<(), String> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)
                .map_err(|e| format!("could not create config directory: {e}"))?;
        }
        let json = serde_json::to_vec_pretty(self)
            .map_err(|e| format!("could not encode settings: {e}"))?;

        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let tmp = path.with_file_name(format!(
            ".{}.{}.{}.tmp",
            path.file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("settings"),
            std::process::id(),
            nanos
        ));

        let write_result = (|| -> io::Result<()> {
            let mut opts = fs::OpenOptions::new();
            opts.write(true).create_new(true);
            #[cfg(unix)]
            {
                use std::os::unix::fs::OpenOptionsExt;
                opts.mode(0o600);
            }
            let mut file = opts.open(&tmp)?;
            file.write_all(&json)?;
            file.write_all(b"\n")?;
            file.sync_all()?;
            drop(file);
            fs::rename(&tmp, path)?;
            Ok(())
        })();

        if let Err(e) = write_result {
            let _ = fs::remove_file(&tmp);
            return Err(format!("could not save settings: {e}"));
        }
        Ok(())
    }
}

/// Human-readable buffer size label ("4 MiB", "8 MiB", ...).
pub fn buffer_label(bytes: usize) -> String {
    let mib = bytes as f64 / (1024.0 * 1024.0);
    if (mib - mib.round()).abs() < 0.01 {
        format!("{} MiB", mib.round() as u64)
    } else {
        format!("{mib:.1} MiB")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn defaults_are_safe_and_verified() {
        let s = Settings::default();
        assert_eq!(s.verify_mode, VerifyMode::ByteForByte);
        assert_eq!(s.buffer_size, 8 * 1024 * 1024);
        assert!(s.simulation_enabled);
        assert!(s.hash_before_flash);
        assert_eq!(s.version, CURRENT_VERSION);
    }

    #[test]
    fn defaults_produce_safe_flash_options() {
        let opts = Settings::default().flash_options();
        assert_eq!(opts.verify, VerifyMode::ByteForByte);
        assert_eq!(opts.effective_buffer_size(), 8 * 1024 * 1024);
        assert!(opts.compute_sha256);
    }

    #[test]
    fn save_and_load_round_trip() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("onyx").join("settings.json");
        let mut s = Settings::default();
        s.verify_mode = VerifyMode::Checksum;
        s.buffer_size = 16 * 1024 * 1024;
        s.simulation_enabled = false;
        s.auto_refresh = false;
        s.hash_before_flash = false;
        s.save_to(&path).unwrap();

        let loaded = Settings::load_from(&path).unwrap();
        assert_eq!(loaded, s);
        // No temporary files left behind.
        let leftovers: Vec<_> = fs::read_dir(path.parent().unwrap())
            .unwrap()
            .flatten()
            .filter(|e| e.file_name().to_string_lossy().ends_with(".tmp"))
            .collect();
        assert!(leftovers.is_empty());
    }

    #[test]
    fn missing_file_returns_defaults() {
        let dir = tempdir().unwrap();
        let loaded = Settings::load_from(&dir.path().join("nope.json")).unwrap();
        assert_eq!(loaded, Settings::default());
    }

    #[test]
    fn corrupt_file_is_an_error_and_ui_falls_back() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("settings.json");
        fs::write(&path, b"{ not json").unwrap();
        assert!(Settings::load_from(&path).is_err());
    }

    #[test]
    fn unknown_fields_are_ignored_and_values_normalised() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("settings.json");
        fs::write(
            &path,
            r#"{"verify_mode":"checksum","buffer_size":999,"future":true}"#,
        )
        .unwrap();
        let loaded = Settings::load_from(&path).unwrap();
        assert_eq!(loaded.verify_mode, VerifyMode::Checksum);
        assert!(BUFFER_OPTIONS.contains(&loaded.buffer_size));
        assert!(loaded.simulation_enabled, "missing fields use defaults");
    }

    #[test]
    fn buffer_normalization_picks_nearest_option() {
        let mut s = Settings::default();
        s.buffer_size = 0;
        s.normalize();
        assert_eq!(s.buffer_size, BUFFER_OPTIONS[0]);
        s.buffer_size = 9 * 1024 * 1024;
        s.normalize();
        assert_eq!(s.buffer_size, 8 * 1024 * 1024);
        s.buffer_size = 24 * 1024 * 1024;
        s.normalize();
        assert_eq!(s.buffer_size, 16 * 1024 * 1024);
    }

    #[test]
    fn save_replaces_previous_file_atomically() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("settings.json");
        let mut s = Settings::default();
        s.save_to(&path).unwrap();
        s.verify_mode = VerifyMode::None;
        s.save_to(&path).unwrap();
        assert_eq!(
            Settings::load_from(&path).unwrap().verify_mode,
            VerifyMode::None
        );
    }

    #[test]
    fn buffer_labels_are_readable() {
        assert_eq!(buffer_label(4 * 1024 * 1024), "4 MiB");
        assert_eq!(buffer_label(8 * 1024 * 1024), "8 MiB");
        assert_eq!(buffer_label(16 * 1024 * 1024), "16 MiB");
    }
}
