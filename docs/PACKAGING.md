# Packaging ONYX

This guide describes how to package ONYX for Linux (Arch, Debian/Ubuntu,
Fedora, AppImage), Windows (EXE/MSI) and macOS (app bundle/DMG), including
signing and notarization notes. Recipe templates live under `packaging/`.

> **Status:** the template files in `packaging/` were authored on Linux and
> are **not executed or validated** in this workspace. Only the Rust build and
> tests are verified here. Adjust paths, maintainer addresses, source URLs,
> dependency names and GUIDs for your distribution before publishing.

## Common preparation (Linux)

Build the release binary and verify the basic CLI:

```sh
cargo build --release --locked
./target/release/onyx --version
./target/release/onyx --list-devices
```

Files installed by the Linux templates:

| File | Destination |
| --- | --- |
| `target/release/onyx` | `/usr/bin/onyx` |
| `packaging/linux/dev.onyx.onyx.desktop` | `/usr/share/applications/dev.onyx.onyx.desktop` |
| `assets/onyx.svg` | `/usr/share/icons/hicolor/scalable/apps/onyx.svg` |
| `LICENSE` | `/usr/share/licenses/onyx/LICENSE` or `/usr/share/doc/onyx/LICENSE` |

Runtime dependencies:

- `polkit` providing `pkexec` and a running polkit authentication agent for
  real-device writes.
- `xdg-desktop-portal` (with a backend appropriate to the desktop) for the
  native file picker used by `rfd`.
- The graphics/windowing libraries linked by `eframe`/`winit`
  (`libgl`/Mesa, Wayland or X11, xkbcommon, fontconfig).

### polkit / pkexec notes

ONYX does not use a setuid binary. The unprivileged GUI starts the same
executable in helper mode:

```
/usr/bin/onyx --helper --request /tmp/onyx-job-.../request.json
```

through `pkexec` (`Command::new(pkexec).arg(...)`, no shell). By default
`pkexec` authenticates against polkit's built-in
`org.freedesktop.policykit.exec` action, which normally requires
administrator authentication and an active authentication agent in the
desktop session. No custom D-Bus service is required.

If a distribution wants a site-specific polkit rule (for example, to require
admin authentication for `/usr/bin/onyx` or restrict it to local active
sessions), install a JavaScript rules file under `/etc/polkit-1/rules.d/`.
Illustrative only — validate against your polkit version before shipping:

```js
polkit.addRule(function(action, subject) {
    if (action.id == "org.freedesktop.policykit.exec" &&
        action.lookup("program") == "/usr/bin/onyx" &&
        subject.local && subject.active) {
        return polkit.Result.AUTH_ADMIN_KEEP;
    }
});
```

The GUI's helper monitor maps `pkexec` exit status 126 to "authorization
cancelled" and 127 to "not authorized". Packaging must not install ONYX as
setuid root and should not encourage running the GUI as root; the helper mode
independently validates requests regardless.

## Arch Linux

Use `packaging/arch/PKGBUILD` as a starting point:

```sh
cd packaging/arch
# Update source=() to the actual release tarball and replace sha256sums=('SKIP')
# with `updpkgsums` output before publishing.
makepkg -si
```

The template depends on `cargo`, `rust>=1.95` and the development packages for
the graphics/windowing stack; runtime dependencies include `polkit` and
`xdg-desktop-portal`. For an AUR submission, add a `.SRCINFO`, use a real
source URL and checksum, and follow AUR packaging conventions.

## Debian / Ubuntu (`.deb`)

### Option A: nFPM (included template)

```sh
cargo install nfpm   # or install nfpm from your distribution
cargo build --release --locked
mkdir -p dist
nfpm package --config packaging/debian/nfpm.yaml --packager deb --target dist/
sudo apt install ./dist/onyx_0.1.3_amd64.deb
```

Edit `arch` (`amd64`, `arm64`, …) and `version`/`release` in
`packaging/debian/nfpm.yaml` for other architectures/releases.

### Option B: `cargo-deb`

`cargo-deb` reads DEB metadata from `[package.metadata.deb]` in `Cargo.toml`.
If you prefer it, add an assets list that installs `target/release/onyx`,
the desktop file, the icon and `LICENSE`, then run:

```sh
cargo install cargo-deb
cargo deb --locked
```

### Option C: native `dpkg-buildpackage`

If your distribution requires source-package builds, create a `debian/`
directory with `control`, `rules`, `changelog`, `copyright` and
`source/format`, have the build call `cargo build --release --locked`, install
the files listed above, and build with `dpkg-buildpackage -us -uc`. None of
these Debian source-package files are included as templates; nFPM is the
lightweight path.

## Fedora / RHEL (`.rpm`)

Create a source tarball, then build with the included spec template:

```sh
tar --exclude=./target --exclude=./.git -czf onyx-0.1.3.tar.gz .
rpmbuild --define "_topdir $PWD/rpmbuild" \
  --define "_sourcedir $PWD" \
  -ba packaging/fedora/onyx.spec
```

