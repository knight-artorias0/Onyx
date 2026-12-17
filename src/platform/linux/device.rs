//! Linux raw block-device access and safe target preparation.
//!
//! Only whole-disk block devices validated by [`check_target`] can be opened.
//! The device is opened with `O_EXCL | O_NOFOLLOW`, verified with `fstat` to be
//! a block device, locked with `flock`, and its real capacity is compared with
//! the capacity that was confirmed by the user.

use crate::engine::flash::Target;
use crate::platform::PlatformError;
use crate::platform::types::{Device, SafetyError, check_target};
use std::ffi::CString;
use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::os::fd::{AsRawFd, FromRawFd};

const BLKFLSBUF: libc::c_ulong = 0x1261;

fn cstring(s: &str) -> Result<CString, PlatformError> {
    CString::new(s.as_bytes()).map_err(|_| PlatformError::OpenFailed {
        path: s.to_string(),
        message: "path contains a NUL byte".to_string(),
    })
}

/// A raw Linux block device opened for reading and writing.
pub struct LinuxTarget {
    file: File,
    size: u64,
    path: String,
}

impl LinuxTarget {
    pub fn path(&self) -> &str {
        &self.path
    }
}

impl Read for LinuxTarget {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.file.read(buf)
    }
}

impl Write for LinuxTarget {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.file.write(buf)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.file.flush()
    }
}

impl Seek for LinuxTarget {
    fn seek(&mut self, pos: SeekFrom) -> io::Result<u64> {
        self.file.seek(pos)
    }
}

impl Target for LinuxTarget {
    fn total_size(&self) -> u64 {
        self.size
    }

    fn sync(&mut self) -> io::Result<()> {
        // fsync on a block device flushes the device's page cache and waits for
        // the hardware write cache to acknowledge the data.
        self.file.flush()?;
        self.file.sync_all()?;
        Ok(())
    }

    fn flush_chunk(&mut self) -> io::Result<()> {
        // Writes to a Linux block device normally return after copying into
        // the page cache. fdatasync waits until the chunk has actually been
        // transferred, so progress, speed and ETA reflect real device
        // throughput and cancellation stays responsive between chunks.
        self.file.sync_data()
    }

    fn prepare_readback(&mut self) -> io::Result<()> {
        let fd = self.file.as_raw_fd();
        // SAFETY: fd is a valid open block-device descriptor owned by self.
        unsafe {
            // Ask the driver to flush its buffer cache so readback is not served
            // from stale kernel pages. Failure (e.g. EPERM) is non-fatal.
            let _ = libc::ioctl(fd, BLKFLSBUF as _, 0);
            let _ = libc::posix_fadvise(fd, 0, 0, libc::POSIX_FADV_DONTNEED);
        }
        Ok(())
    }
}

impl Drop for LinuxTarget {
    fn drop(&mut self) {
        // The file descriptor (and its flock/O_EXCL claim) is released when
        // `file` is dropped right after this.
    }
}

/// Re-scan devices and validate that `device` is still the same safe target.
pub fn revalidate_device(device: &Device, image_size: u64) -> Result<Device, PlatformError> {
    let fresh = super::discovery::discover()?;
    let updated = crate::platform::types::revalidate(device, &fresh.devices, image_size)?;
    Ok(updated)
}

#[derive(Clone, Debug, Default)]
pub struct PrepareReport {
    pub unmounted: Vec<String>,
    pub swaps_disabled: Vec<String>,
}

fn umount_target(mountpoint: &str) -> Result<(), PlatformError> {
    let c = cstring(mountpoint)?;
    // SAFETY: c is a valid NUL-terminated string.
    let rc = unsafe { libc::umount2(c.as_ptr(), 0) };
    if rc == 0 {
        return Ok(());
    }
    let err = io::Error::last_os_error();
    match err.raw_os_error() {
        Some(libc::EINVAL) | Some(libc::ENOENT) => return Ok(()), // already unmounted
        Some(libc::EBUSY) => {
            // Some desktop file managers hold references. Fall back to a lazy
            // unmount, which detaches the mount immediately and releases the
            // device even if a process still has files open.
            // SAFETY: c is valid.
            let rc = unsafe { libc::umount2(c.as_ptr(), libc::MNT_DETACH) };
            if rc == 0 {
                Ok(())
            } else {
                Err(PlatformError::Prepare {
                    message: format!(
                        "could not unmount {mountpoint}: {}",
                        io::Error::last_os_error()
                    ),
                })
            }
        }
        _ => Err(PlatformError::Prepare {
            message: format!("could not unmount {mountpoint}: {err}"),
        }),
    }
}

