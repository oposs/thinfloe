# Local labwc rebuild.
#
# The labwc release LABWC_VERSION (0.9.x, the bug-fix line that still builds
# on Ubuntu's wlroots 0.19) is packaged with the debian/ directory of
# Ubuntu's own labwc source package, which carries no patches of its own.
# The source comes from the upstream tag and must match LABWC_COMMIT.
#
# Ubuntu's labwc clamps fullscreen windows to a single output and does
# not implement zwp_xwayland_keyboard_grab_manager_v1. Both are patched here,
# and so is the focus a new always-on-bottom window takes from a fullscreen
# one (0003-fullscreen-keeps-focus.patch), and zwp_keyboard_shortcuts_inhibit_
# manager_v1 is added for native Wayland clients such as OxuLnk
# (0004-keyboard-shortcuts-inhibit.patch), and labwc no longer loads its
# default keybindings when rc.xml defines none
# (0005-no-default-keybinds.patch), and a keybinding marked
# allowWhenInhibited="yes" still runs under a keyboard grab or shortcuts
# inhibitor (0006-keybind-allow-when-inhibited.patch), but no keybinding
# runs while a layer surface with a shortcuts inhibitor, the Deskflow
# capture strip, has the keyboard (0007-layer-inhibitor-blocks-all-keybinds.patch),
# and a window that goes fullscreen comes to the front (0008-fullscreen-raises.patch);
# see docs/superpowers/specs/2026-07-27-labwc-multimonitor-fullscreen-design.md.
#
# Patches live in containers/ubuntu/patches/ and are appended to the source
# package's quilt series in filename order. dpkg-buildpackage applies them, so
# a patch that no longer applies fails the build loudly instead of being
# silently skipped.
FROM ubuntu:26.04 AS labwc-build
ARG DEBIAN_FRONTEND=noninteractive
ENV DEBEMAIL=thinfloe@localhost DEBFULLNAME=thinfloe

RUN sed -i 's/^Types: deb$/Types: deb deb-src/' \
        /etc/apt/sources.list.d/ubuntu.sources && \
    apt-get update && \
    apt-get install -yq --no-install-recommends \
        build-essential devscripts dpkg-dev quilt ca-certificates git && \
    apt-get build-dep -yq labwc

ARG LABWC_VERSION=0.9.8
ARG LABWC_COMMIT=42bee04163149e4209517d645435156ca8aff6de
WORKDIR /build
RUN set -eu; \
    apt-get update; \
    apt-get source labwc; \
    mv labwc-*/debian /build/debian.ubuntu; \
    rm -rf labwc-* labwc_*; \
    git clone --quiet --depth 1 --branch "$LABWC_VERSION" \
        https://github.com/labwc/labwc.git "labwc-$LABWC_VERSION"; \
    test "$(git -C "labwc-$LABWC_VERSION" rev-parse HEAD)" = "$LABWC_COMMIT"; \
    rm -rf "labwc-$LABWC_VERSION/.git"; \
    mv /build/debian.ubuntu "labwc-$LABWC_VERSION/debian"

