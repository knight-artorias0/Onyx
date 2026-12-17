//! ONYX desktop entry point.
//!
//! Normal launch starts the egui interface. The same executable also serves as
//! the privileged helper (`--helper --request <path>`) and exposes read-only
//! diagnostics (`--list-devices`, `--version`, `--help`).

use std::path::PathBuf;

use onyx::app::OnyxApp;

const USAGE: &str = "\
ONYX — a precise, minimal raw USB imaging utility

USAGE:
    onyx                      Launch the desktop interface
    onyx --list-devices       Print discovered storage devices as JSON (read-only)
    onyx --version            Print the version
    onyx --help               Print this help

PRIVILEGED HELPER (invoked through the operating system's authorization prompt):
    onyx --helper --request <path-to-request.json>

The helper mode is not intended to be run directly by users. The desktop
application launches it through the operating system's authorization mechanism
(pkexec/polkit on Linux, UAC on Windows, Authorization Services on macOS). It
never executes shell commands and independently re-validates every request
before touching a device.
";

fn main() {
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("warn")).init();

    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.first().map(String::as_str) {
        None => run_gui(),
        Some("--helper") => std::process::exit(run_helper_cli(&args[1..])),
        Some("--list-devices") => std::process::exit(list_devices_cli()),
        Some("--version") | Some("-V") => {
            println!("onyx {}", env!("CARGO_PKG_VERSION"));
        }
        Some("--help") | Some("-h") => {
            print!("{USAGE}");
        }
        Some(other) => {
            eprintln!("onyx: unknown argument '{other}'");
            eprintln!("Run 'onyx --help' for usage.");
            std::process::exit(2);
        }
    }
}

fn run_helper_cli(args: &[String]) -> i32 {
    match parse_request_arg(args) {
        Ok(path) => onyx::helper::run_helper(&path),
        Err(message) => {
            eprintln!("onyx helper: {message}");
            eprintln!("usage: onyx --helper --request <path-to-request.json>");
            2
        }
    }
}

fn parse_request_arg(args: &[String]) -> Result<PathBuf, String> {
    let mut path: Option<PathBuf> = None;
    let mut i = 0;
    while i < args.len() {
        let arg = &args[i];
        if arg == "--request" {
            let value = args
                .get(i + 1)
                .ok_or_else(|| "--request requires a file path".to_string())?;
            if path.is_some() {
                return Err("--request was given more than once".to_string());
            }
            path = Some(PathBuf::from(value));
            i += 2;
        } else if let Some(value) = arg.strip_prefix("--request=") {
            if path.is_some() {
                return Err("--request was given more than once".to_string());
            }
            if value.is_empty() {
                return Err("--request requires a file path".to_string());
            }
            path = Some(PathBuf::from(value));
            i += 1;
        } else {
            return Err(format!("unexpected argument '{arg}'"));
        }
    }
    path.ok_or_else(|| "--request <path> is required".to_string())
}

fn list_devices_cli() -> i32 {
    match onyx::platform::discover() {
        Ok(discovery) => {
            match serde_json::to_string_pretty(&discovery) {
                Ok(json) => println!("{json}"),
                Err(e) => {
                    eprintln!("onyx: could not encode devices: {e}");
                    return 1;
                }
            }
            0
        }
        Err(e) => {
            eprintln!("onyx: device discovery failed: {e}");
            1
        }
    }
}

fn run_gui() {
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("ONYX")
            .with_app_id("onyx")
            .with_inner_size([1120.0, 780.0])
            .with_min_inner_size([960.0, 680.0]),
        ..Default::default()
    };

    let result = eframe::run_native(
        "ONYX",
        options,
        Box::new(|cc| Ok(Box::new(OnyxApp::new(cc)))),
    );
    if let Err(e) = result {
        eprintln!("onyx: could not start the desktop interface: {e}");
        eprintln!(
            "Check that a graphical display (Wayland or X11) and OpenGL drivers are available."
        );
        std::process::exit(1);
    }
}