/// Unmount every mounted volume on the target and disable active swap on it.
///
/// Must be called with sufficient privilege (root, via the authorized helper).
pub fn prepare_device(device: &Device) -> Result<PrepareReport, PlatformError> {
    // Independent revalidation: the helper never trusts the request.
    let updated = revalidate_device(device, 1)?;
    let mut report = PrepareReport::default();

    // Unmount filesystems first.
    for v in &updated.volumes {
        if v.mounted && !v.is_swap {
            if let Some(mp) = &v.mountpoint {
                umount_target(mp)?;
                report.unmounted.push(mp.clone());
            }
        }
    }
    // Disable swap after filesystems.
    for v in &updated.volumes {
        if v.is_swap {
            let c = cstring(&v.path)?;
            // SAFETY: c is a valid NUL-terminated path.
            let rc = unsafe { libc::swapoff(c.as_ptr()) };
            if rc != 0 {
                let err = io::Error::last_os_error();
                match err.raw_os_error() {
                    Some(libc::EINVAL) | Some(libc::ENOENT) => {}
                    _ => {
                        return Err(PlatformError::Prepare {
                            message: format!("could not disable swap on {}: {err}", v.path),
                        });
                    }
                }
            }
            report.swaps_disabled.push(v.path.clone());
        }
    }
    Ok(report)
}

/// Open a validated Linux whole-disk device for raw writing.
///
/// Refuses partitions, internal/system disks, read-only devices and anything
/// that is still mounted or claimed by another process.
pub fn open_target(device: &Device) -> Result<Box<dyn Target>, PlatformError> {
    check_target(device, 1)?;
    let path = device.id.path.as_str();
    let c = cstring(path)?;

    // SAFETY: c is a valid NUL-terminated path. O_EXCL on a block device means
    // "fail with EBUSY if mounted or already claimed exclusively".
    let fd = unsafe {
        libc::open(
            c.as_ptr(),
            libc::O_RDWR | libc::O_CLOEXEC | libc::O_NOFOLLOW | libc::O_EXCL,
        )
    };
    if fd < 0 {
        let err = io::Error::last_os_error();
        return Err(match err.raw_os_error() {
            Some(libc::EACCES) | Some(libc::EPERM) => PlatformError::PermissionDenied {
                action: format!("opening {path}"),
            },
            Some(libc::EBUSY) => PlatformError::Safety(SafetyError::Busy {
                detail: format!("{path} is mounted or in use by another process"),
            }),
            Some(libc::ENOENT) | Some(libc::ENODEV) | Some(libc::ENXIO) => {
                PlatformError::Safety(SafetyError::NotConnected)
            }
            Some(libc::ELOOP) => PlatformError::Safety(SafetyError::InvalidDevicePath {
                path: path.to_string(),
            }),
            _ => PlatformError::OpenFailed {
                path: path.to_string(),
                message: err.to_string(),
            },
        });
    }

    // Wrap immediately so every error path closes the descriptor.
    // SAFETY: fd is a valid fresh descriptor and is owned exclusively here.
    let file = unsafe { File::from_raw_fd(fd) };

    // SAFETY: stat is a plain C struct; zero-initialised is valid for fstat.
    let mut st: libc::stat = unsafe { std::mem::zeroed() };
    // SAFETY: valid descriptor and valid out-pointer.
    let rc = unsafe { libc::fstat(file.as_raw_fd(), &mut st) };
    if rc != 0 {
        return Err(PlatformError::OpenFailed {
            path: path.to_string(),
            message: io::Error::last_os_error().to_string(),
        });
    }
    if (st.st_mode & libc::S_IFMT) != libc::S_IFBLK {
        return Err(PlatformError::OpenFailed {
            path: path.to_string(),
            message: "not a block device (refusing to write)".to_string(),
        });
    }

    // SAFETY: valid descriptor. Advisory exclusive lock is released on close.
    let lock_rc = unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) };
    if lock_rc != 0 {
        let err = io::Error::last_os_error();
        return Err(if err.raw_os_error() == Some(libc::EWOULDBLOCK) {
            PlatformError::Safety(SafetyError::Busy {
                detail: format!("{path} is locked by another process"),
            })
        } else {
            PlatformError::OpenFailed {
                path: path.to_string(),
                message: format!("could not lock device: {err}"),
            }
        });
    }

    // SAFETY: valid descriptor; SEEK_END on a block device returns its size.
    let size = unsafe { libc::lseek(file.as_raw_fd(), 0, libc::SEEK_END) };
    if size <= 0 {
        return Err(PlatformError::OpenFailed {
            path: path.to_string(),
            message: format!(
                "could not determine device capacity: {}",
                io::Error::last_os_error()
            ),
        });
    }
    let size = size as u64;
    if size != device.size_bytes {
        return Err(PlatformError::Safety(SafetyError::DeviceChanged {
            detail: format!(
                "reported capacity {} differs from confirmed capacity {} bytes",
                size, device.size_bytes
            ),
        }));
    }
    // SAFETY: valid descriptor; rewind to the first byte.
    if unsafe { libc::lseek(file.as_raw_fd(), 0, libc::SEEK_SET) } < 0 {
        return Err(PlatformError::OpenFailed {
            path: path.to_string(),
            message: format!("could not seek to start: {}", io::Error::last_os_error()),
        });
    }

    Ok(Box::new(LinuxTarget {
        file,
        size,
        path: path.to_string(),
    }))
}