COPY containers/ubuntu/patches/ /patches/
RUN set -eu; \
    cd "/build/labwc-$LABWC_VERSION"; \
    mkdir -p debian/patches; \
    touch debian/patches/series; \
    for p in /patches/*.patch; do \
        [ -e "$p" ] || continue; \
        cp "$p" debian/patches/; \
        basename "$p" >> debian/patches/series; \
    done; \
    dch --newversion "$LABWC_VERSION-1+thinfloe1" --distribution unstable \
        "thinfloe: upstream $LABWC_VERSION with local patches"; \
    DEB_BUILD_OPTIONS=parallel=4 dpkg-buildpackage -b -uc -us; \
    mkdir -p /out; \
    cp /build/labwc_*.deb /out/

# thinfloe-menu, the tile grid that is the body of the session. See
# docs/superpowers/specs/2026-10-01-tile-menu-design.md.
#
# The toolchain comes from rustup, pinned by the crate's rust-toolchain.toml:
# egui 0.38 needs Rust 1.95 and Ubuntu 26.04's archive rustc is 1.93.
# Cargo.lock is committed and --locked makes a drifted lock fail the build
# instead of silently resolving something untested.
FROM ubuntu:26.04 AS menu-build
ARG DEBIAN_FRONTEND=noninteractive
RUN apt-get update && \
    apt-get install -yq --no-install-recommends rustup ca-certificates gcc libc6-dev git
ENV RUSTUP_HOME=/opt/rustup CARGO_HOME=/opt/cargo
# FloeDrop: the Owly radio service owlyd from Owly v0.4.3, stripped. It sits
# before the COPY of the menu and share sources so a change there does not
# rebuild it. The commit is pinned here and in src/thinfloe-share/Cargo.toml;
# keep the two in step. OWLY_TOOLCHAIN is the toolchain of the two crates.
# The three cargo builds keep their target directories in a cache mount
# (/cargo-target, one directory per crate), so a build after a change to the
# sources compiles only what changed. The mount is no part of any layer; the
# Makefile's BUILD_CACHE says where podman keeps it (docs/release-ci.md).
# Cargo judges a local crate fresh by mtime, and every checkout on a host
# shares the mount: sources from another worktree, older than the cached
# binary, were taken as built and the image got that worktree's menu. So the
# menu and share builds pass TF_SOURCE_KEY, a hash of the copied sources
# (the empty list's hash means find found nothing); the crates read it with
# option_env!, the menu in its library, cargo rebuilds when it changes, and
# test-source-key.sh finds it in the image's binaries. The key is computed
# here and in test/integration/lib/source-key.sh alike; keep them in step.
ARG OWLY_REV=21171d8f9a08bfa2c625a1fa338e877a67913e54
ARG OWLY_TOOLCHAIN=1.96.0
RUN --mount=type=cache,id=thinfloe-cargo-target,target=/cargo-target,sharing=locked set -eu; \
    rustup toolchain install "$OWLY_TOOLCHAIN" --profile minimal; \
    export CARGO_TARGET_DIR=/cargo-target/owly; \
    mkdir /build-owly; cd /build-owly; \
    git init -q; \
    git fetch -q --depth 1 https://github.com/t4t5/owly "$OWLY_REV"; \
    git checkout -q FETCH_HEAD; \
    test "$(git rev-parse HEAD)" = "$OWLY_REV"; \
    CARGO_PROFILE_RELEASE_STRIP=true CARGO_BUILD_JOBS=4 rustup run "$OWLY_TOOLCHAIN" cargo build --release --locked -j 4 -p owlyd; \
    install -D -m 0755 "$CARGO_TARGET_DIR"/release/owlyd /out/usr/lib/owly/owlyd; \
    cmp "$CARGO_TARGET_DIR"/release/owlyd /out/usr/lib/owly/owlyd
# The tree mirrors the repository: migrate.rs embeds the home templates from
# overlay/home/tfuser/.config/thinfloe by a path relative to its own file.
COPY src/thinfloe-menu/ /build/src/thinfloe-menu/
COPY src/thinfloe-share/ /build/src/thinfloe-share/
COPY overlay/home/tfuser/.config/thinfloe/ /build/overlay/home/tfuser/.config/thinfloe/
# FloeDrop: thinfloe-share, built from the crate copied above. Its Owly
# dependency is pinned in Cargo.toml to the same commit as OWLY_REV above.
WORKDIR /build/src/thinfloe-share
RUN --mount=type=cache,id=thinfloe-cargo-target,target=/cargo-target,sharing=locked set -eu; \
    toolchain=$(sed -n 's/^channel = "\(.*\)"$/\1/p' rust-toolchain.toml); \
    rustup toolchain install "$toolchain" --profile minimal; \
    export CARGO_TARGET_DIR=/cargo-target/share; \
    TF_SOURCE_KEY=$(cd /build && find src/thinfloe-share -path src/thinfloe-share/target -prune -o -type f ! -name '*~' -print | LC_ALL=C sort | xargs -r -d '\n' sha256sum | sha256sum | cut -c1-64); \
    test "$TF_SOURCE_KEY" != e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855; export TF_SOURCE_KEY; \
    CARGO_BUILD_JOBS=4 rustup run "$toolchain" cargo build --release --locked -j 4; \
    install -D -m 0755 "$CARGO_TARGET_DIR"/release/thinfloe-share /out/usr/bin/thinfloe-share; \
    cmp "$CARGO_TARGET_DIR"/release/thinfloe-share /out/usr/bin/thinfloe-share
WORKDIR /build/src/thinfloe-menu
RUN --mount=type=cache,id=thinfloe-cargo-target,target=/cargo-target,sharing=locked set -eu; \
    toolchain=$(sed -n 's/^channel = "\(.*\)"$/\1/p' rust-toolchain.toml); \
    export CARGO_TARGET_DIR=/cargo-target/menu; \
    TF_SOURCE_KEY=$(cd /build && find src/thinfloe-menu overlay/home/tfuser/.config/thinfloe -path src/thinfloe-menu/target -prune -o -type f ! -name '*~' -print | LC_ALL=C sort | xargs -r -d '\n' sha256sum | sha256sum | cut -c1-64); \
    test "$TF_SOURCE_KEY" != e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855; export TF_SOURCE_KEY; \
    CARGO_BUILD_JOBS=4 rustup run "$toolchain" cargo build --release --locked -j 4; \
    install -D -m 0755 "$CARGO_TARGET_DIR"/release/thinfloe-menu /out/usr/bin/thinfloe-menu; \
    # A zero-filled copy was once seen on /scratch; compare, do not trust.
    cmp "$CARGO_TARGET_DIR"/release/thinfloe-menu /out/usr/bin/thinfloe-menu; \
    install -D -m 0644 -t /out/usr/share/thinfloe/icons icons/*.svg icons/LICENSE; \
    # Fonts linked into the menu, whose licences ask to travel with them:
    # egui's built-in set (Ubuntu Light, Hack, Noto Emoji, the emoji and
    # egui icon fonts) and Inter, the font shadcn-egui always links.
    one() { set -- $1; test $# = 1 && test -d "$1" || { echo "want one dir, got: $*" >&2; exit 1; }; echo "$1"; }; \
    egui_fonts=$(one "$CARGO_HOME/registry/src/*/epaint_default_fonts-*")/fonts; \
    install -D -m 0644 -t /out/usr/share/thinfloe/fonts/egui "$egui_fonts"/*.txt; \
    inter_font=$(one "$CARGO_HOME/registry/src/*/shadcn-egui-font-inter-*"); \
    install -D -m 0644 "$inter_font"/LICENSE-FONT.txt /out/usr/share/thinfloe/fonts/Inter-OFL.txt; \
    install -D -m 0644 assets/Geo-Oblique.ttf /out/usr/share/fonts/truetype/thinfloe/Geo-Oblique.ttf; \
    install -D -m 0644 assets/Geo-OFL.txt /out/usr/share/thinfloe/fonts/Geo-OFL.txt

# The boot screen's images, rendered from brand/*.svg. rsvg-convert stays in
# this stage, so neither it nor librsvg reaches the image. The word "ThinFloe"
# is outlines in logo-wordmark.svg (scripts/wordmark-svg.py), so no font is
# needed here. Sizes are for a 1920 px wide screen; thinfloe.script scales the
# glow and the bar. The logo is rendered at the widths the script picks from
# (640 px times 1/2, 2/3, 3/4, 1, 4/3, 3/2, 2) and drawn unscaled, because
# Image.Scale blurs its edges.
FROM ubuntu:26.04 AS plymouth-art
ARG DEBIAN_FRONTEND=noninteractive
RUN apt-get update && \
    apt-get install -yq --no-install-recommends librsvg2-bin
COPY brand/ /brand/
RUN set -eu; mkdir -p /out; \
    for w in 320 427 480 640 853 960 1280; do \
        rsvg-convert -w "$w" /brand/logo-wordmark.svg -o "/out/logo-$w.png"; \
    done; \
    rsvg-convert /brand/boot-glow.svg -o /out/glow.png; \
    rsvg-convert /brand/boot-bar-track.svg -o /out/bar-track.png; \
    rsvg-convert /brand/boot-bar-fill.svg -o /out/bar-fill.png

FROM ubuntu:26.04
ARG DEBIAN_FRONTEND=noninteractive

# The base image's dpkg excludes drop every LC_MESSAGES/*.mo, but
# gnu-coreutils also ships LC_TIME/coreutils.mo in each language as a link
# into LC_MESSAGES, which that pattern does not match: 45 dangling links.
# Exclude LC_TIME/*.mo as well and unpack gnu-coreutils again (below, with
# the upgrade), so the exclude covers what the base image already holds.
# slim-rootfs.sh fails the build on any dangling link.
RUN printf 'path-exclude=/usr/share/locale/*/LC_TIME/*.mo\n' >/etc/dpkg/dpkg.cfg.d/thinfloe-excludes

# Update and install base packages in single layer to avoid stale cache.
#
# xcursor-themes ships Xcursor pointer theme files (whiteglass, redglass,
# handhelds) in this image. It used to arrive transitively via lxterminal
# (GTK) / xorg; both are gone now. Installing the package alone is not
# enough to get a visible pointer, though: it registers its themes with
# update-alternatives at priority 20, below x11-common's core.theme at
# priority 30, so the x-cursor-theme alternative still resolves to
# core.theme - which inherits from "core", the X server's built-in cursor
# font, meaningless to a Wayland compositor. XCURSOR_THEME in
# overlay/etc/thinfloe/labwc/environment is what actually selects
# xcursor-themes' whiteglass theme; both the package and that setting are
# required.
#
# ddcutil is for the brightness keys: thinfloe-menu --osd sets a monitor's
# brightness over DDC/CI with it. The package brings the udev rule that gives
# the seat's user the GPU's /dev/i2c-* (60-ddcutil-i2c.rules, uaccess);
# i2c-dev is loaded by overlay/etc/modules-load.d/thinfloe-i2c.conf.
#
# systemd-resolved is only downloaded here and installed in the next RUN, see
# there.
RUN apt-get update && apt-get upgrade -y && apt-get install -yq --reinstall gnu-coreutils && \
    apt-get install -yq \
    --no-install-recommends --no-install-suggests \
    systemd-sysv \
    vim-tiny \
    wireguard \
    resolvconf-admin \
    openssh-server \
    sudo \
    curl \
    ca-certificates \
    iproute2 \
    iw \
    wpasupplicant \
    netplan.io \
    less \
    chrony \
    tzdata \
    inotify-tools \
    joe \
    net-tools \
    pciutils \
    iputils-ping \
    locales \
    rsync \
    unzip \
    bluetooth \
    xwayland \
    foot \
    foot-terminfo \
    grim \
    slurp \
    wl-clipboard \
    kanshi \
    wlr-randr \
    swayidle \
    wlopm \
    xfonts-base \
    fonts-dejavu-core \
    xcursor-themes \
    pipewire \
    pipewire-pulse \
    pipewire-alsa \
    pipewire-audio \
    wireplumber \
    libspa-0.2-bluetooth \
    pulseaudio-utils \
    alsa-utils \
    ddcutil \
    plymouth \
    plymouth-themes \
    plymouth-theme-spinner \
    intel-microcode \
    linux-image-generic \
    linux-firmware-minimal \
    linux-firmware-intel-graphics \
    linux-firmware-amd-graphics \
    linux-firmware-intel-wireless \
    linux-firmware-realtek \
    firmware-sof-signed \
    dracut \
    dracut-network \
    squashfs-tools \
    zstd \
    wget \
    dosfstools \
    parted \
    fdisk \
    gdisk \
    python3 \
    vainfo \
    intel-media-va-driver \
    i965-va-driver && \
    apt-get install -yq --download-only --no-install-recommends systemd-resolved

# The systemd-resolved postinst turns /etc/resolv.conf into a link to
# ../run/systemd/resolve/stub-resolv.conf. In a networked RUN podman
# bind-mounts its own resolv.conf there, so the postinst printed "mv: cannot
# move '/etc/resolv.conf'" and "Cannot install symlink" and the image had no
# /etc/resolv.conf until un-dockerize.service made one late in the boot.
# Without a network podman mounts nothing, the postinst succeeds, and the
# later RUNs get podman's resolv.conf at the link's target instead. The empty
# backup of podman's placeholder file is removed.
RUN --network=none apt-get install -yq --no-install-recommends systemd-resolved && \
    test "$(readlink /etc/resolv.conf)" = ../run/systemd/resolve/stub-resolv.conf && \
    rm -f /etc/.resolv.conf.systemd-resolved.bak

# vim-tiny registers vi, view, ex and editor, but not vim. Admins type vim.
RUN update-alternatives --install /usr/bin/vim vim /usr/bin/vim.tiny 10

# Set ping setuid
RUN chmod u+s /usr/bin/ping

# ThinLinc and OxuLnk are add-ons: the user ticks them in Settings and
# thinfloe-addon installs them at boot from the boot stick. The image carries
# the libraries they need and neither client. ThinLinc has no Depends:.
# OxuLnk's Depends: are listed here; libxrandr2 is for vncviewer, which
# dlopens libXrandr.so.2 and so declares nothing.
# test/integration/test-addon-deps.sh installs both clients and runs ldd.
# xkb-data (last) is not an add-on library: it is the layout list of the
# menu's Keyboard tab (/usr/share/X11/xkb/rules/evdev.xml).
RUN apt-get update && apt-get install -yq --no-install-recommends \
    libasound2t64 \
    libva-drm2 \
    libva2 \
    libx11-6 \
    libx11-xcb1 \
    libxcb1 \
    libxcursor1 \
    libxi6 \
    libxkbcommon-x11-0 \
    libxkbcommon0 \
    libxrandr2 \
    xkb-data

# labwc comes from the local rebuild above, not the archive. apt resolves its
# dependencies from the .deb's own control fields. 0.9.8-1+thinfloe1 sorts above
# the archive's 0.9.3-1, so a later apt-get upgrade will not replace it.
COPY --from=labwc-build /out/ /tmp/labwc-deb/
# Every RUN that lets apt download runs apt-get update itself: the package
# lists of a cached layer above can be older than the archive, which then
# answers 404 (guard: test-dockerfile-builds.sh).
RUN apt-get update && \
    apt-get install -yq --no-install-recommends --no-install-suggests /tmp/labwc-deb/labwc_*.deb && \
    rm -rf /tmp/labwc-deb

# Smalti, the pixel font of the foot terminal (/etc/xdg/foot/foot.ini). It is
# not in the Ubuntu archive; the release .deb is pinned by version and hash.
ARG SMALTI_VERSION=0.4.0
ARG SMALTI_SHA256=242ccd28a77974e779ea60d42018b9eb49a3ba9bb042c0321808b872b4dc02d4
RUN curl -fsSL -o /tmp/fonts-smalti.deb \
        "https://github.com/oetiker/smalti/releases/download/v${SMALTI_VERSION}/fonts-smalti_${SMALTI_VERSION}-1_all.deb" && \
    echo "${SMALTI_SHA256}  /tmp/fonts-smalti.deb" | sha256sum -c - && \
    apt-get update && \
    apt-get install -yq --no-install-recommends /tmp/fonts-smalti.deb && \
    rm -f /tmp/fonts-smalti.deb

# fat32expander grows the ESP in the initramfs (90thinfloe/grow-esp.sh). A
# static binary, not in the Ubuntu archive; the release .deb is pinned by
# version and hash. It must be here before dracut runs below.
ARG FAT32EXPANDER_VERSION=0.1.2
ARG FAT32EXPANDER_SHA256=dd82898e247f7e1855fd81a2772505223b59ed570d0e51fe19c66cd9a60cc6c8
RUN curl -fsSL -o /tmp/fat32expander.deb \
        "https://github.com/oetiker/fat32expander/releases/download/v${FAT32EXPANDER_VERSION}/fat32expander_${FAT32EXPANDER_VERSION}-1_amd64.deb" && \
    echo "${FAT32EXPANDER_SHA256}  /tmp/fat32expander.deb" | sha256sum -c - && \
    apt-get update && \
    apt-get install -yq --no-install-recommends /tmp/fat32expander.deb && \
    rm -f /tmp/fat32expander.deb

# thinfloe-menu and its icons, from the menu-build stage above. The tiles
# themselves are plain files in overlay/etc/thinfloe/menu.
COPY --from=menu-build /out/ /

# Lock root rather than blanking it.
#
# `passwd -d root` alone leaves the shadow field EMPTY, and Ubuntu's
# /etc/pam.d/common-auth carries `nullok`, so root logged in at a VT by
# pressing Enter. sshd refused it only because PermitEmptyPasswords defaults
# to no, which made the hole invisible from the network and easy to keep.
# `-d` then `-l` gives a field of `!`: no hash to recover and nothing to
# authenticate with. Recovery at the machine goes through tfuser's autologin
# on tty1 and its passwordless sudo.
RUN passwd -d root && passwd -l root

# Create the session user with NO password.
#
# There used to be an `echo "tluser:tluser" | chpasswd` here. Every image in
# the field therefore shipped the same login, and because tfuser has
# NOPASSWD:ALL below, anyone who could reach port 22 and knew that default had
# root on every deployed machine. It also contradicted
# overlay/usr/bin/thinfloe-session, which already documents "tfuser has no
# password" as the reason the session has no lock screen.
#
# --disabled-password leaves `!` in the shadow field, so password
# authentication cannot succeed. A person at the machine sets their own with
# `sudo thinfloe-password`, which stores the hash in the home directory so it
# survives a reboot. Do not reintroduce a shipped password here: make it a
# per-machine secret or none at all.
#
# `passwd -l` would NOT be a substitute for leaving it unset. It prefixes the
# existing hash with `!` and leaves it recoverable.
#
# tfuser must be uid and gid 1001: field home archives carry 1001 and the
# restore keeps numeric owners. Both ids are given explicitly, so the build
# fails if either is taken instead of quietly picking another. The base
# image's unused `ubuntu` account (1000) is removed.
RUN addgroup --gid 1001 tfuser && \
    adduser --disabled-password --gecos "ThinUser" --uid 1001 --ingroup tfuser tfuser && \
    adduser tfuser sudo && \
    echo "tfuser ALL=(ALL) NOPASSWD:ALL" >> /etc/sudoers && \
    adduser tfuser audio && \
    userdel -r ubuntu && \
    sed -i '/^ubuntu:/d' /etc/subuid /etc/subgid

# Apply overlay
ADD overlay/ /__overlay
# netplan refuses world-readable config ("Permissions for ... are too open")
# and git cannot store mode 0600, so set it here.
# The 644 copy of the DHCP default is what the settings tab shows and restores,
# since /etc/netplan/ethernet.yaml itself is unreadable for tfuser.
# The overlay's etc/tmpfiles.d/{legacy,debian}.conf replace systemd's files
# of the same name without the lines for /var/log/README and
# /etc/vconsole.conf: their targets (/usr/share/doc/systemd/README.logs,
# /etc/default/keyboard from keyboard-configuration) are not in the image,
# so each boot made two dangling links. The links systemd's postinst already
# made go here.
RUN tar cf - --exclude="*~" --exclude="__pycache__" -C /__overlay . | tar xf - && rm -rf /__overlay \
    && rm -f /var/log/README /etc/vconsole.conf \
    && chmod 600 /etc/netplan/*.yaml \
    && install -D -m 644 /etc/netplan/ethernet.yaml /usr/share/thinfloe/netplan/ethernet.yaml
RUN chown -R tfuser:tfuser /home/tfuser

# The account was called tluser until 4.0; saved files and local notes may
# still name /home/tluser.
RUN ln -s tfuser /home/tluser

# Geo (window titles) arrives with the menu stage; make it known to fontconfig.
RUN fc-cache -f

# Generate locale
RUN locale-gen

# Boot screen: the thinfloe Plymouth theme. thinfloe.plymouth and
# thinfloe.script come from the overlay, the images from the plymouth-art stage.
# plymouth-populate-initrd takes the theme from the default.plymouth
# alternative, and plymouthd reads Theme= from plymouthd.conf before it looks at
# the link, so both name thinfloe. The shim below is what the dracut plymouth
# module's check() asks for; it has no fallback theme.
COPY --from=plymouth-art /out/ /usr/share/plymouth/themes/thinfloe/
RUN update-alternatives --install /usr/share/plymouth/themes/default.plymouth default.plymouth \
        /usr/share/plymouth/themes/thinfloe/thinfloe.plymouth 1000 && \
    update-alternatives --set default.plymouth /usr/share/plymouth/themes/thinfloe/thinfloe.plymouth && \
    sed -i 's/^Theme=.*/Theme=thinfloe/' /etc/plymouth/plymouthd.conf && \
    grep -qx 'Theme=thinfloe' /etc/plymouth/plymouthd.conf
