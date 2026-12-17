# ONYX security and safety model

ONYX performs destructive raw writes. This document describes the safeguards
implemented in the codebase and the limitations that remain, especially on
platforms not yet exercised at runtime.

## Goals and non-goals

Goals:

- Never write to system, internal, read-only or unexpected devices.
- Require explicit, informed destructive confirmation from the user.
- Keep raw-device access in a small privileged helper that revalidates
  everything independently and never invokes a shell.
- Handle cancellation and failures safely, flushing/synchronizing where
  possible and reporting incomplete state honestly.
- Keep the pre-write format bounded, predictable and clearly described.

Non-goals:

- ONYX is **not a secure erase tool**. Its pre-write format is a quick format
  that clears partition tables and filesystem signatures; it does not overwrite
  every block of the device with random data or guarantee forensic erasure of
  data outside the written image.
- ONYX does not guarantee bootability. It writes images raw and preserves the
  boot structures present in the image without creating or repairing them.
- The macOS and Windows backends are not runtime-verified in this workspace.

## Safety gates

1. **Device model** (`src/platform/types.rs`)
   - Device paths must match strict per-platform whole-disk patterns:
     `/dev/{sdX,nvmeNnN,mmcblkN,vdX,xvdX,hdX}` on Linux,
     `\\.\PhysicalDriveN` on Windows, `/dev/[r]diskN` on macOS and
     `simulation://onyx` for simulation. Partition paths, traversal, NUL bytes
     and arbitrary paths are rejected.
   - System disks are detected from mount/swap topology and marked `is_system`;
     they are always rejected.
   - Internal fixed disks, read-only disks and zero-capacity devices are
     rejected. Only removable or external-bus devices (and the simulation
     target) are eligible.
   - Images larger than the target are rejected before opening the device.
2. **Confirmation** (`src/app/mod.rs`, `src/ui/mod.rs`)
   - The device screen rescans devices and revalidates the selected device
     against a fresh discovery before opening the confirmation modal.
   - The modal states that ONYX will format the device first, clearing
     partition tables and filesystem signatures, then write the image raw and
     destroy existing data. It requires typing the device node label (or
     `SIMULATE`) and ticking an acknowledgement checkbox.
   - Before starting a job the GUI requires the image hash when pre-flash
     hashing is enabled.
3. **Helper-side revalidation** (`src/engine/runner.rs`, `src/helper.rs`)
   - The helper revalidates protocol version, target safety, path form and
     capacity, canonicalizes and validates the image (regular, non-empty,
     expected size), and re-hashes the image if a digest was supplied.
   - For real devices it re-discovers, re-checks the stable key, path, capacity
     and safety flags, then prepares the device (unmount volumes, disable swap)
     and revalidates once more before opening the device.
   - The target must still match the confirmed capacity and be a whole disk.
4. **Exclusive raw access**
   - Linux: `O_RDWR | O_CLOEXEC | O_NOFOLLOW | O_EXCL`, `fstat` block-device
     check, `flock(LOCK_EX | LOCK_NB)`, capacity recheck against the confirmed
     size, then seek to zero.
   - Windows: `CreateFileW` on `\\.\PhysicalDriveN` with share read/write,
     `FILE_FLAG_NO_BUFFERING | FILE_FLAG_WRITE_THROUGH | FILE_FLAG_SEQUENTIAL_SCAN`,
     whole-disk identity via `IOCTL_STORAGE_GET_DEVICE_NUMBER`, capacity check
     via `IOCTL_DISK_GET_LENGTH_INFO`, and volume lock/dismount via
     `FSCTL_LOCK_VOLUME`/`FSCTL_DISMOUNT_VOLUME`.
   - macOS: `/dev/rdiskN` opened with `O_RDWR | O_CLOEXEC | O_NOFOLLOW`,
     `fstat` character-device check, capacity queried by `DKIOCGETBLOCKSIZE`/
     `DKIOCGETBLOCKCOUNT` and compared with the confirmed size, then seek to
     zero.
5. **Pre-write quick format** (`src/engine/wipe.rs`)
   - Runs only after confirmation, validation, preparation and exclusive open.
   - Zeroes the first and last 16 MiB of the target in 4 MiB chunks (the whole
     target when it is at most 32 MiB), synchronizing each chunk on targets
     with a write-back cache, then flushes and syncs the device and rewinds to
     byte zero. This clears MBR, primary/backup GPT and common filesystem
     superblocks. Middle blocks are not zeroed.
   - Cancellation is checked between chunks; format failure is reported as
     `format_failed` with a recovery hint.
   - Progress is reported in the `Preparing` phase and the result is announced
     before image writing begins.
6. **Flashing and verification** (`src/engine/flash.rs`)
   - Streams the image in buffer-sized chunks (4/8/16 MiB in Settings), handling
     short writes, zero-byte writes and `EINTR`.
   - On Linux each chunk is `fdatasync`ed before progress is reported, so
     speed, ETA and byte counts reflect data actually transferred to the USB
     device instead of dirty page cache, and cancellation remains responsive
     between chunks. Unbuffered/raw targets leave the chunk callback as a
     no-op.
   - Computes SHA-256 while writing, flushes and syncs the target again at the
     end, then reads the written byte range back and compares it byte-for-byte
     and/or by SHA-256 according to settings. A mismatch or short read fails the
     job.
   - On cancellation the target is synchronized best-effort and the job
     reports that the target contains an incomplete image.