Install `rust`, `cargo` and the `-devel` packages listed in `BuildRequires`
before building. The spec installs to standard `%{_bindir}`, `%{_datadir}` and
`%{_licensedir}` paths. Update the changelog and source URL for real
releases. For distro repositories, prefer Fedora's `rust2rpm`/vendored
crate packaging guidelines rather than a network-dependent `cargo build`.

## AppImage

`packaging/appimage/build-appimage.sh` builds a release binary, stages an
`ONYX.AppDir` with `AppRun`, desktop file and icon, and invokes
`appimagetool`:

```sh
# Install or download appimagetool first.
packaging/appimage/build-appimage.sh
chmod +x dist/ONYX-0.1.3-x86_64.AppImage
./dist/ONYX-0.1.3-x86_64.AppImage
```

On systems without FUSE, run the AppImage with
`--appimage-extract-and-run`. The AppImage bundles only the ONYX executable;
system polkit, portal and graphics libraries are still used. Because the GUI
launches the currently running executable through `pkexec`, the helper is
executed from the mounted AppImage path while the application is running;
test this flow on your target distribution, and consider documenting that
real-device writes require `pkexec` and an authentication agent.

## Windows (EXE / MSI)

On a Windows machine with Visual Studio Build Tools (MSVC) and Rust:

```powershell
rustup target add x86_64-pc-windows-msvc
cargo build --release --locked --target x86_64-pc-windows-msvc
.\target\x86_64-pc-windows-msvc\release\onyx.exe --version
```

The standalone `.exe` is usable as-is (the GUI elevates itself via UAC when a
real-device job starts). For an MSI, the repository includes a WiX Toolset v3
template at `packaging/windows/onyx.wxs`. Replace both `PUT-...-GUID-HERE`
placeholders with fresh GUIDs (for example `[guid]::NewGuid()` in PowerShell)
and build on Windows:

```powershell
candle packaging\windows\onyx.wxs -out dist\onyx.wixobj
light dist\onyx.wixobj -out dist\ONYX-0.1.3-x64.msi
```

An NSIS installer can be used instead if WiX is not available. The helper is
the same signed executable launched with the `runas` verb
(`ShellExecuteExW`); no shell or elevated service is installed.

Code signing (recommended to avoid SmartScreen warnings):

```powershell
signtool sign /fd SHA256 /tr http://timestamp.digicert.com /td SHA256 /a `
  target\x86_64-pc-windows-msvc\release\onyx.exe
signtool sign /fd SHA256 /tr http://timestamp.digicert.com /td SHA256 /a `
  dist\ONYX-0.1.3-x64.msi
signtool verify /pa /v dist\ONYX-0.1.3-x64.msi
```

The Windows backend has only passed `cargo check --target
x86_64-pc-windows-msvc` on Linux. Building, installing, signing and running it
on Windows remain unverified; expect platform-specific runtime issues such as
volume locking, ACLs or UAC edge cases that need testing on real hardware.

## macOS (app bundle / DMG)

On macOS with Xcode command-line tools:

```sh
rustup target add x86_64-apple-darwin aarch64-apple-darwin
cargo build --release --locked --target x86_64-apple-darwin
# Optional universal binary:
cargo build --release --locked --target aarch64-apple-darwin
lipo -create \
  target/x86_64-apple-darwin/release/onyx \
  target/aarch64-apple-darwin/release/onyx \
  -output target/release/onyx
packaging/macos/build-dmg.sh
```

`build-dmg.sh` uses `packaging/macos/Info.plist` to assemble `ONYX.app` and
`hdiutil` to produce `dist/ONYX-0.1.3.dmg`. Sign and notarize before
distribution:

```sh
export CODESIGN_IDENTITY="Developer ID Application: Your Name (TEAMID)"
packaging/macos/build-dmg.sh

xcrun notarytool submit dist/ONYX-0.1.3.dmg \
  --keychain-profile "onyx-notary" --wait
xcrun stapler staple dist/ONYX-0.1.3.dmg
spctl --assess --type open --context context:primary-signature --verbose=2 \
  dist/ONYX-0.1.3.dmg
```

Notes and caveats:

- The app must **not** be sandboxed if it is expected to launch an elevated
  helper and open raw devices.
- Signing identity and notarization credentials are environment/Keychain
  specific and are not included in the repository.
- The current helper launch uses Apple's deprecated
  `AuthorizationExecuteWithPrivileges`. It may work for a signed,
  non-sandboxed app, but Apple may restrict it in future macOS versions and it
  has not been runtime-tested here. For a production distribution, prefer a
  signed `SMJobBless` privileged helper or a notarized launchd daemon with a
  narrow XPC interface.
- Hardened runtime may require additional entitlements depending on the final
  helper approach; validate with `codesign --verify` and a clean-machine test.

## Post-packaging verification checklist

1. `onyx --version` prints the expected version and `onyx --list-devices`
   returns valid JSON without modifying any device.
2. The desktop entry launches the GUI with the ONYX icon.
3. With the simulation target enabled, a full simulation job completes with
   "Formatting the simulation target", "Target formatted", write,
   verification and completion screens.
4. With an expendable USB drive, verify the authorization prompt appears, the
   target is unmounted/formatted first, volumes containing existing data do
   not block the operation, and readback verification succeeds.
5. Confirm internal/system disks remain listed as protected and cannot be
   selected.