RUN printf '#!/bin/sh\nupdate-alternatives --query default.plymouth 2>/dev/null | grep "^Value:" | cut -d/ -f6\n' > /usr/sbin/plymouth-set-default-theme && \
    chmod +x /usr/sbin/plymouth-set-default-theme

# Remove SSH keys and enable services
# ssh.service is enabled explicitly even though 26.04 ships sshd as
# socket-activated (ssh.socket is enabled by the package). Socket activation
# alone means sshd only starts on the first inbound connection, so a broken
# sshd config or a missing host key shows up as a failed login rather than a
# logged unit failure at boot. Starting it eagerly makes such problems visible
# in `journalctl -b` on a machine whose graphical session may not be coming up.
# seatd is disabled deliberately. It arrives as a labwc dependency and enables
# itself, but this image has systemd-logind, which is the correct seat manager
# here: logind grants the active session ACL access to /dev/dri and /dev/input.
# With seatd also running, wlroots' libseat tries the seatd backend first, hits
# "could not access socket /run/seatd.sock: permission denied" because tfuser is
# in no seat group, and only then falls back to logind. That produced an alarming
# error on every start and left DRM access depending on which backend won.
# On 26.04 labwc pulls in libseat1 only and seatd is not installed; the guard
# stays for the day a package brings it back. `systemctl disable` on the
# missing unit printed "Unit seatd.service does not exist" on every build.
RUN if [ -e /usr/lib/systemd/system/seatd.service ]; then \
        systemctl disable seatd.service; \
    fi

