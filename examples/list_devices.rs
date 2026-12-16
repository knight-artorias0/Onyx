//! Developer diagnostic: print what ONYX discovers on the current machine.
//! Read-only; never opens a device for writing.
//!
//! Run with: cargo run --example list_devices

fn main() {
    match onyx::platform::discover() {
        Ok(d) => {
            println!("platform: {:?}", d.platform);
            for w in &d.warnings {
                println!("warning: {w}");
            }
            for dev in &d.devices {
                println!(
                    "- {} | {} | {} bytes | removable={} bus={:?} system={} ro={} | key={} | volumes={:?}",
                    dev.name,
                    dev.id.path,
                    dev.size_bytes,
                    dev.removable,
                    dev.bus,
                    dev.is_system,
                    dev.read_only,
                    dev.id.key,
                    dev.volumes
                        .iter()
                        .map(|v| format!(
                            "{}({})",
                            v.name,
                            v.mountpoint.as_deref().unwrap_or("unmounted")
                        ))
                        .collect::<Vec<_>>()
                );
            }
            if d.devices.is_empty() {
                println!("(no devices)");
            }
        }
        Err(e) => {
            eprintln!("discovery failed: {e}");
            std::process::exit(1);
        }
    }
}
