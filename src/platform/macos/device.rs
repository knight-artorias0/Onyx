//! macOS raw disk access and target preparation.

use crate::engine::flash::Target;
use crate::platform::{Device, PlatformError, SafetyError, check_target};
use std::ffi::CString;
use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::os::fd::{AsRawFd, FromRawFd};

// Darwin O_NOFOLLOW is 0x0100; libc exposes it on some targets only.
const O_NOFOLLOW: libc::c_int = 0x0100;
const DKIOCGETBLOCKSIZE: libc::c_ulong = 0x4004_6418;
const DKIOCGETBLOCKCOUNT: libc::c_ulong = 0x4008_6419;

#[derive(Clone, Debug, Default)]
pub struct PrepareReport {
    pub unmounted: Vec<String>,
    pub swaps_disabled: Vec<String>,
}

fn cstring(s: &str) -> Result<CString, PlatformError> {
    CString::new(s.as_bytes()).map_err(|_| PlatformError::OpenFailed {
        path: s.to_string(),
        message: "path contains a NUL byte".to_string(),
    })
}

fn raw_path(path: &str) -> Option<String> {
    if let Some(rest) = path.strip_prefix("/dev/disk") {
        Some(format!("/dev/rdisk{rest}"))
    } else if path.starts_with("/dev/rdisk") {
        Some(path.to_string())
    } else {
        None
    }
}

fn query_capacity(fd: libc::c_int) -> io::Result<(u64, u32)> {
    let mut block_size: u32 = 0;
    // SAFETY: valid fd and valid out-pointer.
    let rc = unsafe { libc::ioctl(fd, DKIOCGETBLOCKSIZE, &mut block_size) };
    if rc != 0 {
        return Err(io::Error::last_os_error());
    }
    let mut blocks: u64 = 0;
    // SAFETY: valid fd and valid out-pointer.
    let rc = unsafe { libc::ioctl(fd, DKIOCGETBLOCKCOUNT, &mut blocks) };
    if rc != 0 {
        return Err(io::Error::last_os_error());
    }
    if block_size == 0 || blocks == 0 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "disk reported zero capacity",
        ));
    }
    Ok((blocks.saturating_mul(block_size as u64), block_size))
}

/// A raw macOS disk opened through `/dev/rdiskN`.
pub struct MacTarget {
    file: File,
    size: u64,
    path: String,
}

impl Read for MacTarget {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.file.read(buf)
    }
}

impl Write for MacTarget {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.file.write(buf)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.file.flush()
    }
}

impl Seek for MacTarget {
    fn seek(&mut self, pos: SeekFrom) -> io::Result<u64> {
        self.file.seek(pos)
    }
}

impl Target for MacTarget {
    fn total_size(&self) -> u64 {
        self.size
    }

    fn sync(&mut self) -> io::Result<()> {
        self.file.flush()?;
        self.file.sync_all()
    }

    fn prepare_readback(&mut self) -> io::Result<()> {
        // /dev/rdiskN is the unbuffered character device; no cache flush is
        // required before reading back.
        Ok(())
    }
}

impl Drop for MacTarget {
    fn drop(&mut self) {
        let _ = &self.path;
    }
}

/// Re-scan devices and validate that `device` is still the same safe target.
pub fn revalidate_device(device: &Device, image_size: u64) -> Result<Device, PlatformError> {
    let fresh = super::discovery::discover()?;
    let updated = crate::platform::types::revalidate(device, &fresh.devices, image_size)?;
    Ok(updated)
}

/// Unmount every mounted volume on the target.
pub fn prepare_device(device: &Device) -> Result<PrepareReport, PlatformError> {
    let updated = revalidate_device(device, 1)?;
    let mut report = PrepareReport::default();
    for volume in &updated.volumes {
        if !volume.mounted || volume.is_swap {
            continue;
        }
        let Some(mountpoint) = volume.mountpoint.as_deref() else {
            continue;
        };
        let c = cstring(mountpoint)?;
        // SAFETY: c is a valid NUL-terminated path.
        let rc = unsafe { libc::unmount(c.as_ptr(), 0) };
        if rc != 0 {
            let err = io::Error::last_os_error();
            match err.raw_os_error() {
                Some(libc::EINVAL) | Some(libc::ENOENT) => {}
                Some(libc::EBUSY) => {
                    return Err(PlatformError::Safety(SafetyError::Busy {
                        detail: format!("could not unmount {mountpoint}: {err}"),
                    }));
                }
                _ => {
                    return Err(PlatformError::Prepare {
                        message: format!("could not unmount {mountpoint}: {err}"),
                    });
                }
            }
        }
        report.unmounted.push(mountpoint.to_string());
    }
    // macOS swap uses dynamically allocated swap files rather than block
    // swap partitions, so there is no swapoff step on this platform.
    Ok(report)
}

