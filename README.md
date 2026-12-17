# ONYX

ONYX is a minimal, monochrome raw USB imaging utility written in Rust with
`egui`/`eframe`. It writes ISO, IMG and raw images directly to removable or
external storage, clears existing target metadata first, verifies the copy by
reading every byte back, and refuses to touch the disk backing the running
operating system.

ONYX is a native desktop application: there is no Electron, webview, Python or
shell-scripted flashing engine. All storage access uses native OS APIs.

## What it does

- **Image inspection** — recognises ISO/IMG/RAW by content and extension,
  reads MBR/GPT/ESP/BIOS boot records, ISO 9660 and UDF descriptors, and
  reports hybrid images. Warnings are informational and never block flashing.
- **Pre-write format** — before writing the image, ONYX quick-formats the
  selected target: it zeroes the first and last 16 MiB (the whole target if it
  is 32 MiB or smaller), clearing primary and backup GPT headers, MBR and
  common filesystem signatures, then flushes/syncs and rewinds to byte zero.
  Existing partitions, mounted volumes or filesystem signatures on the target
  no longer prevent flashing. This is a quick format, not a secure erase.
- **Device selection** — automatic refresh, stable serial/WWID-based
  identities, bus/removable/fixed classification, negotiated USB link-speed
  reporting (`USB 2.0`, `USB 3.0`, …), and explicit protection of internal
  disks, system disks, read-only devices and active swap. A clearly labelled
  simulation target writes to a temporary file and never touches hardware.
- **Raw flashing** — sequential buffered I/O with a configurable 4/8/16 MiB
  buffer, explicit handling of partial writes and `EINTR`, per-chunk device
  synchronization on Linux (so progress and speed track real USB throughput
  rather than page cache) plus a final flush + device sync, live and average
  speed, ETA, byte counters, cooperative cancellation, and structured
  permission/disconnect/I/O errors. The image is streamed, never loaded wholly
  into memory.
- **Verification** — byte-for-byte comparison and/or SHA-256 readback
  verification, with mismatch, short-read and cancellation failures reported
  as errors rather than success. Verification can be toggled for a single job
  in the confirmation dialog (it adds a full readback pass) without changing
  the saved default.
- **Destructive confirmation** — revalidates the device against a fresh scan,
  requires typing the device node (or `SIMULATE`) and ticking an
  acknowledgement that includes formatting and permanent data loss.
- **Settings** — verification mode (byte-for-byte default, SHA-256, off),
  buffer size, buffer benchmark on a temporary file, simulation toggle,
  auto-refresh, pre-flash image hashing, fixed Onyx monochrome theme and app
  information. Settings persist as JSON under the user configuration directory.
- **Privilege separation** — the GUI runs unprivileged and launches the same
  binary as a helper through the OS authorization mechanism (polkit/pkexec on
  Linux, UAC on Windows, Authorization Services on macOS). The helper
  independently re-discovers and re-validates the target, re-hashes the image,
  unmounts volumes/disables swap, opens the whole disk exclusively, formats and
  flashes. It never executes shell commands.

## Important limitation: bootability

ONYX writes images raw and preserves whatever boot structures the image
contains; it does not rebuild partition tables or create bootloaders. Image
inspection is read-only and cannot guarantee that a machine will boot from the
result. Success means every byte was written, synchronized and verified, not
that firmware or Secure Boot will accept the image.

## Performance and slow USB drives

ONYX streams data sequentially with a configurable 4/8/16 MiB buffer and, on
Linux, synchronizes every chunk so the displayed speed, ETA and byte count
track data the device has actually accepted instead of dirty page cache. Write
throughput is still bounded by the target hardware: an old USB 2.0 flash drive
on a 480 Mbps link typically sustains only about 4–15 MB/s, so a 4 GB image
takes roughly 5–15 minutes no matter how fast the host software is. The device
list and confirmation dialog show the negotiated USB link speed when the
platform reports it (`USB 2.0`, `USB 3.0`, and so on); a USB 3.x drive or fast
SSD-class device is required for dramatically faster writes.

Verification adds a full readback pass, which on a slow drive can take as long
as writing. The confirmation dialog has a **Verify the write after flashing**
checkbox for that job; leaving it off skips readback for the fastest possible
write (the saved default in Settings remains byte-for-byte verification).

## Platform status

