//! ONYX — a precise, minimal raw USB imaging utility.
//!
//! The crate is split into an engine (image inspection, checksums, raw flash,
//! verification and benchmarking), platform backends (Linux implemented and
//! tested; Windows/macOS source-level), a privileged helper mode, persisted
//! settings and an egui desktop interface.

pub mod app;
pub mod config;
pub mod engine;
pub mod helper;
pub mod platform;
pub mod ui;
