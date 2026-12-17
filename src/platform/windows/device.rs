//! Windows raw whole-disk access, volume preparation and elevation checks.

use super::util::{Aligned, OwnedHandle, close_handle, ioctl_bytes, last_error_code, open_path};
use crate::engine::flash::Target;
use crate::platform::{Device, PlatformError, SafetyError, check_target};
use std::io::{self, Read, Seek, SeekFrom, Write};
use windows_sys::Win32::Foundation::{GENERIC_READ, GENERIC_WRITE, HANDLE};
use windows_sys::Win32::Security::{
    GetTokenInformation, TOKEN_ELEVATION, TOKEN_QUERY, TokenElevation,
};
use windows_sys::Win32::Storage::FileSystem::{
    FILE_BEGIN, FILE_FLAG_NO_BUFFERING, FILE_FLAG_SEQUENTIAL_SCAN, FILE_FLAG_WRITE_THROUGH,
    FILE_SHARE_READ, FILE_SHARE_WRITE, FlushFileBuffers, ReadFile, SetFilePointerEx, WriteFile,
};
use windows_sys::Win32::System::Ioctl::{
    DISK_GEOMETRY_EX, FSCTL_DISMOUNT_VOLUME, FSCTL_LOCK_VOLUME, GET_LENGTH_INFORMATION,
    IOCTL_DISK_GET_DRIVE_GEOMETRY_EX, IOCTL_DISK_GET_LENGTH_INFO, IOCTL_STORAGE_GET_DEVICE_NUMBER,
    STORAGE_DEVICE_NUMBER,
};
use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};

#[derive(Clone, Debug, Default)]
pub struct PrepareReport {
    pub unmounted: Vec<String>,
    pub swaps_disabled: Vec<String>,
}

/// True when the current process token is elevated (UAC approved).
pub fn is_privileged() -> bool {
    // SAFETY: GetCurrentProcess returns a pseudo-handle; OpenProcessToken writes
    // a real token handle that we close before returning.
    unsafe {
        let mut token: HANDLE = std::ptr::null_mut();
        if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) == 0 {
            return false;
        }
        let mut elevation: TOKEN_ELEVATION = std::mem::zeroed();
        let mut returned = 0u32;
        let ok = GetTokenInformation(
            token,
            TokenElevation,
            &mut elevation as *mut TOKEN_ELEVATION as *mut std::ffi::c_void,
            std::mem::size_of::<TOKEN_ELEVATION>() as u32,
            &mut returned,
        );
        close_handle(token);
        ok != 0 && elevation.TokenIsElevated != 0
    }
}

fn query_disk_number(handle: HANDLE) -> Result<(u32, u32), PlatformError> {
    let mut out = Aligned::<32>::zeroed();
    ioctl_bytes(handle, IOCTL_STORAGE_GET_DEVICE_NUMBER, &[], &mut out.0).map_err(|e| {
        PlatformError::OpenFailed {
            path: String::new(),
            message: format!("could not query the disk identity: {e}"),
        }
    })?;
    let num = out.0.as_ptr() as *const STORAGE_DEVICE_NUMBER;
    // SAFETY: aligned output buffer holds STORAGE_DEVICE_NUMBER.
    let (device_type, number, partition) = unsafe {
        (
            (*num).DeviceType,
            (*num).DeviceNumber,
            (*num).PartitionNumber,
        )
    };
    if device_type != 7 || partition != 0 {
        return Err(PlatformError::OpenFailed {
            path: String::new(),
            message: "the path is not a whole-disk device".into(),
        });
    }
    Ok((number, partition))
}

fn query_length(handle: HANDLE) -> Result<u64, PlatformError> {
    let mut out = Aligned::<8>::zeroed();
    ioctl_bytes(handle, IOCTL_DISK_GET_LENGTH_INFO, &[], &mut out.0).map_err(|e| {
        PlatformError::OpenFailed {
            path: String::new(),
            message: format!("could not read disk capacity: {e}"),
        }
    })?;
    let value = out.0.as_ptr() as *const GET_LENGTH_INFORMATION;
    // SAFETY: aligned output buffer.
    let length = unsafe { (*value).Length };
    if length <= 0 {
        return Err(PlatformError::Safety(SafetyError::UnknownCapacity));
    }
    Ok(length as u64)
}

fn query_sector_size(handle: HANDLE, path: &str) -> Result<u64, PlatformError> {
    let mut out = Aligned::<512>::zeroed();
    ioctl_bytes(handle, IOCTL_DISK_GET_DRIVE_GEOMETRY_EX, &[], &mut out.0).map_err(|e| {
        PlatformError::OpenFailed {
            path: path.to_string(),
            message: format!("could not query sector size: {e}"),
        }
    })?;
    let geom = out.0.as_ptr() as *const DISK_GEOMETRY_EX;
    // SAFETY: aligned output buffer holds DISK_GEOMETRY_EX.
    let bytes_per_sector = unsafe { (*geom).Geometry.BytesPerSector } as u64;
    let sector = if bytes_per_sector == 0 {
        512
    } else if bytes_per_sector.is_power_of_two() && (512..=1024 * 1024).contains(&bytes_per_sector)
    {
        bytes_per_sector
    } else {
        return Err(PlatformError::OpenFailed {
            path: path.to_string(),
            message: format!("unusual sector size reported: {bytes_per_sector} bytes"),
        });
    };
    Ok(sector)
}