| Platform | Backend | Verified in this repository |
| --- | --- | --- |
| Linux | sysfs/proc discovery, `/dev/...` raw block devices, `umount2`/`swapoff`, `O_EXCL`+`flock`, `pkexec` helper, polkit | Built and unit-tested on Linux (110 library tests). Discovery checked against the host's internal NVMe disk. GUI launched on Wayland. A real USB run through `pkexec` completed format, write and sync, then was cancelled during readback verification. **A complete real write + verification has not yet finished end-to-end**; the helper protocol is covered by simulation and unit tests. |
| Windows | SetupAPI + storage IOCTLs, `\\.\PhysicalDriveN`, unbuffered/write-through I/O, volume lock/dismount, UAC `runas` helper | Source implemented and `cargo check --target x86_64-pc-windows-msvc` passes. **Not built or run on Windows; runtime behaviour is unverified.** |
| macOS | Disk Arbitration metadata, `/dev/diskN` discovery, `/dev/rdiskN` raw access, `unmount(2)`, Authorization Services helper | Source implemented and `cargo check --target x86_64-apple-darwin` passes. **Not built or run on macOS; runtime behaviour is unverified.** The legacy Authorization Services launch API is deprecated and may need a signed `SMJobBless` helper in production. |
| Other OS | Explicit unsupported fallback | Not supported. |

Only Linux has been exercised on real hardware in this workspace, and only for
discovery and simulation. No real block device was written during development
or testing.

## Build and run

Requirements: Rust 1.95 or newer (edition 2024), Cargo, and a graphical
session with OpenGL and Wayland or X11. Linux also needs native development
packages for the windowing/GL stack (see [docs/BUILDING.md](docs/BUILDING.md)).

```sh
cargo run --release
```

Other CLI modes:

```sh
onyx --list-devices     # print discovered devices as JSON (read-only)
onyx --version
onyx --help
```

Diagnostics:

```sh
ONYX_LOG=debug onyx
ONYX_DEMO_DEVICES=1 onyx   # show mock devices for UI development only
```

`ONYX_DEMO_DEVICES` devices are display-only development fixtures; the helper
rejects them during revalidation. Use the simulation target for end-to-end
tests without hardware.

## Tests

```sh
cargo test --lib
cargo check --all-targets
cargo check --target x86_64-pc-windows-msvc
cargo check --target x86_64-apple-darwin
```

The library tests cover image format/boot inspection, partial writes and
`EINTR`, per-chunk synchronization and buffer boundaries, progress/speed/ETA
math (including the syncing-phase spike regression), checksums, verification
mismatch/cancel handling, error classification, pre-flash format semantics
(head/tail clearing, small-target clearing, rewind), device safety and path
validation, simulation job protocol and cancellation, terminal status event
round-trips, helper startup diagnostics, the full helper simulation event
stream, helper monitor lifecycle, benchmark cleanup and settings persistence.
Tests never open real block devices.

On Linux the privileged helper's stdout/stderr are captured in a private
`helper.log` inside the per-job control directory, and any helper output is
shown in the interface if the helper exits before reporting a terminal event.

## Documentation

- [docs/BUILDING.md](docs/BUILDING.md) — toolchains, dependencies, build/debug/
  release commands, cross-target checks and test instructions.
- [docs/SECURITY.md](docs/SECURITY.md) — threat model, safety gates, helper
  protocol, elevation and known platform caveats.
- [docs/PACKAGING.md](docs/PACKAGING.md) — Arch, Debian/Ubuntu, Fedora,
  AppImage, Windows EXE/MSI and macOS DMG packaging plus signing/notarization.
- `packaging/` — recipe templates referenced by the packaging guide.

## Project structure

```
src/
  main.rs            CLI entry: GUI, helper mode, --list-devices, --version
  lib.rs             library exports
  helper.rs          privileged helper entry and control-directory validation
  config.rs          JSON settings persistence
  app/               application controller and UI state
  ui/                egui screens: home, image, device, flashing, completion,
                     settings, theme and shared widgets
  engine/
    flash.rs         Target abstraction, buffered raw writer, verification pass
    wipe.rs          pre-write quick format
    runner.rs        job protocol, helper monitor, orchestration
    image.rs         image format and boot-structure inspection
    checksum.rs      SHA-256 helpers
    verify.rs        verification modes and reports
    progress.rs      progress, speed, ETA tracking
    bench.rs         temporary-file buffer benchmark
    errors.rs        structured errors with recovery hints
  platform/
    types.rs         device model, path validation, safety rules
    mock.rs          simulation target and demo fixtures
    linux/           sysfs/proc discovery, raw block device, pkexec privilege
    windows/         SetupAPI/IOCTL discovery, raw disk, UAC privilege
    macos/           Disk Arbitration discovery, raw disk, Authorization
assets/fonts/        vendored Inter font faces and licence
examples/            read-only device listing example
docs/                build, security and packaging documentation
packaging/           distribution recipe templates
```

## License

MIT (see [LICENSE](LICENSE)). Vendored Inter fonts are licensed under the SIL
Open Font License; see `assets/fonts/Inter-LICENSE.txt`.
