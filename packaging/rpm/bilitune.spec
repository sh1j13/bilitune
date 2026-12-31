%global debug_package %{nil}

Name:           bilitune
Version:        1.0.3
Release:        1%{?dist}
Summary:        Native Linux/GNOME terminal Bilibili music player in Rust

License:        MIT
URL:            https://github.com/sh1j13/bilitune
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
BiliTune is a lightweight terminal music player for Bilibili built in Rust.
It separates background audio playback into a systemd user daemon (bilituned)
backed by GStreamer and PipeWire with full GNOME MPRIS2 media controls, paired
with an interactive ratatui terminal user interface (bilitune).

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
install -Dm0755 target/release/bilitune %{buildroot}%{_bindir}/bilitune
install -Dm0755 target/release/bilituned %{buildroot}%{_bindir}/bilituned

install -dm0755 %{buildroot}%{_datadir}/applications
sed 's|-- bilitune|-- %{_bindir}/bilitune|g' \
    packaging/desktop/bilitune.desktop > %{buildroot}%{_datadir}/applications/bilitune.desktop
chmod 0644 %{buildroot}%{_datadir}/applications/bilitune.desktop
desktop-file-validate %{buildroot}%{_datadir}/applications/bilitune.desktop

install -Dm0644 packaging/icons/bilitune.svg \
    %{buildroot}%{_datadir}/icons/hicolor/scalable/apps/bilitune.svg

install -dm0755 %{buildroot}%{_userunitdir}
sed 's|^ExecStart=%%h/.local/bin/bilituned$|ExecStart=%{_bindir}/bilituned|' \
    packaging/systemd/bilituned.service > %{buildroot}%{_userunitdir}/bilituned.service
chmod 0644 %{buildroot}%{_userunitdir}/bilituned.service

%post
%systemd_user_post bilituned.service

%preun
%systemd_user_preun bilituned.service

%postun
%systemd_user_postun_with_restart bilituned.service

%files
%license LICENSE
%doc README.md
%{_bindir}/bilitune
%{_bindir}/bilituned
%{_datadir}/applications/bilitune.desktop
%{_datadir}/icons/hicolor/scalable/apps/bilitune.svg
%{_userunitdir}/bilituned.service

%changelog
* Thu Dec 31 2026 sh1j13 <109404214+sh1j13@users.noreply.github.com> - 1.0.3-1
- Prefer official music_title and singer fields in Bilibili toplist parsing (falling back to creation_title / creation_nickname)

* Sat Dec 26 2026 sh1j13 <109404214+sh1j13@users.noreply.github.com> - 1.0.2-1
- Prefer official UPOS CDN mirrors over MCDN/P2P nodes for DASH audio
- Rotate through backup_urls on playback recovery retries
- Include Origin header alongside Referer in GStreamer HTTP source

* Sat Dec 26 2026 sh1j13 <109404214+sh1j13@users.noreply.github.com> - 1.0.1-1
- Auto-skip to next track when GStreamer playback error exhausts recovery retries
- Ensure bilituned.service starts after graphical-session.target and uses direct GIO proxy resolver
- Prefer kitty in desktop launcher with ptyxis fallback

* Sat Dec 26 2026 sh1j13 <109404214+sh1j13@users.noreply.github.com> - 1.0.0-1
- Formal v1.0.0 release as BiliTune (bilitune / bilituned)
- 6 16-bit pixel decks, font-independent built-in icons, Plan B dynamic top bar
- Floating queue popup, error auto-skip, Personal Center with listening rankings & annual tags

* Fri Dec 25 2026 sh1j13 <109404214+sh1j13@users.noreply.github.com> - 0.1.0-1
- Initial v0.1.0 release of BiliTune daemon and TUI