/// A raw Windows physical disk opened with unbuffered, write-through I/O.
pub struct WindowsTarget {
    handle: HANDLE,
    size: u64,
    sector: u64,
    pos: u64,
}

// SAFETY: the Win32 handle is only used synchronously by the single worker
// thread that owns the Target; Windows file handles are thread-safe for
// sequential operations.
unsafe impl Send for WindowsTarget {}

impl Drop for WindowsTarget {
    fn drop(&mut self) {
        close_handle(self.handle);
    }
}

fn align_scratch(len: usize, align: usize) -> (Vec<u8>, usize) {
    let buffer = vec![0u8; len.saturating_add(align)];
    let base = buffer.as_ptr() as usize;
    let offset = (align - (base % align)) % align;
    (buffer, offset)
}

fn seek_handle(handle: HANDLE, pos: u64) -> io::Result<()> {
    // SAFETY: valid handle; null new-position pointer is allowed.
    let ok = unsafe { SetFilePointerEx(handle, pos as i64, std::ptr::null_mut(), FILE_BEGIN) };
    if ok == 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(())
    }
}

impl Read for WindowsTarget {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if buf.is_empty() || self.pos >= self.size {
            return Ok(0);
        }
        if self.pos % self.sector != 0 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "unbuffered reads must start on a sector boundary",
            ));
        }
        let want = (self.size - self.pos).min(buf.len() as u64) as usize;
        if want == 0 {
            return Ok(0);
        }
        let io_len = (want as u64).div_ceil(self.sector) * self.sector;
        if self.pos + io_len > self.size {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "read would extend past the end of the disk",
            ));
        }
        let align = self.sector.max(4096) as usize;
        let (mut scratch, offset) = align_scratch(io_len as usize, align);
        let ptr = unsafe { scratch.as_mut_ptr().add(offset) };
        seek_handle(self.handle, self.pos)?;
        let mut got = 0u32;
        // SAFETY: ptr is aligned and scratch has io_len bytes after it.
        let ok = unsafe {
            ReadFile(
                self.handle,
                ptr,
                io_len as u32,
                &mut got,
                std::ptr::null_mut(),
            )
        };
        if ok == 0 {
            return Err(io::Error::last_os_error());
        }
        let got = (got as usize).min(want);
        // SAFETY: ReadFile initialised `got` bytes at ptr.
        let bytes = unsafe { std::slice::from_raw_parts(ptr, got) };
        buf[..got].copy_from_slice(bytes);
        self.pos += got as u64;
        Ok(got)
    }
}

impl Write for WindowsTarget {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        if buf.is_empty() {
            return Ok(0);
        }
        if self.pos % self.sector != 0 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "unbuffered writes must start on a sector boundary",
            ));
        }
        let len = buf.len();
        let io_len = (len as u64).div_ceil(self.sector) * self.sector;
        if self.pos + io_len > self.size {
            return Err(io::Error::new(
                io::ErrorKind::WriteZero,
                "write would extend past the end of the disk",
            ));
        }
        let align = self.sector.max(4096) as usize;
        let (mut scratch, offset) = align_scratch(io_len as usize, align);
        let ptr = unsafe { scratch.as_mut_ptr().add(offset) };
        // SAFETY: ptr points to at least io_len bytes; zero-initialised tail is
        // written for the final partial sector.
        unsafe {
            std::ptr::copy_nonoverlapping(buf.as_ptr(), ptr, len);
        }
        seek_handle(self.handle, self.pos)?;
        let mut written = 0u32;
        // SAFETY: aligned buffer of io_len bytes, length is sector multiple.
        let ok = unsafe {
            WriteFile(
                self.handle,
                ptr,
                io_len as u32,
                &mut written,
                std::ptr::null_mut(),
            )
        };
        if ok == 0 {
            return Err(io::Error::last_os_error());
        }
        if written as u64 != io_len {
            return Err(io::Error::new(
                io::ErrorKind::WriteZero,
                format!("device accepted {written} of {io_len} bytes"),
            ));
        }
        self.pos += len as u64;
        Ok(len)
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl Seek for WindowsTarget {
    fn seek(&mut self, pos: SeekFrom) -> io::Result<u64> {
        let new_pos: i128 = match pos {
            SeekFrom::Start(v) => v as i128,
            SeekFrom::Current(delta) => self.pos as i128 + delta as i128,
            SeekFrom::End(delta) => self.size as i128 + delta as i128,
        };
        if new_pos < 0 || new_pos > u64::MAX as i128 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "seek outside the addressable disk range",
            ));
        }
        self.pos = new_pos as u64;
        Ok(self.pos)
    }
}