/// Open a validated macOS whole disk for raw writing through `/dev/rdiskN`.
pub fn open_target(device: &Device) -> Result<Box<dyn Target>, PlatformError> {
    check_target(device, 1)?;
    let path = raw_path(&device.id.path).ok_or_else(|| {
        PlatformError::Safety(SafetyError::InvalidDevicePath {
            path: device.id.path.clone(),
        })
    })?;
    let c = cstring(&path)?;
    // SAFETY: c is a valid NUL-terminated path.
    let fd = unsafe { libc::open(c.as_ptr(), libc::O_RDWR | libc::O_CLOEXEC | O_NOFOLLOW) };
    if fd < 0 {
        let err = io::Error::last_os_error();
        return Err(match err.raw_os_error() {
            Some(libc::EACCES) | Some(libc::EPERM) => PlatformError::PermissionDenied {
                action: format!("opening {path}"),
            },
            Some(libc::EBUSY) => PlatformError::Safety(SafetyError::Busy {
                detail: format!("{path} is mounted or in use by another process"),
            }),
            Some(libc::EROFS) => PlatformError::Safety(SafetyError::ReadOnly),
            Some(libc::ENOENT) | Some(libc::ENODEV) | Some(libc::ENXIO) => {
                PlatformError::Safety(SafetyError::NotConnected)
            }
            Some(libc::ELOOP) => {
                PlatformError::Safety(SafetyError::InvalidDevicePath { path: path.clone() })
            }
            _ => PlatformError::OpenFailed {
                path: path.clone(),
                message: err.to_string(),
            },
        });
    }
    // SAFETY: fd is a fresh descriptor owned exclusively here.
    let file = unsafe { File::from_raw_fd(fd) };

    // SAFETY: zero-initialised stat is valid for fstat.
    let mut st: libc::stat = unsafe { std::mem::zeroed() };
    // SAFETY: valid fd and out-pointer.
    if unsafe { libc::fstat(file.as_raw_fd(), &mut st) } != 0 {
        return Err(PlatformError::OpenFailed {
            path: path.clone(),
            message: io::Error::last_os_error().to_string(),
        });
    }
    if (st.st_mode & libc::S_IFMT) != libc::S_IFCHR {
        return Err(PlatformError::OpenFailed {
            path: path.clone(),
            message: "not a raw character disk device (refusing to write)".into(),
        });
    }

    let (size, _sector) =
        query_capacity(file.as_raw_fd()).map_err(|e| PlatformError::OpenFailed {
            path: path.clone(),
            message: format!("could not determine disk capacity: {e}"),
        })?;
    if size != device.size_bytes {
        return Err(PlatformError::Safety(SafetyError::DeviceChanged {
            detail: format!(
                "reported capacity {} differs from confirmed capacity {} bytes",
                size, device.size_bytes
            ),
        }));
    }
    // SAFETY: valid fd; rewind to byte zero.
    if unsafe { libc::lseek(file.as_raw_fd(), 0, libc::SEEK_SET) } < 0 {
        return Err(PlatformError::OpenFailed {
            path: path.clone(),
            message: format!("could not seek to start: {}", io::Error::last_os_error()),
        });
    }

    Ok(Box::new(MacTarget { file, size, path }))
}

/// True when ONYX is running with effective root privileges.
pub fn is_privileged() -> bool {
    // SAFETY: geteuid has no preconditions.
    unsafe { libc::geteuid() == 0 }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn raw_path_maps_disk_to_rdisk() {
        assert_eq!(raw_path("/dev/disk2").as_deref(), Some("/dev/rdisk2"));
        assert_eq!(raw_path("/dev/rdisk2").as_deref(), Some("/dev/rdisk2"));
        assert_eq!(raw_path("/dev/disk2s1"), Some("/dev/rdisk2s1".to_string()));
        assert_eq!(raw_path("/dev/zero"), None);
    }
}
