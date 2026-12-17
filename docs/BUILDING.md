# Building ONYX

## Toolchain

- Rust **1.95 or newer** with Cargo (the crate uses edition 2024; development
  used Rust 1.100.1).
- A C linker and the system development libraries for `eframe`/`glow`,
  `winit` and `rfd` (see below).
- A Wayland or X11 session with OpenGL drivers to run the desktop interface.

The Cargo manifest pins dependency versions via `Cargo.lock`. Use `--locked`
for reproducible builds.

## Linux prerequisites

The following packages are sufficient on Debian/Ubuntu:

```sh
sudo apt install build-essential pkg-config \
  libgl1-mesa-dev libxkbcommon-dev libwayland-dev \
  libx11-dev libxcb1-dev libxcursor-dev libxi-dev libxrandr-dev \
  libfontconfig1-dev
```

On Fedora/RHEL-derived distributions:

```sh
sudo dnf install gcc pkgconf-pkg-config \
  mesa-libGL-devel libxkbcommon-devel wayland-devel \
  libX11-devel libxcb-devel libXcursor-devel libXi-devel libXrandr-devel \
  fontconfig-devel
```

On Arch Linux:

```sh
sudo pacman -S --needed base-devel pkgconf libgl wayland libxkbcommon \
  libx11 libxcb libxcursor libxi libxrandr fontconfig
```

Runtime requirements for real-device flashing:

- `polkit` with `pkexec` and a desktop polkit authentication agent (the
  desktop environment normally provides one).
- `xdg-desktop-portal` for the native file picker (the `rfd` dependency is
  built with the `xdg-portal` and `wayland` features).
- A Wayland or X11 session with OpenGL (Mesa or vendor drivers).

## Native Linux build

Debug build and run:

```sh
cargo build
cargo run
```

Optimized release build:

```sh
cargo build --release --locked
./target/release/onyx
```

The release profile uses thin LTO, one codegen unit, optimization level 3 and
strips symbols.

## Tests and checks

```sh
cargo check --all-targets
cargo test --lib
```

Cross-target source checks (install targets once):

```sh
rustup target add x86_64-pc-windows-msvc x86_64-apple-darwin
cargo check --target x86_64-pc-windows-msvc
cargo check --target x86_64-apple-darwin
```

These cross-target commands are compile checks only. They do not link a final
Windows or macOS binary and cannot verify runtime behaviour. A real Windows
build needs the MSVC toolchain on Windows; a real macOS build needs Xcode
command-line tools on macOS.

Formatting (optional):

```sh
cargo fmt --all -- --check
```

## CLI modes and environment

```sh
onyx                      # launch the GUI
onyx --list-devices       # JSON discovery output (read-only)
onyx --version
onyx --help
onyx --helper --request <path>   # internal helper mode
```

The helper mode is launched by the GUI through the OS authorization mechanism
and is not meant to be run interactively. It still validates ownership,
permissions and every request field if invoked manually.

Environment variables:

| Variable | Purpose |
| --- | --- |
| `ONYX_LOG=debug` (or any `env_logger` filter) | Enable diagnostic logging for the GUI/CLI process. |
| `ONYX_DEMO_DEVICES=1` | Add mock devices for UI layout/development only. The helper rejects them. |

On Linux, helper diagnostics are captured automatically in `helper.log` inside
the per-job control directory and surfaced in the interface on early helper
exit, so they do not depend on `ONYX_LOG` surviving `pkexec`'s environment
sanitisation.

Settings are stored at `$XDG_CONFIG_HOME/onyx/settings.json` on Linux,
`%APPDATA%\onyx\settings.json` on Windows and
`~/Library/Application Support/onyx/settings.json` on macOS. Saves are atomic
and use mode `0600` on Unix.

## Using the simulation target

Enable simulation in Settings (on by default), select the `Simulation` target
on the device screen, choose an image and confirm with the phrase `SIMULATE`.
The job runs in-process in a background worker, writes to a sparse temporary
file in a private `onyx-job-*` directory, runs the same pre-write quick format,
flash and readback verification path, then removes the temporary file. It does
not request elevation and never opens a real block device.

## Notes on testing safety

Unit tests use temporary regular files only. No test opens a real block
device, and no test invokes `pkexec` to write hardware. When adding tests,
keep `Target` mocks or `FileTarget` cases isolated from `/dev`, `\\.\` and
`/dev/rdisk` paths.