impl Target for WindowsTarget {
    fn total_size(&self) -> u64 {
        self.size
    }

    fn sync(&mut self) -> io::Result<()> {
        // SAFETY: valid handle opened for writing.
        let ok = unsafe { FlushFileBuffers(self.handle) };
        if ok == 0 {
            Err(io::Error::last_os_error())
        } else {
            Ok(())
        }
    }

    fn prepare_readback(&mut self) -> io::Result<()> {
        // FILE_FLAG_NO_BUFFERING bypasses the system cache already.
        Ok(())
    }
}

/// Re-scan devices and validate that `device` is still the same safe target.
pub fn revalidate_device(device: &Device, image_size: u64) -> Result<Device, PlatformError> {
    let fresh = super::discovery::discover()?;
    let updated = crate::platform::types::revalidate(device, &fresh.devices, image_size)?;
    Ok(updated)
}

/// Unmount (dismount) every mounted volume on the target.
pub fn prepare_device(device: &Device) -> Result<PrepareReport, PlatformError> {
    let updated = revalidate_device(device, 1)?;
    let mut report = PrepareReport::default();
    for volume in &updated.volumes {
        if !volume.mounted || volume.is_swap {
            continue;
        }
        let handle = open_path(
            &volume.path,
            GENERIC_READ | GENERIC_WRITE,
            FILE_SHARE_READ | FILE_SHARE_WRITE,
            0,
        )?;
        let owned = OwnedHandle::new(handle);
        ioctl_bytes(owned.raw(), FSCTL_LOCK_VOLUME, &[], &mut []).map_err(|e| {
            if e.raw_os_error().map(|c| c as u32) == Some(super::util::ERROR_ACCESS_DENIED) {
                PlatformError::PermissionDenied {
                    action: format!("locking volume {}", volume.path),
                }
            } else {
                PlatformError::Safety(SafetyError::Busy {
                    detail: format!("{}: {e}", volume.path),
                })
            }
        })?;
        ioctl_bytes(owned.raw(), FSCTL_DISMOUNT_VOLUME, &[], &mut []).map_err(|e| {
            PlatformError::Prepare {
                message: format!("could not dismount {}: {e}", volume.path),
            }
        })?;
        report.unmounted.push(
            volume
                .mountpoint
                .clone()
                .unwrap_or_else(|| volume.path.clone()),
        );
    }
    Ok(report)
}

/// Open a validated Windows physical disk for raw writing.
pub fn open_target(device: &Device) -> Result<Box<dyn Target>, PlatformError> {
    check_target(device, 1)?;
    let path = device.id.path.as_str();
    let handle = open_path(
        path,
        GENERIC_READ | GENERIC_WRITE,
        FILE_SHARE_READ | FILE_SHARE_WRITE,
        FILE_FLAG_NO_BUFFERING | FILE_FLAG_WRITE_THROUGH | FILE_FLAG_SEQUENTIAL_SCAN,
    )?;

    // Query and validate before wrapping the handle so errors close it.
    let (number, _) = match query_disk_number(handle).map_err(|e| match e {
        PlatformError::OpenFailed { message, .. } => PlatformError::OpenFailed {
            path: path.to_string(),
            message,
        },
        other => other,
    }) {
        Ok(v) => v,
        Err(e) => {
            close_handle(handle);
            return Err(e);
        }
    };
    let expected_number = path
        .strip_prefix(r"\\.\PhysicalDrive")
        .and_then(|s| s.parse::<u32>().ok());
    if expected_number != Some(number) {
        close_handle(handle);
        return Err(PlatformError::Safety(SafetyError::DeviceChanged {
            detail: format!("{path} now resolves to physical disk {number}"),
        }));
    }
    let size = match query_length(handle).map_err(|e| match e {
        PlatformError::OpenFailed { message, .. } => PlatformError::OpenFailed {
            path: path.to_string(),
            message,
        },
        other => other,
    }) {
        Ok(v) => v,
        Err(e) => {
            close_handle(handle);
            return Err(e);
        }
    };
    if size != device.size_bytes {
        close_handle(handle);
        return Err(PlatformError::Safety(SafetyError::DeviceChanged {
            detail: format!(
                "reported capacity {} differs from confirmed capacity {} bytes",
                size, device.size_bytes
            ),
        }));
    }
    let sector = match query_sector_size(handle, path) {
        Ok(v) => v,
        Err(e) => {
            close_handle(handle);
            return Err(e);
        }
    };

    Ok(Box::new(WindowsTarget {
        handle,
        size,
        sector,
        pos: 0,
    }))
}

// Keep imports used only by platform-specific diagnostics referenced.
#[allow(dead_code)]
fn _unused_last_error() -> u32 {
    last_error_code()
}
