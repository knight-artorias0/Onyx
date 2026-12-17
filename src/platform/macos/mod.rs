//! macOS storage backend.
//!
//! Discovery uses Disk Arbitration metadata over `/dev/diskN` and `/proc`-free
//! mount enumeration via `getfsstat(2)`. Raw writes go through `/dev/rdiskN`.
//! The privileged helper is launched with Authorization Services; see
//! `privilege.rs` and the platform notes in the documentation for the
//! deprecation and signing constraints of that mechanism.

pub mod cf;
pub mod device;
pub mod discovery;
pub mod privilege;

pub use device::{is_privileged, open_target, prepare_device, revalidate_device};
pub use discovery::discover;