## Privilege separation and helper protocol

The GUI never opens a real device unless it is already running as root
(Linux/macOS) or elevated (Windows). Normally it creates a private per-job
directory in the system temp directory (mode `0700` on Unix) containing
`request.json` and later `status.jsonl`. It launches:

```
onyx --helper --request <control-dir>/request.json
```

- **Linux**: via `pkexec` found by absolute lookup in `PATH` or `/usr/bin`,
  with argument vector spawning and no shell. `PKEXEC_UID` (or `SUDO_UID`)
  identifies the requesting user. The helper checks that the request file and
  control directory belong to that user, that the directory is mode `0700`,
  that the request is a regular file within a size limit, that the canonical
  control directory matches the request, and that the status file is created
  exclusively (refusing a pre-existing path or symlink) without following
  symlinks and handed to the requesting user with `fchown` so the unprivileged
  interface can read it. The parent creates `helper.log` with mode `0600` in
  the private control directory and wires it to the helper's stdout/stderr
  before elevation; if the helper exits without a terminal status event, the
  monitor reads that tail and includes it in the failure message instead of
  hiding startup or validation errors behind a generic exit code.
- **Windows**: via `ShellExecuteExW` with the `runas` verb (UAC prompt) and
  `SEE_MASK_NOCLOSEPROCESS` to track the helper process handle. No shell is
  used. The helper validates the request file is regular and its parent is a
  directory.
- **macOS**: via `AuthorizationCreate` +
  `AuthorizationExecuteWithPrivileges`, passing the same arguments, plus
  `helper.pid`/`helper.exit` marker files in the control directory so the GUI
  can poll status. The helper validates request/parent ownership and mode.

The helper writes newline-delimited JSON events (`started`, progress,
messages, `complete`, `cancelled`, `failed`) and exits 0 on completion or clean
cancellation, 1 on failure and 2 on invalid invocation/request. Progress is
throttled in the status file. Cancellation is cooperative via the `cancel`
file and signal handlers on Unix; the monitor terminates the helper if it does
not exit within a deadline, reaps it where a process handle/child exists, and
removes the control directory.

## Destructive confirmation and user expectations

The interface clearly states that the selected target is formatted before the
image is written and that existing data is permanently destroyed. Existing
drive contents are intentionally not a blocker: ONYX clears existing metadata
rather than refusing a non-empty device. A cancelled or failed job can leave
the target formatted and partially written; the UI reports this and advises
re-running the write.

## Known limitations and unverified areas

- **No complete verified real hardware job has finished in this workspace.**
  The host's internal NVMe disk is correctly identified and protected. An
  attempted real USB run with a stale pre-fix debug binary failed at the helper
  status-handshake stage before any device was opened; the current source and
  rebuilt binaries include the status-file ownership handoff and helper
  diagnostics. A later real USB write with the current helper completed format,
  write and synchronization (the drive averaged about 4.5 MB/s), then the job
  was cancelled during readback verification, so a full real-device
  format/write/readback still needs to finish on an expendable USB drive.
  Buffered writes had made progress appear finished at memory speed while the
  drive was still flushing; Linux now synchronizes each write chunk so progress
  and ETA reflect real device throughput. Simulation tests cover the engine,
  format and verification paths on regular files.
- **Interactive elevation has not completed a verified real-device job
  end-to-end** in this workspace; automated GUI/polkit interaction was
  unavailable. The helper protocol itself is covered by the simulation helper
  test.
- **Windows runtime is unverified.** The backend compiles for
  `x86_64-pc-windows-msvc` via `cargo check` only. Control-directory ownership
  and ACL validation are not implemented on non-Unix; the helper checks regular
  file/directory types only. The elevated helper runs under the user's elevated
  token. Windows may hold handles or automount volumes that require additional
  retry/dismount handling not exercised here. `FILE_FLAG_NO_BUFFERING` requires
  sector-aligned transfers; the target wrapper aligns buffer pointer, length
  and offset to the reported sector size and pads the final sector.
- **macOS runtime is unverified.** The backend compiles for
  `x86_64-apple-darwin` via `cargo check` only. `AuthorizationExecuteWithPrivileges`
  is deprecated and may be restricted or removed by Apple; a signed
  `SMJobBless` privileged helper is recommended for production distribution.
  The app must be signed/notarized and not sandboxed for the helper launch
  mechanism to work reliably. Disk Arbitration property keys and raw disk
  behaviour have not been validated on a Mac. The helper marker files are
  written by the root helper with mode `0644` inside the user-owned `0700`
  control directory so the unprivileged monitor can read them.
- **macOS swap** uses files rather than block swap partitions; no swapoff step
  is attempted. The macOS target relies on the kernel's raw character device
  (`/dev/rdiskN`) and does not call `BLKFLSBUF`-style cache flushing.
- **Secure erase is out of scope.** The pre-write format is a bounded quick
  format. Use a dedicated sanitization tool if you need full-media erasure.
- **Bootability is not guaranteed** by a matching checksum or successful
  verification.