/// True when ONYX is running with effective root privileges.
pub fn is_privileged() -> bool {
    // SAFETY: geteuid has no preconditions and cannot fail.
    unsafe { libc::geteuid() == 0 }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::platform::mock;
    use std::path::Path;

    #[test]
    fn open_target_rejects_mock_hardware_paths_before_opening() {
        // Mock devices use plausible /dev paths that do not exist, but the
        // safety gate must reject internal and read-only devices first.
        let devs = mock::mock_devices();
        for dev in &devs {
            let res = open_target(dev);
            match dev.eligibility() {
                Err(e) => match res {
                    Err(PlatformError::Safety(got)) => assert_eq!(got, e),
                    other => panic!(
                        "expected safety error for {}, got {:?}",
                        dev.name,
                        other.map(|_| ())
                    ),
                },
                Ok(()) => {
                    // Eligible mock USB paths do not exist on the test machine,
                    // so opening must fail cleanly without side effects.
                    if !Path::new(&dev.id.path).exists() {
                        assert!(res.is_err());
                    }
                }
            }
        }
    }

    #[test]
    fn open_target_rejects_invalid_paths() {
        let mut dev = mock::simulation_device(1_000_000_000);
        // Pretend to be a Linux device with a traversal path while retaining
        // an otherwise eligible shape.
        dev.platform = crate::platform::PlatformKind::Linux;
        dev.id.path = "/dev/../etc/passwd".into();
        assert!(matches!(
            open_target(&dev),
            Err(PlatformError::Safety(SafetyError::InvalidDevicePath { .. }))
        ));
    }

    #[test]
    fn prepare_device_revalidates_and_refuses_absent_devices() {
        let devs = mock::mock_devices();
        let usb = devs
            .iter()
            .find(|d| d.removable && d.name.contains("32"))
            .unwrap();
        // The mock serial is not present on any real machine.
        let res = prepare_device(usb);
        assert!(matches!(
            res,
            Err(PlatformError::Safety(SafetyError::NotConnected))
        ));
    }
}
