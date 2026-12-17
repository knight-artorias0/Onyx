//! Shared Windows FFI helpers for the ONYX storage backend.

use crate::platform::{PlatformError, SafetyError};
use std::ffi::c_void;
use std::io;
use windows_sys::Win32::Foundation::{
    CloseHandle, GENERIC_READ, GetLastError, HANDLE, INVALID_HANDLE_VALUE,
};
use windows_sys::Win32::Storage::FileSystem::{
    CreateFileW, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING,
};
use windows_sys::Win32::System::IO::DeviceIoControl;

pub const ERROR_ACCESS_DENIED: u32 = 5;
pub const ERROR_WRITE_PROTECT: u32 = 19;
pub const ERROR_NOT_READY: u32 = 21;
pub const ERROR_GEN_FAILURE: u32 = 31;
pub const ERROR_SHARING_VIOLATION: u32 = 32;
pub const ERROR_LOCK_VIOLATION: u32 = 33;
pub const ERROR_NOT_SUPPORTED: u32 = 50;
pub const ERROR_DEV_NOT_EXIST: u32 = 55;
pub const ERROR_INSUFFICIENT_BUFFER: u32 = 122;
pub const ERROR_NO_MORE_ITEMS: u32 = 259;
pub const ERROR_DEVICE_NOT_CONNECTED: u32 = 1167;
pub const ERROR_CANCELLED: u32 = 1223;

/// Convert a Rust string into a NUL-terminated UTF-16 buffer for Win32 W APIs.
pub fn to_wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

pub fn from_wide(buf: &[u16]) -> String {
    let end = buf.iter().position(|c| *c == 0).unwrap_or(buf.len());
    String::from_utf16_lossy(&buf[..end])
}

/// Read a NUL-terminated UTF-16 string from a raw pointer.
///
/// # Safety
/// `ptr` must point to a valid NUL-terminated UTF-16 string.
pub unsafe fn wide_ptr_to_string(ptr: *const u16) -> String {
    if ptr.is_null() {
        return String::new();
    }
    let mut len = 0usize;
    // Bounded scan: SetupAPI interface paths are well below 32k UTF-16 units.
    while len < 32_768 && unsafe { *ptr.add(len) } != 0 {
        len += 1;
    }
    String::from_utf16_lossy(unsafe { std::slice::from_raw_parts(ptr, len) })
}

pub fn last_error_code() -> u32 {
    // SAFETY: GetLastError has no preconditions.
    unsafe { GetLastError() }
}

fn error_string(code: u32) -> String {
    io::Error::from_raw_os_error(code as i32).to_string()
}

pub fn map_open_error(code: u32, path: &str) -> PlatformError {
    match code {
        ERROR_ACCESS_DENIED => PlatformError::PermissionDenied {
            action: format!("opening {path}"),
        },
        ERROR_WRITE_PROTECT => PlatformError::Safety(SafetyError::ReadOnly),
        ERROR_SHARING_VIOLATION | ERROR_LOCK_VIOLATION => {
            PlatformError::Safety(SafetyError::Busy {
                detail: format!("{path} is in use by another process"),
            })
        }
        ERROR_DEVICE_NOT_CONNECTED | ERROR_DEV_NOT_EXIST => {
            PlatformError::Safety(SafetyError::NotConnected)
        }
        _ => PlatformError::OpenFailed {
            path: path.to_string(),
            message: error_string(code),
        },
    }
}

pub fn close_handle(handle: HANDLE) {
    if !handle.is_null() && handle != INVALID_HANDLE_VALUE {
        // SAFETY: handle was returned by CreateFileW/ShellExecuteExW and is
        // owned by the caller.
        unsafe {
            CloseHandle(handle);
        }
    }
}

