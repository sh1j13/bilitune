%global debug_package %{nil}

Name:           bilimusic
Version:        0.1.0
Release:        1%{?dist}
Summary:        Native Linux/GNOME terminal Bilibili music player in Rust

License:        MIT
URL:            https://github.com/sh1j13/bilimusic-tui
Source0:        %{name}-%{version}.tar.gz
Source1:        %{name}-%{version}-vendor.tar.gz

BuildRequires:  cargo
BuildRequires:  rust >= 1.80
BuildRequires:  gcc
BuildRequires:  pkgconfig(gstreamer-1.0)
BuildRequires:  pkgconfig(gstreamer-audio-1.0)
BuildRequires:  systemd-rpm-macros
BuildRequires:  desktop-file-utils

Requires:       gstreamer1
Requires:       gstreamer1-plugins-base
Requires:       gstreamer1-plugins-good
Requires:       gstreamer1-plugins-bad-free
Requires:       pipewire-gstreamer
Recommends:     kitty
Suggests:       ptyxis

%description
BiliMusic is a lightweight terminal music player for Bilibili built in Rust.
It separates background audio playback into a systemd user daemon (bilimusicd)
backed by GStreamer and PipeWire with full GNOME MPRIS2 media controls, paired
with an interactive ratatui terminal user interface (bilimusic).

%prep
%autosetup -n %{name}-%{version}
tar -xf %{SOURCE1}
mkdir -p .cargo
cat > .cargo/config.toml <<'EOF'
[source.crates-io]
replace-with = "vendored-sources"

[source.vendored-sources]
directory = "vendor"
EOF

%build
cargo build --release --offline --locked --workspace %{?_smp_mflags}

%install
install -Dm0755 target/release/bilimusic %{buildroot}%{_bindir}/bilimusic
install -Dm0755 target/release/bilimusicd %{buildroot}%{_bindir}/bilimusicd

install -dm0755 %{buildroot}%{_datadir}/applications
sed 's|^Exec=ptyxis --new-window -- bilimusic$|Exec=ptyxis --new-window -- %{_bindir}/bilimusic|' \
    packaging/desktop/bilimusic.desktop > %{buildroot}%{_datadir}/applications/bilimusic.desktop
chmod 0644 %{buildroot}%{_datadir}/applications/bilimusic.desktop
desktop-file-validate %{buildroot}%{_datadir}/applications/bilimusic.desktop

install -Dm0644 packaging/icons/bilimusic.svg \
    %{buildroot}%{_datadir}/icons/hicolor/scalable/apps/bilimusic.svg

install -dm0755 %{buildroot}%{_userunitdir}
sed 's|^ExecStart=%%h/.local/bin/bilimusicd$|ExecStart=%{_bindir}/bilimusicd|' \
    packaging/systemd/bilimusic.service > %{buildroot}%{_userunitdir}/bilimusic.service
chmod 0644 %{buildroot}%{_userunitdir}/bilimusic.service

%post
%systemd_user_post bilimusic.service

%preun
%systemd_user_preun bilimusic.service

%postun
%systemd_user_postun_with_restart bilimusic.service

%files
%license LICENSE
%doc README.md
%{_bindir}/bilimusic
%{_bindir}/bilimusicd
%{_datadir}/applications/bilimusic.desktop
%{_datadir}/icons/hicolor/scalable/apps/bilimusic.svg
%{_userunitdir}/bilimusic.service

%changelog
* Fri Dec 25 2026 sh1j13 <109404214+sh1j13@users.noreply.github.com> - 0.1.0-1
- Initial v0.1.0 release of BiliMusic daemon and TUI
