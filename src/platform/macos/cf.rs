//! Minimal CoreFoundation / Disk Arbitration bindings for metadata discovery.

use core::ffi::c_void;
use core_foundation::base::{CFRelease, TCFType, kCFAllocatorDefault};
use core_foundation::boolean::{CFBoolean, CFBooleanRef};
use core_foundation::dictionary::{CFDictionary, CFDictionaryRef};
use core_foundation::number::{CFNumber, CFNumberRef};
use core_foundation::string::{CFString, CFStringRef};
use std::ffi::CString;
use std::os::raw::c_char;

#[link(name = "DiskArbitration", kind = "framework")]
unsafe extern "C" {
    fn DASessionCreate(allocator: *const c_void) -> *mut c_void;
    fn DADiskCreateFromBSDName(
        allocator: *const c_void,
        session: *mut c_void,
        name: *const c_char,
    ) -> *mut c_void;
    fn DADiskCopyDescription(disk: *mut c_void) -> CFDictionaryRef;
}

/// A Disk Arbitration session used to read descriptive metadata.
pub struct DaSession {
    raw: *mut c_void,
}

impl DaSession {
    pub fn new() -> Option<Self> {
        // SAFETY: kCFAllocatorDefault and a null session pointer are valid
        // defaults for DASessionCreate.
        let raw = unsafe { DASessionCreate(kCFAllocatorDefault as *const c_void) };
        if raw.is_null() {
            None
        } else {
            Some(Self { raw })
        }
    }

    /// Fetch the Disk Arbitration description dictionary for `bsd_name`
    /// (for example `disk2`).
    pub fn description(&self, bsd_name: &str) -> Option<CFDictionary> {
        let name = CString::new(bsd_name).ok()?;
        // SAFETY: session is valid; name is a NUL-terminated C string; the
        // returned disk and dictionary follow the CoreFoundation create rule.
        unsafe {
            let disk = DADiskCreateFromBSDName(
                kCFAllocatorDefault as *const c_void,
                self.raw,
                name.as_ptr(),
            );
            if disk.is_null() {
                return None;
            }
            let desc = DADiskCopyDescription(disk);
            CFRelease(disk as _);
            if desc.is_null() {
                None
            } else {
                Some(CFDictionary::wrap_under_create_rule(desc))
            }
        }
    }
}

impl Drop for DaSession {
    fn drop(&mut self) {
        if !self.raw.is_null() {
            // SAFETY: raw is a CFType created by DASessionCreate.
            unsafe {
                CFRelease(self.raw as _);
            }
        }
    }
}

fn raw_value(dict: &CFDictionary, key: &'static str) -> Option<*const c_void> {
    let cf_key = CFString::from_static_string(key);
    let key_ptr = cf_key.as_concrete_TypeRef() as *const c_void;
    let value = *dict.find(key_ptr)?;
    if value.is_null() { None } else { Some(value) }
}

pub fn get_string(dict: &CFDictionary, key: &'static str) -> Option<String> {
    let value = raw_value(dict, key)?;
    // SAFETY: the caller uses a key whose value is a CFString in the DA
    // description dictionary; wrap_under_get_rule retains it.
    let text = unsafe { CFString::wrap_under_get_rule(value as CFStringRef) };
    let out = text.to_string();
    let trimmed = out.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed.chars().take(256).collect())
    }
}

pub fn get_i64(dict: &CFDictionary, key: &'static str) -> Option<i64> {
    let value = raw_value(dict, key)?;
    // SAFETY: key is a numeric property in the DA description dictionary.
    let number = unsafe { CFNumber::wrap_under_get_rule(value as CFNumberRef) };
    number.to_i64()
}

pub fn get_bool(dict: &CFDictionary, key: &'static str) -> Option<bool> {
    let value = raw_value(dict, key)?;
    // SAFETY: key is a boolean property in the DA description dictionary.
    let boolean = unsafe { CFBoolean::wrap_under_get_rule(value as CFBooleanRef) };
    Some(boolean.into())
}