/// Open a Win32 path with the requested access and flags.
pub fn open_path(path: &str, access: u32, share: u32, flags: u32) -> Result<HANDLE, PlatformError> {
    let wide = to_wide(path);
    // SAFETY: `wide` is a valid NUL-terminated UTF-16 string and optional
    // pointers are null.
    let handle = unsafe {
        CreateFileW(
            wide.as_ptr(),
            access,
            share,
            std::ptr::null(),
            OPEN_EXISTING,
            flags,
            std::ptr::null_mut(),
        )
    };
    if handle == INVALID_HANDLE_VALUE {
        Err(map_open_error(last_error_code(), path))
    } else {
        Ok(handle)
    }
}

/// Best-effort open for a metadata query: read access first, then zero access
/// (which still permits several storage IOCTLs on Windows).
pub fn try_open_query(path: &str) -> Option<HANDLE> {
    let share = FILE_SHARE_READ | FILE_SHARE_WRITE;
    match open_path(path, GENERIC_READ, share, 0) {
        Ok(handle) => Some(handle),
        Err(_) => open_path(path, 0, share, 0).ok(),
    }
}

/// 8-byte aligned byte buffer for storage IOCTL output structures.
#[repr(C, align(8))]
pub struct Aligned<const N: usize>(pub [u8; N]);

impl<const N: usize> Aligned<N> {
    pub fn zeroed() -> Self {
        Self([0u8; N])
    }
}

/// Call DeviceIoControl with raw byte buffers.
///
/// # Safety
/// `input` and `output` must remain valid for the duration of the call and
/// `output` must be aligned for the structures the driver writes.
pub unsafe fn ioctl_raw(
    handle: HANDLE,
    code: u32,
    input: *const c_void,
    input_len: u32,
    output: *mut c_void,
    output_len: u32,
) -> io::Result<u32> {
    let mut returned = 0u32;
    // SAFETY: caller guarantees buffer validity; OVERLAPPED is null for
    // synchronous handles.
    let ok = unsafe {
        DeviceIoControl(
            handle,
            code,
            input,
            input_len,
            output,
            output_len,
            &mut returned,
            std::ptr::null_mut(),
        )
    };
    if ok == 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(returned)
    }
}

pub fn ioctl_bytes(handle: HANDLE, code: u32, input: &[u8], output: &mut [u8]) -> io::Result<u32> {
    let in_ptr = if input.is_empty() {
        std::ptr::null()
    } else {
        input.as_ptr() as *const c_void
    };
    let out_ptr = if output.is_empty() {
        std::ptr::null_mut()
    } else {
        output.as_mut_ptr() as *mut c_void
    };
    // SAFETY: slices remain alive for the call and output comes from an
    // aligned buffer at every call site.
    unsafe {
        ioctl_raw(
            handle,
            code,
            in_ptr,
            input.len() as u32,
            out_ptr,
            output.len() as u32,
        )
    }
}

/// View a POD struct as bytes for an IOCTL input buffer.
///
/// # Safety
/// Caller must ensure `T` has no uninitialised padding (all call sites use
/// zero-initialised repr(C) structs).
pub unsafe fn struct_bytes<T>(value: &T) -> &[u8] {
    unsafe { std::slice::from_raw_parts(value as *const T as *const u8, std::mem::size_of::<T>()) }
}

/// `GetLogicalDrives` bit for drive letter `letter` ('A'..='Z').
pub fn drive_letter_from_system_root() -> Option<char> {
    let root = std::env::var("SystemRoot")
        .or_else(|_| std::env::var("windir"))
        .or_else(|_| std::env::var("SystemDrive"))
        .ok()?;
    let first = root.chars().next()?.to_ascii_uppercase();
    if first.is_ascii_uppercase() {
        Some(first)
    } else {
        None
    }
}

/// Small RAII wrapper for a Win32 handle owned by ONYX.
pub struct OwnedHandle(pub HANDLE);

impl OwnedHandle {
    pub fn new(handle: HANDLE) -> Self {
        Self(handle)
    }

    pub fn raw(&self) -> HANDLE {
        self.0
    }
}

impl Drop for OwnedHandle {
    fn drop(&mut self) {
        close_handle(self.0);
    }
}
