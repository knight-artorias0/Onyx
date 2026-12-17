# Template RPM spec. Build from a source tarball named onyx-0.1.2.tar.gz:
#   rpmbuild -ba packaging/fedora/onyx.spec
Name:           onyx
Version:        0.1.2
Release:        1%{?dist}
Summary:        Minimal raw USB imaging utility with verification
License:        MIT
URL:            https://example.invalid/onyx
Source0:        %{name}-%{version}.tar.gz

BuildRequires:  cargo
BuildRequires:  rust >= 1.95
BuildRequires:  pkgconf-pkg-config
BuildRequires:  mesa-libGL-devel
BuildRequires:  libxkbcommon-devel
BuildRequires:  wayland-devel
BuildRequires:  libX11-devel
BuildRequires:  libxcb-devel
BuildRequires:  libXcursor-devel
BuildRequires:  libXi-devel
BuildRequires:  libXrandr-devel
BuildRequires:  fontconfig-devel

Requires:       polkit
Requires:       xdg-desktop-portal

%description
ONYX writes ISO, IMG and raw images directly to removable storage, clears
existing target partition tables and filesystem signatures first, verifies the
written bytes by readback, and protects internal and system disks.

%prep
%autosetup -n %{name}-%{version}

%build
cargo build --release --locked

%install
install -Dm755 target/release/onyx %{buildroot}%{_bindir}/onyx
install -Dm644 packaging/linux/dev.onyx.onyx.desktop \
  %{buildroot}%{_datadir}/applications/dev.onyx.onyx.desktop
install -Dm644 assets/onyx.svg \
  %{buildroot}%{_datadir}/icons/hicolor/scalable/apps/onyx.svg
install -Dm644 LICENSE %{buildroot}%{_licensedir}/%{name}/LICENSE

%files
%license %{_licensedir}/%{name}/LICENSE
%{_bindir}/onyx
%{_datadir}/applications/dev.onyx.onyx.desktop
%{_datadir}/icons/hicolor/scalable/apps/onyx.svg

%changelog
* Thu Dec 17 2026 ONYX Maintainers <maintainers@example.invalid> - 0.1.2-1
- Initial package