# ssh.socket is disabled AND masked, in that order, on purpose.
#
# sshd had two entry points with different ordering - the socket from
# sockets.target and the service from multi-user.target - and the host key
# unit has to run before sshd. Since a DefaultDependencies=yes unit is
# implicitly ordered after basic.target, and basic.target comes after
# sockets.target and therefore after ssh.socket, "Before=ssh.socket" made
# that unit both before and after the same target. systemd breaks such a
# cycle by deleting a job, and which job it picks is not contractual: under
# QEMU it deleted sockets.target and sshd came up fine, while on hardware it
# deleted the key generation service, leaving no host keys and no sshd.
#
# disable BEFORE mask is required, not stylistic. Ubuntu's ssh.socket
# declares "RequiredBy=ssh.service" in its [Install] section, so enabling it
# creates /etc/systemd/system/ssh.service.requires/ssh.socket. Masking the
# socket while that symlink exists makes ssh.service fail outright with
# "Unit ssh.socket is masked". systemctl disable removes both that symlink
# and the sockets.target.wants one; the mask then stops anything re-enabling
# it. Masking first would leave the requires symlink in place, because
# disable is a no-op on an already-masked unit.
#
# sshd-keygen.service must ALSO be masked. It ships enabled via Wants= in
# BOTH ssh.socket.wants/ and ssh.service.wants/ - disabling ssh.socket only
# removes the first symlink, and the second survives independently. Left
# alone, it races thinfloe-ssh-hostkeys.service on a genuine first boot (its
# ConditionFirstBoot=yes; neither unit orders itself against the other, both
# only declare Before=ssh.service). If sshd-keygen.service wins that race it
# writes keys straight into /etc/ssh, thinfloe-ssh-hostkeys.service then finds
# live keys already present and skips generation - so those keys never get
# staged into the keystore and are lost on the next boot, reproducing the
# regenerate-every-boot bug this unit exists to fix. It is only a Wants=
# (soft) dependency of ssh.service, so masking it cannot break sshd startup
# the way masking ssh.socket alone would have.
#
# systemd-hwdb-update.service is masked because systemd/udev itself already
# ships a prebuilt usr/lib/udev/hwdb.bin in this image (confirmed via
# `unsquashfs -l ramroot.sqsh | grep hwdb.bin`); regenerating it at boot
# would only write megabytes into the ZRAM overlay for no benefit. This is
# unrelated to the un-dockerize.service ordering-cycle fix above - that
# service no longer declares Before=systemd-hwdb-update.service at all - but
# masking it here still avoids the pointless regeneration now that nothing
# stops the unit from actually running.
#
# plymouth-quit.service is masked so the boot picture stays up until the
# menu draws: the session ends Plymouth itself (see getty@tty1.service in
# the overlay), and thinfloe-plymouth-fallback.timer ends it after 300 s
# when no session did.
#
# No "|| true" in this chain: "a || true && b && c || true && d" groups from
# the left, so a failing b silently skipped c as well and the build went on.
# Every unit named here exists, so any failure stops the build.
RUN rm -f /etc/ssh/ssh_host_*_key* && \
    systemctl disable ssh.socket && \
    systemctl mask ssh.socket && \
    systemctl mask sshd-keygen.service && \
    systemctl enable thinfloe-ssh-hostkeys.service && \
    systemctl enable thinfloe-password.service && \
    systemctl enable ssh.service && \
    systemctl enable un-dockerize.service && \
    systemctl enable systemd-networkd && \
    systemctl enable systemd-resolved && \
    systemctl enable thinfloe-wait-kms.service && \
    systemctl enable thinfloe-addons.service && \
    systemctl enable thinfloe-addon-check.timer && \
    systemctl enable thinfloe-addon-boot-check.timer && \
    systemctl enable thinfloe-upgrade-boot-check.timer && \
    systemctl enable thinfloe-upgrade-check.timer && \
    systemctl enable thinfloe-peripheral-battery.timer thinfloe-peripheral-battery.service && \
    systemctl enable thinfloe-dhcp-timezone.service && \
    systemctl enable thinfloe-probe.service && \
    systemctl mask systemd-hwdb-update.service && \
    systemctl enable thinfloe-plymouth-fallback.timer && \
    systemctl mask plymouth-quit.service

