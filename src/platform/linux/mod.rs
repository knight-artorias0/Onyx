//! Linux platform backend.

pub mod device;
pub mod discovery;
pub mod privilege;

pub use device::{is_privileged, open_target, prepare_device, revalidate_device};
pub use discovery::discover;