# Cleanup. Firmware content is determined by package selection - see the
# linux-firmware-minimal + per-vendor packages above. Never re-introduce a
# find/rm sweep over /usr/lib/firmware. The one exception is the slim step
# below: it keeps per Intel WiFi series the file the driver loads, keeps of
# linux-firmware-amd-graphics only the firmware of AMD APUs (by chip name
# and by the IP versions of the kernel's APU table, amdgpu-apu-ip.csv; the
# build fails on an IP version that neither table knows) and drops the
# graphics card and radeon firmware, and removes intel-ucode after dracut
# built the early microcode archive, each with its own guards. This RUN comes
# before dracut: no apt-get or dpkg may run after the initrd is built, since a
# dpkg trigger would rebuild it (test-slim-last-run.sh).
# Owly's licence in /usr/share/doc/owly stays (find prunes only the others).
RUN rm -rf /var/lib/apt/lists/* /usr/share/man/* && \
    find /usr/share/doc -mindepth 1 -maxdepth 1 ! -name owly -exec rm -rf {} + && \
    apt-get -qqy clean && apt-get -qqy autoremove

# Build initramfs with dracut
# Keep it generic but omit unnecessary modules.
#
# --no-hostonly is required explicitly (not just implied by omitting --hostonly):
# dracut's own default is "hostonly=-h" unless hostonly is explicitly set to "no"
# (see /usr/bin/dracut: "hostonly shell variable defaults to -h if not specified").
# With that default active, every instmods call - including the ones in the thinfloe
# module below - gets silently filtered against a "hostonly module list" that dracut
# auto-detects from whatever happens to be loaded on the machine BUILDING the image
# (via the container's leaked /sys, since podman shares the host kernel). On this
# build host that dropped zram (not loaded here) and would have silently dropped
# needed NIC drivers (e1000/e1000e/igb/r8169/atlantic/iwlwifi) too, depending on
# what the build host happens to have loaded - fine on one machine, broken on
# another. --no-hostonly forces the true generic path this comment always intended.
#
# systemd-networkd and systemd-resolved bring up the network for netboot
# (http ramroot=). dracut 110 has no network-legacy module, and the thinfloe
# hook's own dhclient call never worked: the initramfs had no dhclient-script.
# networkd also pulls in kernel-network-modules, so every NIC driver is in the
# initrd, not only the handful 90thinfloe lists; resolved makes a ramroot URL
# with a host name resolve.
#
# dash is not in --omit: dracut's shell-interpreter module depends on the
# module of the shell /bin/sh points at, dash. Omitted, dracut logged
# "Module 'shell-interpreter' depends on module 'dash', which can't be
# installed" and base copied dash in as /bin/sh all the same; the initrd's
# files are identical either way. test-initramfs-commands.sh checks both.
#
# The WiFi modules in --omit-drivers came in through kernel-modules' generic
# SDIO rules (MediaTek mt7921s, Marvell libertas_sdio, with mac80211 and
# cfg80211). Nothing in the initrd can use them: it has no wpa_supplicant,
# and netboot runs over a cable. test-initramfs-commands.sh fails on any
# module under drivers/net/wireless/, net/wireless/ or net/mac80211/.
#
# i915 is not in --omit-drivers: 90thinfloe installs it with its firmware, so
# Intel graphics binds in the initrd and Plymouth keeps the boot picture.
#
# Server and data-centre drivers are in --omit-drivers too. ThinFloe boots from
# USB or over HTTP; the running system keeps every driver, only the initrd
# loses them. Four groups, each with the libraries only its modules use:
#   - server NICs (mlx4, mlx5, ice, i40e, qed, bnx2x, bnxt, Chelsio, sfc, nfp):
#     netboot runs on desktop NICs, which stay (e1000, igb, igc, r8169, ...).
#   - FC and SAS HBAs (lpfc, qla2xxx, mpt3sas, megaraid_sas, smartpqi, ...):
#     the boot disk is a USB stick, or there is none.
#   - InfiniBand (ib_core, rdma_cm, rtrs, ib_srp, rnbd_client): no RDMA in the
#     initrd.
#   - network file systems (cifs, ksmbd, ceph, rbd, kafs, sunrpc and grace):
#     the initrd fetches ramroot.sqsh over HTTP, not from a file server.
# Not omitted: ubifs (a flash file system), mlxfw, the SCSI transport classes
# and cnic, which kept modules need. test-initramfs-drivers.sh lists both
# sides and checks that every dependency of a kept module is still there.
#
# zstd level 19 through --compress-level: zstd decompresses at the same speed at
# every level, so the smaller initrd costs build time only. dracut builds the
# archive with 3cpio and ignores a level inside a custom --compress string; it
# maps "zstd -3" or "zstd -19" to its own default, level 15 (build log:
# "mapped to 3cpio config 'zstd -15'"). Not --ultra -22: its 128 MiB window is
# what the kernel's initramfs decompressor would have to allocate; level 19
# uses 8 MiB. test-initramfs-drivers.sh checks the window of the main archive.
#
# The slim step at the end of this file (containers/ubuntu/slim/) depends on
# this initrd and checks that it exists.
RUN KERNEL_VERSION=$(ls /lib/modules | head -1) && \
    dracut --force --no-hostonly --add "thinfloe plymouth systemd-networkd systemd-resolved" \
    --omit "drm crypt dmraid multipath iscsi nfs nbd fcoe fcoe-uefi biosdevname dmsquash-live dmsquash-live-ntfs" \
    --omit-drivers "btrfs xfs reiserfs jfs ocfs2 gfs2 f2fs bcachefs cramfs minix hfs hfsplus qnx4 qnx6 ufs nouveau radeon amdgpu vmwgfx qxl virtio-gpu bochs cfg80211 mac80211 mt76 mt76-sdio mt76-connac-lib mt792x-lib mt7921-common mt7921s libertas libertas_sdio mlx4_core mlx4_en mlx5_core mlx5_dpll ice i40e qed qede bnx2x bnxt_en cxgb cxgb3 cxgb4 cxgb4vf ch_ipsec ch_ktls chcr libcxgb sfc sfc_falcon sfc_siena nfp lpfc qla2xxx bfa efct fnic csiostor qedf bnx2fc fcoe libfcoe libfc mptfc mptsas mpt3sas mpi3mr pm80xx isci mvsas aic94xx libsas megaraid_sas smartpqi hpsa esas2r ib_core ib_cm iw_cm rdma_cm rtrs_client rtrs_core ib_srp rnbd_client cifs cifs_md4 ksmbd ceph libceph rbd kafs rxrpc sunrpc grace nfs_acl" \
    --compress zstd --compress-level 19 \
    --kver $KERNEL_VERSION

# Slim step (docs/superpowers/specs/2026-11-12-image-size-design.md). This
# must stay the LAST RUN of the file: nothing after it may run dpkg, apt-get
# or dracut, because a dpkg run can fire the update-initramfs trigger, which
# rebuilds the initrd with default flags from the slimmed tree.
COPY containers/ubuntu/slim/ /thinfloe-slim/
RUN /thinfloe-slim/slim-rootfs.sh && rm -rf /thinfloe-slim
