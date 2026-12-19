#!/bin/bash
# Asserts the Wayland session stack shipped and the X11 stack did not.
#
# Usage: test/integration/test-session-packages.sh [path/to/ramroot.sqsh]

set -uo pipefail

# unsquashfs starts a thread per core; the build box is shared.
unsquashfs() { command unsquashfs -processors "${BUILD_JOBS:-4}" "$@"; }

SQSH="${1:-artifacts/rootfs/ramroot.sqsh}"

if [[ ! -f "$SQSH" ]]; then
    echo "FAIL: $SQSH not found - run 'make rootfs' first" >&2
    exit 1
fi

# Every scratch file and directory, removed on any exit. unsquashfs gives the
# extracted tree the image's modes (its root is 0555), so rm -rf needs a
# chmod first; the version check's directory lacked it and every run left a
# tmp.* directory in $TMPDIR.
TMPS=()
# shellcheck disable=SC2329 # run by the EXIT trap
cleanup() {
    local t
    for t in "${TMPS[@]}"; do
        chmod -R u+rwX "$t" 2>/dev/null
        rm -rf "$t"
    done
}
trap cleanup EXIT
LIST=$(mktemp)
TMPS+=("$LIST")
unsquashfs -l "$SQSH" >"$LIST" 2>/dev/null || { echo "FAIL: cannot list $SQSH" >&2; exit 1; }

fail=0
present() {
    if grep -qE -- "$2" "$LIST"; then
        echo "ok   - $1 present"
    else
        echo "FAIL - $1 missing (no match for: $2)"
        fail=1
    fi
}
absent() {
    if grep -qE -- "$2" "$LIST"; then
        echo "FAIL - $1 should have been removed (matched: $2)"
        fail=1
    else
        echo "ok   - $1 absent"
    fi
}

present "labwc"            'usr/bin/labwc$'
# seatd next to logind made libseat try seatd first and fail; see the
# Dockerfile. Not installed today, never enabled if it comes back.
absent  "enabled seatd"    'etc/systemd/system/[^/]+\.wants/seatd\.service$'
present "Xwayland"         'usr/bin/Xwayland$'
present "foot"             'usr/bin/foot$'
present "grim"             'usr/bin/grim$'
present "slurp"            'usr/bin/slurp$'
present "wl-copy"          'usr/bin/wl-copy$'
absent  "waybar"           'usr/bin/waybar$'
absent  "waybar config"    'etc/thinfloe/waybar/'
absent  "waybar user unit enabled" 'systemd/user/graphical-session\.target\.wants/waybar\.service$'
absent  "GTK 3"            'usr/lib/x86_64-linux-gnu/libgtk-3\.so\.0$'
present "session script"    'usr/bin/thinfloe-session$'
present "save-home"         'usr/bin/thinfloe-save-home$'
# The DHCP time zone: the lease option, the watcher and the script that
# validates and sets it (polkit is missing, so networkd cannot).
present "DHCP time zone option" 'etc/systemd/network/10-netplan-eth\.network\.d/50-timezone\.conf$'
present "DHCP time zone script" 'usr/libexec/thinfloe/dhcp-timezone$'
# One long-running watcher, no path unit: a path unit stops watching while
# its service runs and loses a lease written meanwhile.
absent  "DHCP time zone path unit" 'thinfloe-dhcp-timezone\.path$'
present "DHCP time zone watcher enabled" 'etc/systemd/system/multi-user\.target\.wants/thinfloe-dhcp-timezone\.service$'
present "inotifywait"       'usr/bin/inotifywait$'
# The Time band: the root tool, chrony (no timesyncd), its pools file the
# menu's servers set aside, and the zone list the menu offers.
present "time tool"         'usr/bin/thinfloe-time$'
present "chronyc"           'usr/bin/chronyc$'
present "Ubuntu NTP pools"  'etc/chrony/sources\.d/ubuntu-ntp-pools\.sources$'
present "zone.tab"          'usr/share/zoneinfo/zone\.tab$'
absent  "systemd-timesyncd" 'systemd-timesyncd\.service$'
present "labwc config merge" 'usr/bin/thinfloe-compose-labwc-config$'
present "swayidle"          'usr/bin/swayidle$'
present "wlopm"             'usr/bin/wlopm$'
absent  "restore-home script" 'usr/local/bin/thinfloe-restore-home$'
absent  "old save-home path"  'opt/thinlinc/bin/save-home$'
# ThinLinc and OxuLnk are add-ons: the image carries their tiles, never the
# clients. libXrandr stays: vncviewer dlopens it, and the add-on brings none.
absent  "/opt/thinlinc"    '(^|/)opt/thinlinc(/|$)'
absent  "oxulnk-desktop"   'oxulnk-desktop'
present "libXrandr.so.2"   'libXrandr\.so\.2$'
# Deskflow per-device local Compose uses libxkbcommon's X11 Compose table.
present "X11 en_US.UTF-8 Compose table" 'usr/share/X11/locale/en_US\.UTF-8/Compose$'
present "X11 Compose directory index"   'usr/share/X11/locale/compose\.dir$'
present "X11 locale directory index"    'usr/share/X11/locale/locale\.dir$'
present "ThinLinc audio shim"    'usr/libexec/thinfloe/tlclient-pulseaudio$'
present "ThinLinc post-install"  'usr/libexec/thinfloe/addon-hooks/10-thinlinc$'
present "labwc rc.xml"     'etc/thinfloe/labwc/rc\.xml$'
present "labwc title-bar theme" 'etc/thinfloe/labwc/themerc-override$'
present "Geo font"         'usr/share/fonts/truetype/thinfloe/Geo-Oblique\.ttf$'
present "Geo licence"      'usr/share/thinfloe/fonts/Geo-OFL\.txt$'
present "tty1 autologin unit" 'etc/systemd/system/getty@tty1\.service$'
# The drop-in ordered tty1 after plymouth-quit-wait; the whole unit replaces it.
absent  "old tty1 drop-in"  'getty@tty1\.service\.d/autologin\.conf$'
present "boot screen helper" 'usr/libexec/thinfloe/plymouth-step$'
present "boot screen fallback timer enabled" 'etc/systemd/system/timers\.target\.wants/thinfloe-plymouth-fallback\.timer$'
present "ssh host key helper" 'usr/bin/thinfloe-ssh-hostkeys$'
present "ssh host key unit"   'thinfloe-ssh-hostkeys\.service$'
absent  "old regenerate unit" 'regenerate_ssh_host_keys\.service$'
present "thinfloe-menu"          'usr/bin/thinfloe-menu$'
present "session verdict"     'usr/libexec/thinfloe/session-verdict$'
present "screen power helper" 'usr/libexec/thinfloe/screen-power$'
for t in 10-thinlinc 20-oxulnk 30-terminal 40-save-home 50-upgrade-image 60-settings 70-eject 80-reboot 81-poweroff; do
    present "tile $t" "etc/thinfloe/menu/$t\.desktop$"
done
for i in hard-drive-download usb eject log-out rotate-ccw power settings square-terminal; do
    present "Lucide icon $i" "usr/share/thinfloe/icons/$i\.svg$"
done
present "Lucide licence"      'usr/share/thinfloe/icons/LICENSE$'
# The menu asks for the pointing hand over what takes a click; labwc and
# winit load it as "pointer" from XCURSOR_THEME=whiteglass.
present "hand cursor"         'usr/share/icons/whiteglass/cursors/pointer$'
absent  "Oxanium licence"     'usr/share/thinfloe/fonts/Oxanium-OFL\.txt$'
present "Inter licence"       'usr/share/thinfloe/fonts/Inter-OFL\.txt$'
for f in UFL Hack-Regular OFL emoji-icon-font-mit-license egui-icons; do
    present "egui font licence $f" "usr/share/thinfloe/fonts/egui/$f\\.txt$"
done
# The battery shows in the menu's status area, not as a tile (owner,
# 2026-11-03): no tile file, no tile icon.
absent  "battery tile"        'etc/thinfloe/menu/70-battery\.desktop$'
absent  "battery tile icon"   'usr/share/thinfloe/icons/battery\.svg$'

absent  "Xorg server"      'usr/lib/xorg/Xorg$'
absent  "nodm"             'usr/sbin/nodm$'
absent  "wm2"              'usr/bin/wm2$'
absent  "lxterminal"       'usr/bin/lxterminal$'

# Guard the standing constraint: the system rc.xml registers no keybindings.
# A binding labwc owns never reaches the remote ThinLinc session. The only
# bindings come from the composer when a key switch is on (checked further
# down, after menu-managed-keys). See CLAUDE.md's "labwc has no keybindings
# unless a key switch is on".
RC=$(mktemp -d)
TMPS+=("$RC")
unsquashfs -q -f -d "$RC" "$SQSH" 'etc/thinfloe/labwc/rc.xml' 'etc/thinfloe/labwc/themerc-override' >/dev/null 2>&1
# Test for the extracted FILE, not unsquashfs's exit code: extracting a path
# that does not exist in the image still exits 0 (it simply extracts nothing).
# Trusting that exit code made this guard pass vacuously - grep on a missing
# file exits 2, the inner test went false, and the suite printed
# "rc.xml registers no keybindings" for an image that had no rc.xml at all.
if [[ ! -f "$RC/etc/thinfloe/labwc/rc.xml" ]]; then
    echo "FAIL - rc.xml is not present in the image at all"
    fail=1
elif grep -qE '<keybind|<default */>' "$RC/etc/thinfloe/labwc/rc.xml"; then
    echo "FAIL - rc.xml registers keybindings (breaks remote key passthrough)"
    fail=1
else
    echo "ok   - rc.xml registers no keybindings"
fi

# Title bars: the theme override names the ice-blue active border, and rc.xml
# sets the title font to Geo for both window states.
if grep -qiE '^window\.active\.border\.color: *#7cc4ff' "$RC/etc/thinfloe/labwc/themerc-override" 2>/dev/null; then
    echo "ok   - themerc-override gives the active border ice blue"
else
    echo "FAIL - themerc-override missing or without window.active.border.color: #7cc4ff"
    fail=1
fi
if [[ -f "$RC/etc/thinfloe/labwc/rc.xml" ]] &&
   grep -qE '<font place="ActiveWindow" name="Geo"' "$RC/etc/thinfloe/labwc/rc.xml" &&
   grep -qE '<font place="InactiveWindow" name="Geo"' "$RC/etc/thinfloe/labwc/rc.xml"; then
    echo "ok   - rc.xml sets the title font to Geo"
else
    echo "FAIL - rc.xml does not set Geo for ActiveWindow and InactiveWindow"
    fail=1
fi
# No window icon on the left of a title bar: labwc's default layout starts
# with one, and it pushed the title in.
if [[ -f "$RC/etc/thinfloe/labwc/rc.xml" ]] &&
   tr -d '\n' < "$RC/etc/thinfloe/labwc/rc.xml" |
   grep -qE '<titlebar>[[:space:]]*<layout>:iconify,max,close</layout>'; then
    echo "ok   - rc.xml title bars have no window icon"
else
    echo "FAIL - rc.xml title bar layout is not ':iconify,max,close'"
    fail=1
fi
if [[ -f "$RC/etc/thinfloe/labwc/rc.xml" ]] &&
   grep -qE '<cornerRadius>0</cornerRadius>' "$RC/etc/thinfloe/labwc/rc.xml"; then
    echo "ok   - rc.xml title bars have square corners"
else
    echo "FAIL - rc.xml does not set cornerRadius 0"
    fail=1
fi

# The menu is the bottom window: a program clicked away must not go behind
# it, and the window list must not offer to minimise it. Matched by app_id.
if [[ -f "$RC/etc/thinfloe/labwc/rc.xml" ]] &&
   tr -d '\n' < "$RC/etc/thinfloe/labwc/rc.xml" |
   grep -qE '<windowRule[^>]*identifier="thinfloe-menu"[^>]*skipTaskbar="yes"[^>]*>[[:space:]]*<action name="ToggleAlwaysOnBottom"'; then
    echo "ok   - rc.xml keeps thinfloe-menu at the bottom and out of the window list"
else
    echo "FAIL - rc.xml has no ToggleAlwaysOnBottom/skipTaskbar rule for thinfloe-menu"
    fail=1
fi

# The labwc in the image must be our local rebuild, not the archive version.
# Guards against the labwc-build stage silently dropping out of the image.
DPKG_TMP=$(mktemp -d)
TMPS+=("$DPKG_TMP")
if unsquashfs -no-xattrs -d "$DPKG_TMP/x" "$SQSH" var/lib/dpkg/status >/dev/null 2>&1; then
    labwc_version=$(awk '/^Package: labwc$/{f=1} f&&/^Version:/{print $2; exit}' \
        "$DPKG_TMP/x/var/lib/dpkg/status")
    # The release the Dockerfile's labwc-build stage pins (ARG LABWC_VERSION).
    labwc_pin=$(sed -n 's/^ARG LABWC_VERSION=//p' \
        "$(dirname "$0")/../../containers/ubuntu/Dockerfile")
    if [[ -n "$labwc_pin" && "$labwc_version" == "$labwc_pin-1+thinfloe1" ]]; then
        echo "ok   - labwc is the local rebuild ($labwc_version)"
    else
        echo "FAIL - labwc is '$labwc_version', expected the rebuild $labwc_pin-1+thinfloe1"
        fail=1
    fi
    # vim-tiny instead of vim (Part 3): vim brought vim-runtime and
    # libpython3.14, 52 MiB. vim-tiny registers vi, view, ex and editor but not
    # vim, so the Dockerfile adds a vim alternative for admins who type vim.
    pkg_status() {
        awk -v p="$1" '$0 == "Package: " p {f=1; next} f && /^Status:/ {print; exit} /^$/ {f=0}' \
            "$DPKG_TMP/x/var/lib/dpkg/status"
    }
    if [[ "$(pkg_status vim-tiny)" == "Status: install ok installed" ]]; then
        echo "ok   - vim-tiny installed"
    else
        echo "FAIL - vim-tiny is not installed"
        fail=1
    fi
    if [[ "$(pkg_status vim)" == "Status: install ok installed" ]]; then
        echo "FAIL - the full vim package is installed (vim-runtime, libpython3.14)"
        fail=1
    else
        echo "ok   - the full vim package is not installed"
    fi
else
    echo "FAIL - cannot extract var/lib/dpkg/status from $SQSH"
    fail=1
fi
if unsquashfs -no-xattrs -d "$DPKG_TMP/alt" "$SQSH" \
        etc/alternatives/vim usr/bin/vim usr/bin/vim.tiny >/dev/null 2>&1 &&
   [[ "$(readlink "$DPKG_TMP/alt/usr/bin/vim")" == "/etc/alternatives/vim" ]] &&
   [[ "$(readlink "$DPKG_TMP/alt/etc/alternatives/vim")" == "/usr/bin/vim.tiny" ]] &&
   [[ -f "$DPKG_TMP/alt/usr/bin/vim.tiny" ]]; then
    echo "ok   - the command vim starts vim.tiny"
else
    echo "FAIL - /usr/bin/vim does not lead to /usr/bin/vim.tiny through etc/alternatives"
    fail=1
fi

present "fullscreen span enabled in labwc environment" \
        "etc/thinfloe/labwc/environment"
if unsquashfs -no-xattrs -d "$DPKG_TMP/env" "$SQSH" \
        etc/thinfloe/labwc/environment >/dev/null 2>&1 &&
   grep -q '^LABWC_FULLSCREEN_SPAN_OUTPUTS=1' \
        "$DPKG_TMP/env/etc/thinfloe/labwc/environment"; then
    echo "ok   - LABWC_FULLSCREEN_SPAN_OUTPUTS is set"
else
    echo "FAIL - LABWC_FULLSCREEN_SPAN_OUTPUTS not set in the shipped environment"
    fail=1
fi

# chrony reads the DHCP servers and the menu's servers from these two.
if unsquashfs -no-xattrs -d "$DPKG_TMP/chrony" "$SQSH" etc/chrony/chrony.conf >/dev/null 2>&1 &&
   grep -qx 'sourcedir /run/chrony-dhcp' "$DPKG_TMP/chrony/etc/chrony/chrony.conf" &&
   grep -qx 'sourcedir /etc/chrony/sources.d' "$DPKG_TMP/chrony/etc/chrony/chrony.conf"; then
    echo "ok   - chrony.conf reads /run/chrony-dhcp and /etc/chrony/sources.d"
else
    echo "FAIL - chrony.conf lacks a sourcedir the Time band relies on"
    fail=1
fi

# Rootless Xwayland forwards X11 keyboard grabs via
# zwp_xwayland_keyboard_grab_manager_v1; without it a compositor never learns
# about an XGrabKeyboard call at all. Confirm the shipped binary implements
# the protocol (a static string check, not proof it works - test-runtime's
# headless rig only proves Xwayland binds the manager global, since it has
# no input devices to generate a real grab; see the comment in
# test/runtime/test-labwc-runtime.sh for why a grab_keyboard assertion isn't
# possible there).
if unsquashfs -no-xattrs -d "$DPKG_TMP/bin" "$SQSH" usr/bin/labwc >/dev/null 2>&1 &&
   grep -aq 'zwp_xwayland_keyboard_grab_manager_v1' "$DPKG_TMP/bin/usr/bin/labwc"; then
    echo "ok   - labwc implements zwp_xwayland_keyboard_grab_manager_v1"
else
    echo "FAIL - shipped labwc has no xwayland keyboard grab support"
    fail=1
fi

# Screen blanking needs both halves of the Wayland split: labwc reports
# idleness (ext_idle_notifier_v1) and can power outputs down
# (zwlr_output_power_manager_v1), but has no timeout of its own. Without a
# policy daemon listening, nothing ever blanks - which is what happened when
# the session moved off X11, where the server did this internally.
for proto in ext_idle_notifier_v1 zwlr_output_power_manager_v1; do
    if grep -aq "$proto" "$DPKG_TMP/bin/usr/bin/labwc" 2>/dev/null; then
        echo "ok   - labwc implements $proto"
    else
        echo "FAIL - shipped labwc has no $proto (screen blanking cannot work)"
        fail=1
    fi
done

# The other half: the session must actually run the idle daemon, and must
# blank via wlopm rather than wlr-randr. 'wlr-randr --off' speaks the output
# *management* protocol and disables the output outright - that changes the
# monitor layout and resizes the fullscreen ThinLinc client. wlopm speaks
# output *power* management, which is real DPMS and leaves the layout alone.
# swayidle runs screen-power, which calls wlopm and notes the state for the
# menu (#68).
if unsquashfs -no-xattrs -d "$DPKG_TMP/idle" "$SQSH" usr/bin/thinfloe-session \
        usr/libexec/thinfloe/screen-power >/dev/null 2>&1 &&
   [[ -f "$DPKG_TMP/idle/usr/bin/thinfloe-session" && -f "$DPKG_TMP/idle/usr/libexec/thinfloe/screen-power" ]]; then
    SESS="$DPKG_TMP/idle/usr/bin/thinfloe-session"
    SPOW="$DPKG_TMP/idle/usr/libexec/thinfloe/screen-power"
    if grep -q 'swayidle' "$SESS"; then
        echo "ok   - session starts swayidle"
    else
        echo "FAIL - thinfloe-session does not start swayidle (screen never blanks)"
        fail=1
    fi
    if grep -q "timeout \"\$_t\" '/usr/libexec/thinfloe/screen-power off'" "$SESS" &&
       grep -q "resume '/usr/libexec/thinfloe/screen-power on'" "$SESS" &&
       grep -qE "wlopm --off '\*'" "$SPOW" && grep -qE "wlopm --on '\*'" "$SPOW"; then
        echo "ok   - session blanks via screen-power and wlopm"
    else
        echo "FAIL - thinfloe-session does not blank via screen-power and wlopm"
        fail=1
    fi
    if grep -qE 'wlr-randr[^|]*--off' < <(grep -vhE '^[[:space:]]*#' "$SESS" "$SPOW"); then
        echo "FAIL - thinfloe-session blanks with 'wlr-randr --off' (disables the"
        echo "       output and reflows the layout); use wlopm instead"
        fail=1
    else
        echo "ok   - session does not disable outputs to blank"
    fi
else
    echo "FAIL - cannot extract usr/bin/thinfloe-session or usr/libexec/thinfloe/screen-power from $SQSH"
    fail=1
fi

# ssh.socket must stay masked: two entry points into sshd with different
# ordering is what produced the ordering cycle that stopped it starting.
if unsquashfs -no-xattrs -d "$DPKG_TMP/ssh" "$SQSH" \
        etc/systemd/system/ssh.socket >/dev/null 2>&1 &&
   [[ -L "$DPKG_TMP/ssh/etc/systemd/system/ssh.socket" ]] &&
   [[ "$(readlink "$DPKG_TMP/ssh/etc/systemd/system/ssh.socket")" == "/dev/null" ]]; then
    echo "ok   - ssh.socket is masked"
else
    echo "FAIL - ssh.socket is not masked (see CLAUDE.md on the ordering cycle)"
    fail=1
fi

# Masking alone is not enough to prove sshd can still start: Ubuntu's
# ssh.socket declares RequiredBy=ssh.service, so if that requires-symlink
# is still present, ssh.service fails outright with "Unit ssh.socket is
# masked" - a mask-only check would pass on a broken image. ssh.socket must
# be *disabled* (which removes this symlink) before it is masked.
# Anchored to etc/systemd/system deliberately. An unanchored check also
# matches var/lib/systemd/deb-systemd-helper-enabled/ssh.service.requires/
# ssh.socket, which is dpkg's own record of what it once enabled - not live
# systemd config. It survives `systemctl disable` by design and must not
# fail this test. (An earlier version of this check extracted the live path
# with `unsquashfs -d`, which is just as wrong a different way: extracting a
# single nonexistent path still exits 0, so the check always "passed"
# extraction and reported FAIL regardless of whether the file existed.)
#
# What this asserts is the thing that decides whether sshd can start at all:
# ssh.socket declares RequiredBy=ssh.service, so if enabling it left
# etc/systemd/system/ssh.service.requires/ssh.socket behind, masking the
# socket makes ssh.service fail with "Unit ssh.socket is masked" and the
# image has no sshd. Checking only that the mask exists would pass on
# exactly that broken image.
if unsquashfs -l "$SQSH" 2>/dev/null | \
        grep -qE '^squashfs-root/etc/systemd/system/ssh\.service\.requires/ssh\.socket$'; then
    echo "FAIL - etc/systemd/system/ssh.service.requires/ssh.socket survives; ssh.service cannot start"
    fail=1
else
    echo "ok   - ssh.service has no Requires on the masked ssh.socket"
fi

# sshd-keygen.service ships Wants=-enabled from BOTH ssh.socket.wants/ and
# ssh.service.wants/; disabling ssh.socket only removes the first symlink.
# Left unmasked it races thinfloe-ssh-hostkeys.service on a genuine first boot
# and can win, leaving generated keys unstaged and lost on the next reboot.
if unsquashfs -no-xattrs -d "$DPKG_TMP/keygen" "$SQSH" \
        etc/systemd/system/sshd-keygen.service >/dev/null 2>&1 &&
   [[ -L "$DPKG_TMP/keygen/etc/systemd/system/sshd-keygen.service" ]] &&
   [[ "$(readlink "$DPKG_TMP/keygen/etc/systemd/system/sshd-keygen.service")" == "/dev/null" ]]; then
    echo "ok   - sshd-keygen.service is masked"
else
    echo "FAIL - sshd-keygen.service is not masked - it can race thinfloe-ssh-hostkeys.service on first boot"
    fail=1
fi

# The folded-window strip in thinfloe-menu replaced the waybar taskbar.
# thinfloe-session must no longer start waybar, and must still kill its
# helpers (swayidle) when it ends: labwc terminates when its -S command
# returns, and a surviving helper would be orphaned.
if unsquashfs -no-xattrs -d "$DPKG_TMP/sess" "$SQSH" \
        usr/bin/thinfloe-session >/dev/null 2>&1 &&
   ! grep -q 'waybar' "$DPKG_TMP/sess/usr/bin/thinfloe-session" &&
   grep -q 'trap .*kill' "$DPKG_TMP/sess/usr/bin/thinfloe-session"; then
    echo "ok   - thinfloe-session starts no waybar and kills its helpers on exit"
else
    echo "FAIL - thinfloe-session still mentions waybar or lost its helper cleanup"
    fail=1
fi

# un-dockerize.service must not be ordered before a sysinit unit - that made
# systemd delete the hwdb update job on every boot. See CLAUDE.md.
if unsquashfs -no-xattrs -d "$DPKG_TMP/ud" "$SQSH" \
        etc/systemd/system/un-dockerize.service >/dev/null 2>&1; then
    if grep -q '^Before=systemd-hwdb-update' \
            "$DPKG_TMP/ud/etc/systemd/system/un-dockerize.service"; then
        echo "FAIL - un-dockerize.service reintroduces the hwdb ordering cycle"
        fail=1
    else
        echo "ok   - un-dockerize.service has no hwdb ordering cycle"
    fi
    # The image ships the resolv.conf link; stopping resolved and making the
    # link again left lookups failing for a moment at multi-user.target.
    if grep -qE '^ExecStart.*(resolv|systemd-resolved)' \
            "$DPKG_TMP/ud/etc/systemd/system/un-dockerize.service"; then
        echo "FAIL - un-dockerize.service still touches resolv.conf or systemd-resolved"
        fail=1
    else
        echo "ok   - un-dockerize.service leaves resolv.conf and systemd-resolved alone"
    fi
else
    echo "FAIL - could not extract un-dockerize.service"
    fail=1
fi

# /etc/resolv.conf ships as the link to the systemd-resolved stub, so names
# resolve from the start of the boot. The build used to print "mv: cannot move
# '/etc/resolv.conf'" and ship no resolv.conf at all; see the Dockerfile.
resolv=$(unsquashfs -lls "$SQSH" etc/resolv.conf 2>/dev/null | grep -E '/etc/resolv\.conf( |$)')
if [[ $resolv == l*" -> ../run/systemd/resolve/stub-resolv.conf" ]]; then
    echo "ok   - /etc/resolv.conf links to the systemd-resolved stub"
else
    echo "FAIL - /etc/resolv.conf is not a link to ../run/systemd/resolve/stub-resolv.conf: ${resolv:-missing}"
    fail=1
fi
absent "resolv.conf backup of the build" 'etc/\.resolv\.conf\.systemd-resolved\.bak$'

# The account is tfuser, uid and gid 1001, home /home/tfuser. 1001 is fixed:
# 3.x's tluser had it, field home archives carry it, and the restore keeps
# numeric owners. /home/tluser stays as a symlink so a 3.x path in a saved
# file still resolves; tluser is no account.
if unsquashfs -no-xattrs -d "$DPKG_TMP/acct" "$SQSH" \
        etc/passwd etc/shadow etc/group etc/subuid etc/subgid etc/sudoers \
        home/tluser >/dev/null 2>&1; then
    if grep -q '^tfuser:x:1001:1001:[^:]*:/home/tfuser:' "$DPKG_TMP/acct/etc/passwd"; then
        echo "ok   - tfuser exists with uid and gid 1001, home /home/tfuser"
    else
        echo "FAIL - tfuser is not uid 1001, gid 1001 with home /home/tfuser"
        fail=1
    fi
    if grep -q '^tfuser:x:1001:' "$DPKG_TMP/acct/etc/group"; then
        echo "ok   - group tfuser is gid 1001"
    else
        echo "FAIL - group tfuser is not gid 1001"
        fail=1
    fi
    for g in sudo audio; do
        if grep -qE "^$g:[^:]*:[0-9]+:(.*,)?tfuser(,|$)" "$DPKG_TMP/acct/etc/group"; then
            echo "ok   - tfuser is in group $g"
        else
            echo "FAIL - tfuser is not in group $g"
            fail=1
        fi
    done
    # The base image's own account (uid 1000, in group sudo) is removed.
    for f in passwd shadow group subuid subgid; do
        if grep -q '^ubuntu:' "$DPKG_TMP/acct/etc/$f"; then
            echo "FAIL - etc/$f still has the base image's ubuntu entry"
            fail=1
        else
            echo "ok   - no ubuntu entry in etc/$f"
        fi
    done
    if grep -qE '^squashfs-root/home/ubuntu$' "$LIST"; then
        echo "FAIL - /home/ubuntu is still in the image"
        fail=1
    else
        echo "ok   - no /home/ubuntu"
    fi
    if [[ -L "$DPKG_TMP/acct/home/tluser" && "$(readlink "$DPKG_TMP/acct/home/tluser")" == "tfuser" ]]; then
        echo "ok   - /home/tluser is a symlink to tfuser"
    else
        echo "FAIL - /home/tfuser is not a symlink to tfuser"
        fail=1
    fi
    if ! grep -q '^tluser:' "$DPKG_TMP/acct/etc/passwd"; then
        echo "ok   - no tluser in /etc/passwd"
    else
        echo "FAIL - tluser is still in /etc/passwd"
        fail=1
    fi
    if grep -qx 'tfuser ALL=(ALL) NOPASSWD:ALL' "$DPKG_TMP/acct/etc/sudoers"; then
        echo "ok   - sudoers grants tfuser NOPASSWD"
    else
        echo "FAIL - sudoers does not grant tfuser NOPASSWD:ALL"
        fail=1
    fi
else
    echo "FAIL - could not extract passwd, sudoers and home/tluser"
    fail=1
fi
# The boot picture stays up until the menu draws (2026-10-27). tty1 runs
# login -f directly: agetty quits Plymouth when it answers --ping and, at
# 4K, crashed plymouthd (3 of 3 boots). The session hands the screen over
# itself, so nothing may order tty1 after plymouth-quit-wait, and
# plymouth-quit.service is masked so the end of the boot does not quit it.
GTY="$DPKG_TMP/gty/etc/systemd/system"
if unsquashfs -no-xattrs -d "$DPKG_TMP/gty" "$SQSH" \
        etc/systemd/system/getty@tty1.service \
        etc/systemd/system/plymouth-quit.service \
        etc/systemd/system/thinfloe-plymouth-fallback.service \
        etc/systemd/system/thinfloe-plymouth-fallback.timer >/dev/null 2>&1 &&
   [[ -f "$GTY/getty@tty1.service" ]]; then
    tty1_has() {
        if grep -qxF -- "$2" "$GTY/getty@tty1.service"; then
            echo "ok   - getty@tty1: $1"
        else
            echo "FAIL - getty@tty1: $1 (no line '$2')"
            fail=1
        fi
    }
    tty1_has "autologin is tfuser, through login -f" 'ExecStart=-/usr/bin/login -f tfuser'
    tty1_has "after wait-kms" 'After=thinfloe-wait-kms.service'
    tty1_has "pulls in wait-kms" 'Wants=thinfloe-wait-kms.service'
    tty1_has "no reset of the VT" 'TTYReset=no'
    tty1_has "no hangup of the VT" 'TTYVHangup=no'
    tty1_has "no clearing of the VT" 'TTYVTDisallocate=no'
    tty1_has "never hits the start limit" 'StartLimitIntervalSec=0'
    tty1_has "restarts after 5 s" 'RestartSec=5'
    if grep -qE '^(After|Requires|Wants)=.*plymouth-quit' "$GTY/getty@tty1.service"; then
        echo "FAIL - getty@tty1 waits for Plymouth to quit"
        fail=1
    else
        echo "ok   - getty@tty1 does not wait for Plymouth to quit"
    fi
    if grep -q '^ExecStart=.*agetty' "$GTY/getty@tty1.service"; then
        echo "FAIL - getty@tty1 runs agetty, which quits and can crash Plymouth"
        fail=1
    else
        echo "ok   - getty@tty1 runs no agetty"
    fi
    if [[ "$(readlink "$GTY/plymouth-quit.service")" == /dev/null ]]; then
        echo "ok   - plymouth-quit.service is masked"
    else
        echo "FAIL - plymouth-quit.service is not masked"
        fail=1
    fi
    if grep -qx 'OnBootSec=300' "$GTY/thinfloe-plymouth-fallback.timer" 2>/dev/null &&
       grep -qx 'ExecStart=/usr/libexec/thinfloe/plymouth-step quit' \
            "$GTY/thinfloe-plymouth-fallback.service" 2>/dev/null; then
        echo "ok   - the fallback ends Plymouth 300 s after boot"
    else
        echo "FAIL - the fallback timer or service is missing or wrong"
        fail=1
    fi
    if grep -q '^Before=' "$GTY/thinfloe-plymouth-fallback.timer" \
            "$GTY/thinfloe-plymouth-fallback.service" 2>/dev/null; then
        echo "FAIL - a fallback unit declares Before= (ordering cycle risk)"
        fail=1
    else
        echo "ok   - the fallback units declare no Before="
    fi
else
    echo "FAIL - cannot extract getty@tty1.service from $SQSH"
    fail=1
fi

# No password ships for tfuser. adduser --disabled-password leaves `!` in the
# shadow field; an image that carries a hash there has a login every machine
# in the field shares, and tfuser has NOPASSWD:ALL, so that login is root.
# `passwd -l` is NOT a fix for this: it prefixes the existing hash with `!`
# and leaves it recoverable. The field must hold `!` and nothing else.
if unsquashfs -no-xattrs -d "$DPKG_TMP/shadow" "$SQSH" \
        etc/shadow >/dev/null 2>&1; then
    tl_field=$(sed -n 's/^tfuser:\([^:]*\):.*/\1/p' "$DPKG_TMP/shadow/etc/shadow")
    if [[ "$tl_field" == "!" ]]; then
        echo "ok   - tfuser ships with no password hash"
    else
        echo "FAIL - tfuser ships a password field of '$tl_field'; the image has a shared login"
        fail=1
    fi
    # root's field must be `!`, not empty. Empty plus the `nullok` that
    # Ubuntu's /etc/pam.d/common-auth carries is a VT login by pressing
    # Enter. sshd refuses it today only because PermitEmptyPasswords
    # defaults to no.
    root_field=$(sed -n 's/^root:\([^:]*\):.*/\1/p' "$DPKG_TMP/shadow/etc/shadow")
    if [[ "$root_field" == "!" ]]; then
        echo "ok   - root is locked, not merely password-less"
    else
        echo "FAIL - root's password field is '$root_field'; with nullok that is a VT login"
        fail=1
    fi
else
    echo "FAIL - cannot extract etc/shadow from $SQSH"
    fail=1
fi

# PermitRootLogin must be no. It is inert while root is locked and
# PermitEmptyPasswords is no, which is exactly why it is easy to leave
# wrong: the day anyone sets a root password, root is on the network.
if unsquashfs -no-xattrs -d "$DPKG_TMP/sshd" "$SQSH" \
        etc/ssh/sshd_config.d/01-thinfloe.conf >/dev/null 2>&1; then
    if grep -qE '^[[:space:]]*PermitRootLogin[[:space:]]+no[[:space:]]*$' \
            "$DPKG_TMP/sshd/etc/ssh/sshd_config.d/01-thinfloe.conf"; then
        echo "ok   - PermitRootLogin is no"
    else
        echo "FAIL - PermitRootLogin is not no: $(grep -i permitrootlogin "$DPKG_TMP/sshd/etc/ssh/sshd_config.d/01-thinfloe.conf" | tr -d '\r')"
        fail=1
    fi
    # PasswordAuthentication stays yes on purpose: it cannot succeed while no
    # password is set, and the user needs it once thinfloe-password sets one.
    if grep -qE '^[[:space:]]*PasswordAuthentication[[:space:]]+yes[[:space:]]*$' \
            "$DPKG_TMP/sshd/etc/ssh/sshd_config.d/01-thinfloe.conf"; then
        echo "ok   - PasswordAuthentication stays yes for thinfloe-password"
    else
        echo "FAIL - PasswordAuthentication is not yes; a set password could not be used"
        fail=1
    fi
else
    echo "FAIL - cannot extract etc/ssh/sshd_config.d/01-thinfloe.conf from $SQSH"
    fail=1
fi

# thinfloe-password and its unit must both ship, and the unit must be enabled.
present "thinfloe-password"  'usr/bin/thinfloe-password$'

# The -f test is not redundant: unsquashfs exits 0 for a path it did not
# find, so without it the negative ordering check below greps a file that
# does not exist, returns non-zero, and reports ok on a missing unit.
PWUNIT="$DPKG_TMP/pwunit/etc/systemd/system/thinfloe-password.service"
if unsquashfs -no-xattrs -d "$DPKG_TMP/pwunit" "$SQSH" \
        etc/systemd/system/thinfloe-password.service >/dev/null 2>&1 &&
   [[ -f "$PWUNIT" ]]; then
    if grep -qE '^Before=ssh\.service[[:space:]]*$' "$PWUNIT"; then
        echo "ok   - thinfloe-password.service is ordered before ssh.service"
    else
        echo "FAIL - thinfloe-password.service is not ordered before ssh.service"
        fail=1
    fi
    # A multi-user.target unit is implicitly After=basic.target, so a
    # Before= on anything in sysinit.target orders it both before and after
    # the same target and systemd silently deletes a job on every boot. Two
    # instances of this have shipped in this repo; see CLAUDE.md.
    if grep -qE '^Before=.*(sysinit|local-fs|systemd-hwdb|sockets|udev)' "$PWUNIT"; then
        echo "FAIL - thinfloe-password.service declares Before= on an early-boot unit: $(grep '^Before=' "$PWUNIT" | tr -d '\r')"
        fail=1
    else
        echo "ok   - thinfloe-password.service has no early-boot ordering cycle"
    fi
else
    echo "FAIL - could not extract thinfloe-password.service"
    fail=1
fi

# Greps $LIST, not a fresh `unsquashfs -l | grep -q` pipeline. With pipefail
# set, grep -q exits on the first match, unsquashfs dies of SIGPIPE, and the
# pipeline reports failure although the file is there.
if grep -qE 'etc/systemd/system/multi-user\.target\.wants/thinfloe-password\.service$' "$LIST"; then
    echo "ok   - thinfloe-password.service is enabled"
else
    echo "FAIL - thinfloe-password.service is not enabled; a set password would not survive a reboot"
    fail=1
fi

# Add-ons: thinfloe-addons.service installs the stored copies at boot, the
# timer runs the daily check. Both must be enabled, and the boot unit may be
# ordered before getty@tty1.service only: it is a multi-user.target unit, so
# a Before= on anything earlier is an ordering cycle (see CLAUDE.md).
present "thinfloe-addon"             'usr/bin/thinfloe-addon$'
present "add-on boot unit"           'etc/systemd/system/thinfloe-addons\.service$'
present "add-on check unit"          'etc/systemd/system/thinfloe-addon-check\.service$'
present "add-on check timer"         'etc/systemd/system/thinfloe-addon-check\.timer$'
present "add-on boot check timer"    'etc/systemd/system/thinfloe-addon-boot-check\.timer$'
present "add-on tmpfiles"            'usr/lib/tmpfiles\.d/thinfloe-addons\.conf$'
if grep -qE 'etc/systemd/system/multi-user\.target\.wants/thinfloe-addons\.service$' "$LIST"; then
    echo "ok   - thinfloe-addons.service is enabled"
else
    echo "FAIL - thinfloe-addons.service is not enabled; stored add-ons would not install at boot"
    fail=1
fi
if grep -qE 'etc/systemd/system/timers\.target\.wants/thinfloe-addon-check\.timer$' "$LIST"; then
    echo "ok   - thinfloe-addon-check.timer is enabled"
else
    echo "FAIL - thinfloe-addon-check.timer is not enabled; add-ons would never be checked"
    fail=1
fi
if grep -qE 'etc/systemd/system/timers\.target\.wants/thinfloe-addon-boot-check\.timer$' "$LIST"; then
    echo "ok   - thinfloe-addon-boot-check.timer is enabled"
else
    echo "FAIL - thinfloe-addon-boot-check.timer is not enabled; netboot would not install add-ons"
    fail=1
fi
# systemd applies RandomizedDelaySec to every trigger of a timer, so the
# check after boot (which installs the add-ons on netboot) has a timer of
# its own without one, and the daily timer has no OnBootSec.
TIMERS="$DPKG_TMP/addontimers/etc/systemd/system"
if unsquashfs -no-xattrs -d "$DPKG_TMP/addontimers" "$SQSH" \
        etc/systemd/system/thinfloe-addon-check.timer \
        etc/systemd/system/thinfloe-addon-boot-check.timer >/dev/null 2>&1 &&
   [[ -f "$TIMERS/thinfloe-addon-check.timer" && -f "$TIMERS/thinfloe-addon-boot-check.timer" ]]; then
    if grep -qx 'OnBootSec=1s' "$TIMERS/thinfloe-addon-boot-check.timer" &&
       grep -qx 'Unit=thinfloe-addon-check.service' "$TIMERS/thinfloe-addon-boot-check.timer" &&
       ! grep -q '^RandomizedDelaySec' "$TIMERS/thinfloe-addon-boot-check.timer" &&
       ! grep -q '^OnBootSec' "$TIMERS/thinfloe-addon-check.timer" &&
       grep -qx 'OnUnitActiveSec=1d' "$TIMERS/thinfloe-addon-check.timer"; then
        echo "ok   - the add-on check starts at boot without random delay, then daily"
    else
        echo "FAIL - the add-on timers do not split the boot check from the daily check"
        fail=1
    fi
else
    echo "FAIL - could not extract the add-on timers"
    fail=1
fi
# The release check runs after boot and once a day, on USB boots only. Its
# service is skipped (not failed) when the ESP is not mounted, which is the
# netboot case, and it must not declare Before= (see CLAUDE.md).
present "upgrade check timer"        'etc/systemd/system/thinfloe-upgrade-check\.timer$'
present "upgrade check service"      'etc/systemd/system/thinfloe-upgrade-check\.service$'
present "upgrade boot check timer"   'etc/systemd/system/thinfloe-upgrade-boot-check\.timer$'
if grep -qE 'etc/systemd/system/timers\.target\.wants/thinfloe-upgrade-boot-check\.timer$' "$LIST"; then
    echo "ok   - thinfloe-upgrade-boot-check.timer is enabled"
else
    echo "FAIL - thinfloe-upgrade-boot-check.timer is not enabled; the first release check after boot would never run"
    fail=1
fi
if grep -qE 'etc/systemd/system/timers\.target\.wants/thinfloe-upgrade-check\.timer$' "$LIST"; then
    echo "ok   - thinfloe-upgrade-check.timer is enabled"
else
    echo "FAIL - thinfloe-upgrade-check.timer is not enabled; the release check would never run"
    fail=1
fi
UPGRADECHECK="$DPKG_TMP/upgradecheck/etc/systemd/system"
if unsquashfs -no-xattrs -d "$DPKG_TMP/upgradecheck" "$SQSH" \
        etc/systemd/system/thinfloe-upgrade-check.service \
        etc/systemd/system/thinfloe-upgrade-check.timer \
        etc/systemd/system/thinfloe-upgrade-boot-check.timer >/dev/null 2>&1 &&
   [[ -f "$UPGRADECHECK/thinfloe-upgrade-check.service" && -f "$UPGRADECHECK/thinfloe-upgrade-check.timer" && -f "$UPGRADECHECK/thinfloe-upgrade-boot-check.timer" ]]; then
    if grep -qxF 'ConditionPathIsMountPoint=/run/thinfloe/storage/efi' "$UPGRADECHECK/thinfloe-upgrade-check.service"; then
        echo "ok   - thinfloe-upgrade-check.service runs only where the ESP is mounted"
    else
        echo "FAIL - thinfloe-upgrade-check.service lacks ConditionPathIsMountPoint=/run/thinfloe/storage/efi"
        fail=1
    fi
    before=$(grep -E '^Before=' "$UPGRADECHECK/thinfloe-upgrade-check.service" | tr -d '\r')
    if [[ -z "$before" ]]; then
        echo "ok   - thinfloe-upgrade-check.service declares no Before="
    else
        echo "FAIL - thinfloe-upgrade-check.service declares $before (ordering cycle risk)"
        fail=1
    fi
    if grep -qxF 'OnBootSec=1s' "$UPGRADECHECK/thinfloe-upgrade-boot-check.timer" &&
       grep -qxF 'Unit=thinfloe-upgrade-check.service' "$UPGRADECHECK/thinfloe-upgrade-boot-check.timer" &&
       ! grep -q '^RandomizedDelaySec' "$UPGRADECHECK/thinfloe-upgrade-boot-check.timer" &&
       ! grep -q '^OnBootSec' "$UPGRADECHECK/thinfloe-upgrade-check.timer" &&
       grep -qxF 'OnUnitActiveSec=1d' "$UPGRADECHECK/thinfloe-upgrade-check.timer" &&
       grep -qxF 'RandomizedDelaySec=1h' "$UPGRADECHECK/thinfloe-upgrade-check.timer"; then
        echo "ok   - the release check starts at boot without random delay, then daily"
    else
        echo "FAIL - the release check timers do not split the boot check from the daily check"
        fail=1
    fi
else
    echo "FAIL - could not extract the upgrade check units"
    fail=1
fi
# Both checks start at boot through their timers, so a failed one (no network
# yet, WiFi still connecting) must retry soon, and without limit. The add-on
# check retries only its exit 75 (a check or download failed), not a failed
# install. Neither service may have an [Install] section: a oneshot wanted by
# a target holds that target until the network is up. The boot timers are
# wanted by timers.target (their enable links are checked above).
CHECKSVC="$DPKG_TMP/checksvc/etc/systemd/system"
if unsquashfs -no-xattrs -d "$DPKG_TMP/checksvc" "$SQSH" \
        etc/systemd/system/thinfloe-addon-check.service \
        etc/systemd/system/thinfloe-upgrade-check.service \
        etc/systemd/system/thinfloe-addon-boot-check.timer \
        etc/systemd/system/thinfloe-upgrade-boot-check.timer >/dev/null 2>&1; then
    for svc in thinfloe-addon-check.service thinfloe-upgrade-check.service; do
        f="$CHECKSVC/$svc"
        case $svc in
            thinfloe-addon-*) restart='Restart=no' ;;
            *) restart='Restart=on-failure' ;;
        esac
        if [[ -f "$f" ]] && grep -qx "$restart" "$f" && grep -qx 'RestartSec=15s' "$f" &&
           grep -qx 'RestartSteps=6' "$f" && grep -qx 'RestartMaxDelaySec=1h' "$f" &&
           grep -qx 'StartLimitIntervalSec=0' "$f" && ! grep -q '^\[Install\]' "$f" &&
           { [[ $svc != thinfloe-addon-* ]] || grep -qx 'RestartForceExitStatus=75' "$f"; }; then
            echo "ok   - $svc retries after 15 s, up to hourly, and no target waits for it"
        else
            echo "FAIL - $svc lacks the retry after 15 s ($restart, RestartSec=, RestartSteps=, RestartMaxDelaySec=, StartLimitIntervalSec=0, RestartForceExitStatus=75 for add-ons) or has an [Install] section"
            fail=1
        fi
    done
    for t in thinfloe-addon-boot-check.timer thinfloe-upgrade-boot-check.timer; do
        if grep -qx 'WantedBy=timers.target' "$CHECKSVC/$t" 2>/dev/null; then
            echo "ok   - $t is wanted by timers.target"
        else
            echo "FAIL - $t is not WantedBy=timers.target"
            fail=1
        fi
    done
else
    echo "FAIL - could not extract the check services"
    fail=1
fi
# On a USB boot the root's squashfs is a loop file on the ESP, so the ESP is
# busy until systemd-shutdown's last pass. With default dependencies its
# mount unit conflicts with umount.target and every reboot printed
# "Failed unmounting run-thinfloe-storage-efi.mount" (#69); without them
# systemd-shutdown remounts it read-only, which also clears the FAT's dirty
# bit. make qemu-smoke-grow reboots and checks both on a real shutdown.
ESPUNIT="$DPKG_TMP/espunit/etc/systemd/system/run-thinfloe-storage-efi.mount.d/thinfloe.conf"
if unsquashfs -no-xattrs -d "$DPKG_TMP/espunit" "$SQSH" \
        etc/systemd/system/run-thinfloe-storage-efi.mount.d/thinfloe.conf >/dev/null 2>&1 &&
   [[ -f "$ESPUNIT" ]] && grep -qxF 'DefaultDependencies=no' "$ESPUNIT"; then
    echo "ok   - the ESP mount is left to systemd-shutdown (DefaultDependencies=no)"
else
    echo "FAIL - run-thinfloe-storage-efi.mount has no drop-in with DefaultDependencies=no; every reboot fails to unmount the ESP"
    fail=1
fi
ADDONUNIT="$DPKG_TMP/addonunit/etc/systemd/system/thinfloe-addons.service"
if unsquashfs -no-xattrs -d "$DPKG_TMP/addonunit" "$SQSH" \
        etc/systemd/system/thinfloe-addons.service >/dev/null 2>&1 &&
   [[ -f "$ADDONUNIT" ]]; then
    before=$(grep -E '^Before=' "$ADDONUNIT" | tr -d '\r')
    if [[ "$before" == "Before=getty@tty1.service" ]]; then
        echo "ok   - thinfloe-addons.service is ordered before getty@tty1.service only"
    else
        echo "FAIL - thinfloe-addons.service Before= lines: ${before:-none}"
        fail=1
    fi
    # A hung dpkg must not hold the tty1 autologin forever; thinfloe-addon
    # gives each install 25 s at boot, so the next add-on still gets its turn.
    if grep -qxE 'TimeoutStartSec=120' "$ADDONUNIT"; then
        echo "ok   - thinfloe-addons.service has TimeoutStartSec=120"
    else
        echo "FAIL - thinfloe-addons.service has no TimeoutStartSec=120"
        fail=1
    fi
else
    echo "FAIL - could not extract thinfloe-addons.service"
    fail=1
fi

# The default home must carry the new-layout marker. Without it a home saved
# from it lists no marker, and every boot would treat it as an old home.
MARKER="$DPKG_TMP/hv/home/tfuser/.config/thinfloe/home-version"
if unsquashfs -no-xattrs -d "$DPKG_TMP/hv" "$SQSH" \
        home/tfuser/.config/thinfloe/home-version >/dev/null 2>&1 &&
   [[ -f "$MARKER" && "$(cat "$MARKER")" == "2" ]]; then
    echo "ok   - the default home carries ~/.config/thinfloe/home-version 2"
else
    echo "FAIL - the default home has no ~/.config/thinfloe/home-version holding 2"
    fail=1
fi

# The rest of the default home is in the new layout too: the environment and
# the sessionrc under ~/.config/thinfloe, and none of the 4.x files.
present "default home environment"  'home/tfuser/\.config/thinfloe/environment$'
present "default home sessionrc"    'home/tfuser/\.config/thinfloe/sessionrc$'
for old in .thinfloe-environment .thinfloe-sessionrc .thinfloe-home-version wifi.yaml; do
    absent "default home $old" "home/tfuser/${old//./\\.}\$"
done

# The keys the menu manages: the composer drops them from the user's file.
MK="$DPKG_TMP/mk/etc/thinfloe/menu-managed-keys"
if unsquashfs -no-xattrs -d "$DPKG_TMP/mk" "$SQSH" etc/thinfloe/menu-managed-keys >/dev/null 2>&1 &&
   [[ "$(grep -v '^#' "$MK" | grep -v '^$' | sort | tr '\n' ' ')" == \
      "THINFLOE_BRIGHTNESS_KEYS THINFLOE_NUMLOCK THINFLOE_VOLUME_KEYS XKB_DEFAULT_LAYOUT XKB_DEFAULT_MODEL XKB_DEFAULT_OPTIONS XKB_DEFAULT_VARIANT " ]]; then
    echo "ok   - /etc/thinfloe/menu-managed-keys lists the four XKB keys, THINFLOE_NUMLOCK and the two media key switches"
else
    echo "FAIL - /etc/thinfloe/menu-managed-keys does not list exactly the four XKB keys, THINFLOE_NUMLOCK and the two media key switches"
    fail=1
fi

# The keybindings labwc gets come from the image's composer, not from rc.xml
# alone (CLAUDE.md, "labwc has no keybindings unless a key switch is on"):
# with both switches off the composed rc.xml has no <keybind; with both on it
# has exactly the six media keys, each allowWhenInhibited="yes" (patch 0006
# lets such a binding past a ThinLinc grab or an OxuLnk inhibitor), and no
# other line carries that attribute.
CK="$DPKG_TMP/ck"
MEDIA_KEYS="XF86AudioLowerVolume XF86AudioMicMute XF86AudioMute XF86AudioRaiseVolume XF86MonBrightnessDown XF86MonBrightnessUp "
mkdir -p "$CK"
if unsquashfs -no-xattrs -d "$CK/x" "$SQSH" usr/bin/thinfloe-compose-labwc-config \
       etc/thinfloe/labwc etc/thinfloe/menu-managed-keys >/dev/null 2>&1 &&
   [[ -f "$CK/x/usr/bin/thinfloe-compose-labwc-config" && -f "$CK/x/etc/thinfloe/labwc/rc.xml" &&
      -f "$CK/x/etc/thinfloe/menu-managed-keys" ]]; then
    # compose_rc VOL BRI: the composed rc.xml for these switch values on stdout.
    compose_rc() {
        local d="$CK/$1-$2"
        mkdir -p "$d"
        printf 'THINFLOE_VOLUME_KEYS=%s\nTHINFLOE_BRIGHTNESS_KEYS=%s\n' "$1" "$2" >"$d/generated-env"
        TF_KB_CHECK=/nonexistent TF_MANAGED_KEYS="$CK/x/etc/thinfloe/menu-managed-keys" \
            sh "$CK/x/usr/bin/thinfloe-compose-labwc-config" "$CK/x/etc/thinfloe/labwc" \
            "$d/generated-env" "$d/no-user-env" "$d/out" >"$d/log" 2>&1 &&
            cat "$d/out/rc.xml"
    }
    if ! RC_OFF=$(compose_rc off off); then
        echo "FAIL - the image's composer failed with both key switches off: $(cat "$CK/off-off/log")"
        fail=1
    elif [[ $(grep -c '<keybind' <<<"$RC_OFF") -ne 0 || $(grep -c 'allowWhenInhibited *=' <<<"$RC_OFF") -ne 0 ]]; then
        echo "FAIL - with both key switches off the composed rc.xml has keybindings: $(grep -E '<keybind|allowWhenInhibited *=' <<<"$RC_OFF")"
        fail=1
    else
        echo "ok   - with both key switches off the composed rc.xml has no keybindings"
    fi
    if ! RC_ON=$(compose_rc on on); then
        echo "FAIL - the image's composer failed with both key switches on: $(cat "$CK/on-on/log")"
        fail=1
    else
        n_bind=$(grep -c '<keybind' <<<"$RC_ON")
        n_allow=$(grep -o 'allowWhenInhibited *=' <<<"$RC_ON" | wc -l)
        n_bind_allow=$(grep '<keybind' <<<"$RC_ON" | grep -c 'allowWhenInhibited="yes"')
        keys=$(grep -o '<keybind key="[^"]*"' <<<"$RC_ON" | sed 's/.*key="//; s/"$//' | sort | tr '\n' ' ')
        if [[ $n_bind -eq 6 && $n_bind_allow -eq 6 && $n_allow -eq 6 && "$keys" == "$MEDIA_KEYS" ]]; then
            echo "ok   - with both key switches on the composed rc.xml binds exactly the six media keys, each allowWhenInhibited"
        else
            echo "FAIL - with both key switches on: $n_bind keybindings, $n_bind_allow of them allowWhenInhibited=\"yes\", $n_allow allowWhenInhibited attributes in all, keys '$keys' (want 6, 6, 6, '$MEDIA_KEYS')"
            fail=1
        fi
    fi
else
    echo "FAIL - cannot extract the composer, /etc/thinfloe/labwc and menu-managed-keys from $SQSH"
    fail=1
fi

# --- the NUC7i3BNK field report, in the built image ---

# 1. The KMS wait script and unit must be present.
present "wait-kms script"           'usr/libexec/thinfloe/wait-kms$'
present "wait-kms unit"             'etc/systemd/system/thinfloe-wait-kms\.service$'
present "save-home exclude list"    'etc/thinfloe/save-home-exclude$'

# 2. The wait-kms unit must be enabled (WantedBy=multi-user.target).
if grep -qE 'etc/systemd/system/multi-user\.target\.wants/thinfloe-wait-kms\.service$' "$LIST"; then
    echo "ok   - wait-kms is enabled in multi-user.target"
else
    echo "FAIL - wait-kms is not enabled (missing from multi-user.target.wants)"
    fail=1
fi

# 3. The rejected thinfloe-local-network design must not return.
absent  "thinfloe-local-network unit" 'etc/systemd/system/thinfloe-local-network\.service$'
absent  "local-network installer"   'usr/libexec/thinfloe/install-local-network$'

# 4. The container ID must not be baked in; hostname is set by initramfs.
absent  "baked-in hostname"         '^squashfs-root/etc/hostname$'

# 5. The netplan config must exist and be mode 600 (see test-field-report.sh
# for the Dockerfile assertion).
if unsquashfs -no-xattrs -d "$DPKG_TMP/netplan" "$SQSH" \
        etc/netplan/ethernet.yaml >/dev/null 2>&1 &&
   [[ -f "$DPKG_TMP/netplan/etc/netplan/ethernet.yaml" ]]; then
    mode=$(stat -c%a "$DPKG_TMP/netplan/etc/netplan/ethernet.yaml")
    if [[ "$mode" == "600" ]]; then
        echo "ok   - ethernet.yaml exists at mode 600"
    else
        echo "FAIL - ethernet.yaml is mode $mode, not 600 (netplan: permissions too open)"
        fail=1
    fi
else
    echo "FAIL - cannot extract etc/netplan/ethernet.yaml from $SQSH"
    fail=1
fi

# 6. The save-home script must avoid the race where the old code would
# overwrite the home archive while it is being read: check for the atomic
# .new file pattern and absence of the legacy by-partlabel path.
if unsquashfs -no-xattrs -d "$DPKG_TMP/saveh" "$SQSH" \
        usr/bin/thinfloe-save-home >/dev/null 2>&1 &&
   [[ -f "$DPKG_TMP/saveh/usr/bin/thinfloe-save-home" ]]; then
    save_home="$DPKG_TMP/saveh/usr/bin/thinfloe-save-home"
    if grep -q 'home\.tar\.gz\.new' "$save_home"; then
        echo "ok   - thinfloe-save-home uses atomic .new file writes"
    else
        echo "FAIL - thinfloe-save-home does not use home.tar.gz.new (atomic write pattern)"
        fail=1
    fi
    if grep -q 'by-partlabel' "$save_home"; then
        echo "FAIL - thinfloe-save-home still references by-partlabel (legacy path)"
        fail=1
    else
        echo "ok   - thinfloe-save-home does not reference by-partlabel"
    fi
else
    echo "FAIL - cannot extract usr/bin/thinfloe-save-home from $SQSH"
    fail=1
fi

# 7. getty@tty1 is ordered after wait-kms: checked with the unit above.

# 8. thinfloe-upgrade: the save before finishing and the home copy onto a fresh
# drive. A stale image would keep the old 60 s save whose bare except hid a
# failed save, and would copy no home at all.
if unsquashfs -no-xattrs -d "$DPKG_TMP/upg" "$SQSH" usr/bin/thinfloe-upgrade >/dev/null 2>&1 &&
   [[ -f "$DPKG_TMP/upg/usr/bin/thinfloe-upgrade" ]]; then
    UPG="$DPKG_TMP/upg/usr/bin/thinfloe-upgrade"
    if grep -q 'def save_home_before_finish' "$UPG" && grep -q 'SAVE_HOME_TIMEOUT = 600' "$UPG"; then
        echo "ok   - thinfloe-upgrade saves the home with a 600 s bound and reports failure"
    else
        echo "FAIL - thinfloe-upgrade has no save_home_before_finish with SAVE_HOME_TIMEOUT = 600"
        fail=1
    fi
    if grep -qE 'timeout=60[,)]' "$UPG"; then
        echo "FAIL - thinfloe-upgrade still calls thinfloe-save-home with timeout=60 (kills a netboot upload)"
        fail=1
    else
        echo "ok   - thinfloe-upgrade no longer uses the 60 s save timeout"
    fi
    if grep -q 'def copy_home_to_drive' "$UPG"; then
        echo "ok   - thinfloe-upgrade can copy the home onto a fresh drive"
    else
        echo "FAIL - thinfloe-upgrade has no copy_home_to_drive"
        fail=1
    fi
    # Both identity files must never travel to another machine.
    if grep -q '"./.thinfloe-ssh-host-keys"' "$UPG"; then
        echo "ok   - home copy excludes the SSH host keystore"
    else
        echo "FAIL - home copy does not exclude ./.thinfloe-ssh-host-keys (two machines would share a host key)"
        fail=1
    fi
    for _p in './.config/thinfloe/ssh-host-keys' './.config/thinfloe/wg0.conf' \
              './cfg-attic/.thinfloe-ssh-host-keys' './cfg-attic/.dbrrg-ssh-host-keys' \
              './cfg-attic/wg0.conf' './cfg-attic/.thinfloe-password' \
              './cfg-attic/.save-home-exclude'; do
        if grep -qF "\"$_p\"" "$UPG"; then
            echo "ok   - home copy excludes $_p"
        else
            echo "FAIL - home copy does not exclude $_p"
            fail=1
        fi
    done
    if grep -q '"./wg0.conf"' "$UPG"; then
        echo "ok   - home copy excludes wg0.conf"
    else
        echo "FAIL - home copy does not exclude ./wg0.conf (two machines would share a WireGuard identity)"
        fail=1
    fi
else
    echo "FAIL - cannot extract usr/bin/thinfloe-upgrade from $SQSH"
    fail=1
fi
# thinfloe-menu rasterises on the CPU. The images this is built for have no
# Vulkan driver at all, and a GL path would make the menu's start depend on
# EGL context creation. A later switch to a GPU backend must fail here, not
# on a client. Both linking and dlopen are checked: winit and wgpu load
# their libraries at runtime.
MENU_TMP=$(mktemp -d)
TMPS+=("$MENU_TMP")
if unsquashfs -no-xattrs -d "$MENU_TMP/x" "$SQSH" usr/bin/thinfloe-menu >/dev/null 2>&1 &&
   [[ -f "$MENU_TMP/x/usr/bin/thinfloe-menu" ]]; then
    MB="$MENU_TMP/x/usr/bin/thinfloe-menu"
    if grep -qiE 'vulkan|libGL|libEGL|GLES' < <(readelf -d "$MB" | grep NEEDED); then
        echo "FAIL - thinfloe-menu links a GPU library"
        fail=1
    elif grep -aqE 'libvulkan\.so|libEGL\.so|libGLESv2\.so|libGL\.so' "$MB"; then
        echo "FAIL - thinfloe-menu names a GPU library it may dlopen"
        fail=1
    else
        echo "ok   - thinfloe-menu uses no GPU library"
    fi
else
    echo "FAIL - cannot extract usr/bin/thinfloe-menu from $SQSH"
    fail=1
fi

# The session body is the menu now; tlclient is one of its tiles.
if [[ -n "${SESS:-}" && -f "$SESS" ]] &&
   grep -q 'TF_MENU:-/usr/bin/thinfloe-menu' "$SESS" &&
   ! grep -q '/opt/thinlinc/bin/tlclient' < <(grep -v '^[[:space:]]*#' "$SESS"); then
    echo "ok   - thinfloe-session launches thinfloe-menu, not tlclient"
else
    echo "FAIL - thinfloe-session does not launch thinfloe-menu"
    fail=1
fi

# Cargo.lock is committed, so the image builds what was tested, and it
# carries no smithay-clipboard, which segfaults on Wayland.
LOCK=src/thinfloe-menu/Cargo.lock
if git ls-files --error-unmatch "$LOCK" >/dev/null 2>&1 &&
   ! grep -q '^name = "smithay-clipboard"$' "$LOCK"; then
    echo "ok   - $LOCK is committed and has no smithay-clipboard"
else
    echo "FAIL - $LOCK missing from git or pulls smithay-clipboard"
    fail=1
fi

# Every shipped tile is usable and its icon draws, checked by the menu
# itself: --check resolves each Icon= and renders it in the same rlimited,
# time-limited renderer process the session uses, so an icon that is missing
# or that the renderer refuses or cannot finish fails here, not as a letter
# on the screen. An add-on tile's icon is skipped while the add-on is not
# installed, which it never is in the image: test-addon-deps.sh checks
# ThinLinc's thinlinc_128.png after installing the client.
IMAGE="${TF_UBUNTU_IMAGE:-localhost/thinfloe-ubuntu:3.0.0}"
if check_out=$(podman run --rm --log-driver=none --network=none "$IMAGE" /usr/bin/thinfloe-menu --check 2>&1); then
    echo "ok   - every shipped tile is usable and its icon renders"
else
    echo "FAIL - thinfloe-menu --check in $IMAGE:"
    echo "$check_out"
    fail=1
fi
# The status area's elements are built into the menu; no element files ship
# (PR #6 had one per element in /etc/thinfloe/status/).
absent  "status element files" 'etc/thinfloe/status/'

# Audio devices start at full level, so the remote client sets the loudness.
# WirePlumber's own default for outputs is 0.064 (about -24 dB). Ask the
# image's WirePlumber, so a drop-in it does not parse fails here too.
present "WirePlumber volume drop-in" 'etc/wireplumber/wireplumber\.conf\.d/50-thinfloe-volume\.conf$'
# shellcheck disable=SC2016
WP_PROBE='export XDG_RUNTIME_DIR=/tmp/rt; mkdir -p -m 700 "$XDG_RUNTIME_DIR"
pipewire >/dev/null 2>&1 & sleep 1
wireplumber >/dev/null 2>&1 & sleep 3
for k in sink source; do
    printf "%s " "$k"; wpctl settings "device.routes.default-$k-volume" | sed -n "s/^Value: //p"
done'
wp_out=$(timeout 60 podman run --rm --log-driver=none --network=none "$IMAGE" sh -c "$WP_PROBE" 2>/dev/null)
if [[ "$wp_out" == $'sink 1.0\nsource 1.0' ]]; then
    echo "ok   - WirePlumber starts outputs and inputs at full volume"
else
    echo "FAIL - WirePlumber default device volumes are not 1.0: ${wp_out:-no answer}"
    fail=1
fi

# The version: RELEASE of the checkout, or RELEASE-dev+<sha>[.dirty] for a
# local build, written at export into the rootfs and artifacts/rootfs/version.
# In a release run (TF_VERSION is RELEASE, as make test passes it) only
# RELEASE itself passes: a dev rootfs left over from a local build must not.
# $1 = exported version, $2 = RELEASE, $3 = TF_VERSION of the run (may be empty)
version_ok() {
    [[ -n "$2" ]] || return 1
    if [[ "$3" == "$2" ]]; then
        [[ "$1" == "$2" ]]
    else
        [[ "$1" == "$2" || "$1" =~ ^"$2"-dev\+[0-9a-f]+(\.dirty)?$ ]]
    fi
}
# The rootfs $1 carries the version of the version file beside it, and
# version_ok takes it. $2 = RELEASE, $3 = TF_VERSION of the run, $4 = a scratch
# directory. test-release-version.sh runs it on a fake rootfs.
rootfs_version_ok() {
    local exported
    exported=$(cat "$(dirname "$1")/version" 2>/dev/null)
    unsquashfs -no-xattrs -q -d "$4/x" "$1" etc/thinfloe/version >/dev/null 2>&1 \
        && [[ -f "$4/x/etc/thinfloe/version" ]] \
        && [[ "$(cat "$4/x/etc/thinfloe/version")" == "$exported" ]] \
        && version_ok "$exported" "$2" "$3"
}
REL_TMP=$(mktemp -d)
TMPS+=("$REL_TMP")
rel=$(cat "$(dirname "$0")/../../RELEASE" 2>/dev/null)
exported=$(cat "$(dirname "$SQSH")/version" 2>/dev/null)
if rootfs_version_ok "$SQSH" "$rel" "${TF_VERSION:-}" "$REL_TMP"; then
    echo "ok   - /etc/thinfloe/version is artifacts/rootfs/version, of RELEASE ($exported)"
else
    echo "FAIL - /etc/thinfloe/version is not artifacts/rootfs/version ('$exported') of RELEASE ('$rel'), run TF_VERSION '${TF_VERSION:-}'"
    fail=1
fi
# Peripheral battery: the timer refreshes /run/thinfloe/peripherals/battery,
# which the menu's status area reads (no ThinLinc). The service also runs
# once at boot (multi-user.target, in parallel with the menu), the timer
# repeats it every 5 min, the watch service reads a device when it connects,
# and no unit may order itself before anything (see CLAUDE.md, the
# hook-order constraint).
present "battery tmpfiles"           'usr/lib/tmpfiles\.d/thinfloe-peripherals\.conf$'
if grep -qE 'etc/systemd/system/timers\.target\.wants/thinfloe-peripheral-battery\.timer$' "$LIST"; then
    echo "ok   - thinfloe-peripheral-battery.timer is enabled"
else
    echo "FAIL - thinfloe-peripheral-battery.timer is not enabled; the battery file would never be written"
    fail=1
fi
if grep -qE 'etc/systemd/system/multi-user\.target\.wants/thinfloe-peripheral-battery\.service$' "$LIST"; then
    echo "ok   - thinfloe-peripheral-battery.service is enabled in multi-user.target"
else
    echo "FAIL - thinfloe-peripheral-battery.service is not enabled; the status area would stay empty until the first timer firing"
    fail=1
fi
if grep -qE 'etc/systemd/system/[^/]*\.wants/thinfloe-peripheral-battery-watch\.service$' "$LIST"; then
    echo "FAIL - thinfloe-peripheral-battery-watch.service is enabled; a machine with no Logitech device would run it"
    fail=1
else
    echo "ok   - thinfloe-peripheral-battery-watch.service is not enabled; the udev rule starts it"
fi
if grep -qE 'etc/udev/rules\.d/90-thinfloe-peripheral-battery\.rules$' "$LIST"; then
    echo "ok   - the udev rule that starts the battery watcher is in the image"
else
    echo "FAIL - the udev rule is missing; a device that connects after boot would wait for the timer"
    fail=1
fi
PB="$DPKG_TMP/pb"
if unsquashfs -no-xattrs -d "$PB" "$SQSH" \
        etc/systemd/system/thinfloe-peripheral-battery.service \
        etc/systemd/system/thinfloe-peripheral-battery-watch.service \
        etc/systemd/system/thinfloe-peripheral-battery.timer \
        usr/lib/tmpfiles.d/thinfloe-peripherals.conf \
        usr/libexec/thinfloe/peripheral-battery >/dev/null 2>&1 &&
   [[ -f "$PB/etc/systemd/system/thinfloe-peripheral-battery.timer" ]]; then
    PBU="$PB/etc/systemd/system"
    if [[ -x "$PB/usr/libexec/thinfloe/peripheral-battery" ]]; then
        echo "ok   - the battery helper is executable"
    else
        echo "FAIL - /usr/libexec/thinfloe/peripheral-battery is missing or not executable"
        fail=1
    fi
    if ! grep -q '^OnBootSec' "$PBU/thinfloe-peripheral-battery.timer" &&
       grep -qx 'OnUnitActiveSec=5min' "$PBU/thinfloe-peripheral-battery.timer" &&
       ! grep -q '^RandomizedDelaySec' "$PBU/thinfloe-peripheral-battery.timer"; then
        echo "ok   - the battery timer repeats every 5 min and has no OnBootSec"
    else
        echo "FAIL - the battery timer has an OnBootSec, lacks OnUnitActiveSec=5min or has a random delay"
        fail=1
    fi
    if grep -qx 'ExecStart=/usr/libexec/thinfloe/peripheral-battery' "$PBU/thinfloe-peripheral-battery.service" 2>/dev/null &&
       grep -qx 'WantedBy=multi-user.target' "$PBU/thinfloe-peripheral-battery.service"; then
        echo "ok   - the battery service runs the helper and is wanted by multi-user.target"
    else
        echo "FAIL - the battery service is missing, runs something else, or lacks WantedBy=multi-user.target"
        fail=1
    fi
    if grep -qx 'TimeoutStartSec=60' "$PBU/thinfloe-peripheral-battery.service" 2>/dev/null; then
        echo "ok   - the battery service ends a hung run after 60 s"
    else
        echo "FAIL - the battery service lacks TimeoutStartSec=60 (a hung run would hold the helper's lock for ever)"
        fail=1
    fi
    PBW="$PBU/thinfloe-peripheral-battery-watch.service"
    if grep -qx 'Type=simple' "$PBW" 2>/dev/null &&
       grep -qx 'ExecStart=/usr/libexec/thinfloe/peripheral-battery watch' "$PBW" &&
       grep -qx 'Restart=on-failure' "$PBW" &&
       grep -qx 'RestartSec=5' "$PBW" &&
       ! grep -q '^WantedBy=' "$PBW"; then
        echo "ok   - the battery watch service runs the watcher, restarts on failure and has no WantedBy="
    else
        echo "FAIL - the battery watch service is missing, runs something else, does not restart or has a WantedBy="
        fail=1
    fi
    if grep -q '^Before=' "$PBU/thinfloe-peripheral-battery.timer" \
            "$PBU/thinfloe-peripheral-battery.service" "$PBW" 2>/dev/null; then
        echo "FAIL - a battery unit declares Before= (ordering cycle risk)"
        fail=1
    else
        echo "ok   - the battery units declare no Before="
    fi
    if grep -qx 'd /run/thinfloe/peripherals 0755 root root' "$PB/usr/lib/tmpfiles.d/thinfloe-peripherals.conf" &&
       grep -qx 'd /run/thinfloe/peripherals-state 0700 root root' "$PB/usr/lib/tmpfiles.d/thinfloe-peripherals.conf"; then
        echo "ok   - the battery directory is 0755, the state directory 0700"
    else
        echo "FAIL - the battery directories are missing or have the wrong mode"
        fail=1
    fi
else
    echo "FAIL - cannot extract the battery units from $SQSH"
    fail=1
fi

# Logi Bolt mic key: thinfloe-logitech-keys.service sends F20 through
# /dev/uinput. Like the battery watcher it is not enabled (the udev rule
# starts it), declares no Before= and has no [Install]. Without uinput in
# the kernel it would restart for ever.
LK="$DPKG_TMP/lk"
if unsquashfs -no-xattrs -d "$LK" "$SQSH" \
        etc/systemd/system/thinfloe-logitech-keys.service \
        etc/udev/rules.d/90-thinfloe-peripheral-battery.rules \
        usr/libexec/thinfloe/logitech-keys >/dev/null 2>&1 &&
   [[ -f "$LK/etc/systemd/system/thinfloe-logitech-keys.service" ]]; then
    LKU="$LK/etc/systemd/system/thinfloe-logitech-keys.service"
    if [[ -x "$LK/usr/libexec/thinfloe/logitech-keys" ]]; then
        echo "ok   - the Bolt key program is executable"
    else
        echo "FAIL - /usr/libexec/thinfloe/logitech-keys is missing or not executable"
        fail=1
    fi
    if grep -qx 'Type=simple' "$LKU" &&
       grep -qx 'ExecStart=/usr/libexec/thinfloe/logitech-keys' "$LKU" &&
       grep -qx 'Restart=on-failure' "$LKU" &&
       grep -qx 'RestartSec=5' "$LKU"; then
        echo "ok   - the Bolt key service runs the program and restarts on failure"
    else
        echo "FAIL - the Bolt key service runs something else or does not restart on failure"
        fail=1
    fi
    if grep -q '^Before=' "$LKU"; then
        echo "FAIL - the Bolt key service declares Before= (ordering cycle risk)"
        fail=1
    else
        echo "ok   - the Bolt key service declares no Before="
    fi
    if grep -q '^\[Install\]' "$LKU" || grep -qE 'etc/systemd/system/[^/]*\.wants/thinfloe-logitech-keys\.service$' "$LIST"; then
        echo "FAIL - the Bolt key service is enabled or has [Install]; a machine with no Logitech device would run it"
        fail=1
    else
        echo "ok   - the Bolt key service is not enabled; the udev rule starts it"
    fi
    if grep -qE '^ACTION!="remove".*ENV\{SYSTEMD_WANTS\}\+="thinfloe-logitech-keys\.service"' \
            "$LK/etc/udev/rules.d/90-thinfloe-peripheral-battery.rules"; then
        echo "ok   - the udev rule wants the Bolt key service"
    else
        echo "FAIL - the udev rule does not want thinfloe-logitech-keys.service"
        fail=1
    fi
else
    echo "FAIL - cannot extract the Bolt key service from $SQSH"
    fail=1
fi
# uinput: built in (modules.builtin) or a module that has a devname alias,
# which makes udev create /dev/uinput; else the service restarts for ever.
if unsquashfs -no-xattrs -d "$DPKG_TMP/lkm" "$SQSH" 'usr/lib/modules/*/modules.builtin' \
        'usr/lib/modules/*/modules.devname' >/dev/null 2>&1 &&
   { grep -qs '/uinput\.ko' "$DPKG_TMP"/lkm/usr/lib/modules/*/modules.builtin ||
     grep -qs '^uinput ' "$DPKG_TMP"/lkm/usr/lib/modules/*/modules.devname; }; then
    echo "ok   - the kernel provides /dev/uinput (built in or by devname alias)"
else
    echo "FAIL - the kernel has no uinput built in or in modules.devname; the Bolt key service would restart for ever"
    fail=1
fi

# The Keyboard tab reads the layout list from xkb-data; named in the Dockerfile.
# usr/share/X11/xkb is a link to ../xkeyboard-config-2; without
# -follow-symlinks unsquashfs extracts nothing and still exits 0.
if unsquashfs -no-xattrs -follow-symlinks -d "$DPKG_TMP/xkb" "$SQSH" usr/share/X11/xkb/rules/evdev.xml >/dev/null 2>&1 &&
   [[ -f "$DPKG_TMP/xkb/usr/share/X11/xkb/rules/evdev.xml" ]] &&
   [[ $(stat -c %s "$DPKG_TMP/xkb/usr/share/X11/xkb/rules/evdev.xml") -gt 102400 ]]; then
    echo "ok   - the image has the XKB registry"
else
    echo "FAIL - /usr/share/X11/xkb/rules/evdev.xml is missing or under 100 kB"
    fail=1
fi

# The volume keys run pactl (pulseaudio-utils, through pipewire-pulse);
# the brightness keys run ddcutil, which talks DDC/CI over /dev/i2c-*: the
# i2c-dev module, loaded at boot, and a udev rule that gives the seat's
# user (tfuser) the GPU's buses.
present "pactl"   'usr/bin/pactl$'
present "ddcutil" 'usr/bin/ddcutil$'
DDC_TMP=$(mktemp -d)
TMPS+=("$DDC_TMP")
if unsquashfs -no-xattrs -d "$DDC_TMP/x" "$SQSH" usr/bin/ddcutil etc/modules-load.d/thinfloe-i2c.conf >/dev/null 2>&1 &&
   [[ -f "$DDC_TMP/x/usr/bin/ddcutil" ]]; then
    missing=""
    for lib in $(readelf -d "$DDC_TMP/x/usr/bin/ddcutil" | sed -n 's/.*(NEEDED).*\[\(.*\)\]$/\1/p'); do
        grep -qE "/(usr/)?lib/(x86_64-linux-gnu/)?${lib//./\\.}$" "$LIST" || missing+=" $lib"
    done
    if [[ -z "$missing" ]]; then
        echo "ok   - every library ddcutil needs is in the image"
    else
        echo "FAIL - ddcutil needs libraries the image lacks:$missing"
        fail=1
    fi
else
    echo "FAIL - cannot extract usr/bin/ddcutil from $SQSH"
    fail=1
fi
if grep -qx 'i2c-dev' "$DDC_TMP/x/etc/modules-load.d/thinfloe-i2c.conf" 2>/dev/null; then
    echo "ok   - i2c-dev is loaded at boot (etc/modules-load.d/thinfloe-i2c.conf)"
else
    echo "FAIL - etc/modules-load.d/thinfloe-i2c.conf is missing or has no i2c-dev line"
    fail=1
fi
if grep -qE 'usr/lib/modules/[^/]+/kernel/drivers/i2c/i2c-dev\.ko' "$LIST" ||
   { unsquashfs -no-xattrs -d "$DDC_TMP/m" "$SQSH" 'usr/lib/modules/*/modules.builtin' >/dev/null 2>&1 &&
     grep -qs '/i2c-dev\.ko$' "$DDC_TMP"/m/usr/lib/modules/*/modules.builtin; }; then
    echo "ok   - the kernel has i2c-dev"
else
    echo "FAIL - the kernel has no i2c-dev (no module, not built in)"
    fail=1
fi
uaccess=""
if unsquashfs -no-xattrs -d "$DDC_TMP/r" "$SQSH" usr/lib/udev/rules.d >/dev/null 2>&1; then
    uaccess=$(grep -lE 'i2c.*uaccess|uaccess.*i2c' "$DDC_TMP"/r/usr/lib/udev/rules.d/*.rules 2>/dev/null | xargs -r -n1 basename | tr '\n' ' ')
fi
if [[ -n "$uaccess" ]]; then
    echo "ok   - a udev rule gives the seat's user the i2c devices ($uaccess)"
else
    echo "FAIL - no rule under usr/lib/udev/rules.d/ has uaccess on a line that names i2c"
    fail=1
fi

# ddcutil depends on i2c-tools, which depends on perl for its decode-*
# scripts only. slim-rootfs.sh removes the payload of perl, libperl5.* and
# perl-modules-5.*; perl-base (Essential: debconf, adduser, the maintainer
# script helpers) stays and must still run.
absent  "perl's module tree"  'usr/share/perl/5[^/]*/'
absent  "perl's XS module tree" 'usr/lib/x86_64-linux-gnu/perl/5[^/]*/'
absent  "libperl"             'usr/lib/x86_64-linux-gnu/libperl\.so'
present "perl-base's perl"    'usr/bin/perl$'
present "perl-base's modules" 'usr/lib/x86_64-linux-gnu/perl-base/strict\.pm$'
perl_out=$(podman run --rm --log-driver=none --network=none "$IMAGE" \
    /usr/bin/perl -e 'use strict; use warnings; print "ok"' 2>&1)
if [[ "$perl_out" == "ok" ]]; then
    echo "ok   - perl-base runs a strict script"
else
    echo "FAIL - /usr/bin/perl -e 'use strict; use warnings' in $IMAGE: ${perl_out:-no output}"
    fail=1
fi
# Every file in the image whose #! line names perl, matched against this
# list (first matching glob wins): package | verdict | why. "ok" means the
# file is used and must compile (perl -c, with its #! flags) on perl-base
# alone; "dead" means nothing on a ThinFloe client runs it. A perl script
# that no line matches fails and names itself, and so does a line without a
# file.
PERL_SCRIPTS='/usr/bin/c_rehash|openssl|ok|ca-certificates update hook
/usr/bin/ddcmon|i2c-tools|ok|manual monitor probe; ddcutil does not use it
/usr/bin/decode-dimms|i2c-tools|ok|manual RAM SPD decoder; nothing calls it
/usr/bin/decode-edid|i2c-tools|ok|manual EDID decoder; nothing calls it
/usr/bin/decode-vaio|i2c-tools|ok|manual Sony EEPROM decoder; nothing calls it
/usr/sbin/i2c-stub-from-dump|i2c-tools|ok|manual i2c-stub loader; nothing calls it
/usr/bin/deb-systemd-helper|init-system-helpers|ok|maintainer scripts (add-on dpkg -i)
/usr/bin/deb-systemd-invoke|init-system-helpers|ok|maintainer scripts (add-on dpkg -i)
/usr/sbin/update-rc.d|init-system-helpers|ok|maintainer scripts (add-on dpkg -i)
/usr/sbin/adduser|adduser|ok|maintainer scripts
/usr/sbin/deluser|adduser|ok|maintainer scripts
/usr/sbin/pam-auth-update|libpam-runtime|ok|maintainer scripts
/usr/sbin/pam_getenv|libpam-runtime|ok|PAM helper
/usr/sbin/update-locale|locales|ok|locale configuration
/usr/sbin/validlocale|locales|ok|locale configuration
/usr/bin/ucfq|ucf|ok|maintainer scripts
/usr/bin/linux-run-hooks|linux-base|ok|kernel maintainer scripts
/usr/bin/linux-update-symlinks|linux-base|ok|kernel maintainer scripts
/usr/bin/linux-version|linux-base|ok|kernel maintainer scripts
/usr/bin/linux-check-removal|linux-base|dead|kernel removal only; perl -c runs its usage check
/usr/bin/helpztags|vim-common|ok|vim help tags; nothing calls it
/usr/lib/ssl/misc/CA.pl|openssl|ok|manual CA helper; nothing calls it
/usr/lib/ssl/misc/tsget.pl|openssl|dead|needs WWW::Curl, missing with full perl too
/usr/lib/dpkg/methods/apt/setup|apt|dead|dselect access method; dselect is not used
/usr/share/rsync/scripts/lsh|rsync|dead|rsync test helper, needs English.pm
/usr/share/rsync/scripts/*|rsync|ok|example scripts; nothing calls them
/usr/lib/x86_64-linux-gnu/perl-base/*|perl-base|ok|perl-base itself
/usr/bin/debconf*|debconf|ok|debconf, used by maintainer scripts
/usr/sbin/dpkg-preconfigure|debconf|ok|debconf
/usr/sbin/dpkg-reconfigure|debconf|ok|debconf
/usr/share/debconf/*|debconf|ok|debconf frontend
/usr/share/perl5/Debian/DebConf/Client/ConfModule.pm|debconf|dead|old client API, no package uses it; loading it starts a frontend
/usr/share/perl5/Debconf/DbDriver/LDAP.pm|debconf|dead|needs Net::LDAP, missing with full perl too
/usr/share/perl5/Debconf/Element/Gnome.pm|debconf|dead|Gnome frontend needs Gtk3, missing with full perl too
/usr/share/perl5/Debconf/Element/Gnome/*|debconf|dead|Gnome frontend needs Gtk3, missing with full perl too
/usr/share/perl5/Debconf/FrontEnd/Gnome.pm|debconf|dead|Gnome frontend needs Gtk3, missing with full perl too
/usr/share/perl5/Debconf/FrontEnd/Web.pm|debconf|dead|Web frontend needs CGI, missing with full perl too
/usr/share/perl5/Debconf/FrontEnd/Readline.pm|debconf|dead|needs Term::ReadLine; debconf falls back to Teletype or Noninteractive
/usr/share/perl5/Debconf/FrontEnd/Text.pm|debconf|dead|needs Term::ReadLine; debconf falls back to Teletype or Noninteractive
/usr/share/perl5/Debconf/Element/Noninteractive/Error.pm|debconf|dead|does not compile with full perl either (undeclared $mail, a debconf bug)
/usr/share/perl5/Debconf/*|debconf|ok|debconf modules'
# Runs in the image: prints "<path>\tOK" or "<path>\tFAIL\t<first error line>"
# for every regular file whose first line is a perl #! line.
# shellcheck disable=SC2016
PERL_SCAN='import os, re, subprocess
pat = re.compile(rb"^#!\s*(\S*/)?(env\s+(-\S+\s+)*)?perl[0-9.]*(\s|$)")
skip = ("/proc", "/sys", "/dev", "/run", "/tmp")
for root, dirs, files in os.walk("/"):
    dirs[:] = sorted(d for d in dirs if os.path.join(root, d) not in skip)
    for name in sorted(files):
        p = os.path.join(root, name)
        if os.path.islink(p) or not os.path.isfile(p):
            continue
        try:
            with open(p, "rb") as fh:
                head = fh.readline(200)
        except OSError:
            continue
        if not pat.match(head):
            continue
        flags = [w for w in head.decode("latin-1").split()[1:] if w.startswith("-")]
        r = subprocess.run(["/usr/bin/perl", *flags, "-c", p], stdin=subprocess.DEVNULL,
                           stdout=subprocess.DEVNULL, stderr=subprocess.PIPE, timeout=30)
        if r.returncode == 0:
            print(p + "\tOK")
        else:
            err = r.stderr.decode("utf-8", "replace").strip().splitlines() or ["exit %d" % r.returncode]
            print(p + "\tFAIL\t" + err[0][:160])'
if scan_out=$(timeout 300 podman run --rm --log-driver=none --network=none "$IMAGE" \
        python3 -I -c "$PERL_SCAN" 2>&1) && [[ -n "$scan_out" ]]; then
    declare -A perl_used=()
    perl_bad=0
    while IFS=$'\t' read -r path status err; do
        hit=""
        while IFS='|' read -r pattern _ verdict _; do
            # shellcheck disable=SC2053 # pattern is a glob on purpose
            if [[ $path == $pattern ]]; then hit="$verdict"; perl_used[$pattern]=1; break; fi
        done <<<"$PERL_SCRIPTS"
        if [[ -z "$hit" ]]; then
            echo "FAIL - perl script $path is not on the list in this test (${status}${err:+: $err})"
            perl_bad=1
        elif [[ $hit == ok && $status != OK ]]; then
            echo "FAIL - perl script $path does not compile on perl-base: $err"
            perl_bad=1
        fi
    done <<<"$scan_out"
    while IFS='|' read -r pattern pkg _; do
        if [[ -z "${perl_used[$pattern]:-}" ]]; then
            echo "FAIL - perl list line matches no file in the image: $pattern ($pkg)"
            perl_bad=1
        fi
    done <<<"$PERL_SCRIPTS"
    if [[ $perl_bad -eq 0 ]]; then
        echo "ok   - every perl script in the image is listed; the used ones compile on perl-base ($(grep -c . <<<"$scan_out") files)"
    else
        fail=1
    fi
else
    echo "FAIL - cannot scan $IMAGE for perl scripts: ${scan_out:-no output}"
    fail=1
fi

# Links to files the image does not have. gnu-coreutils' LC_TIME/coreutils.mo
# point into LC_MESSAGES, which the dpkg excludes drop (see the Dockerfile).
# systemd's tmpfiles made /var/log/README and /etc/vconsole.conf at each
# boot; the overlay replaces legacy.conf and debian.conf without those two
# lines. Any other difference from systemd's file means systemd changed it,
# and the copy must be made again.
absent "the LC_TIME coreutils.mo links" '^squashfs-root/usr/share/locale/[^/]+/LC_TIME/coreutils\.mo$'
absent "/var/log/README"                '^squashfs-root/var/log/README$'
absent "/etc/vconsole.conf"             '^squashfs-root/etc/vconsole\.conf$'
TF_TMP=$(mktemp -d)
TMPS+=("$TF_TMP")
tf_lines() { grep -v -e '^#' -e '^[[:space:]]*$' "$1"; }
if unsquashfs -no-xattrs -d "$TF_TMP/x" "$SQSH" \
        usr/lib/tmpfiles.d/legacy.conf usr/lib/tmpfiles.d/debian.conf \
        etc/tmpfiles.d/legacy.conf etc/tmpfiles.d/debian.conf >/dev/null 2>&1; then
    for pair in "legacy.conf /var/log/README" "debian.conf /etc/vconsole.conf"; do
        f=${pair%% *} path=${pair#* }
        sys="$TF_TMP/x/usr/lib/tmpfiles.d/$f" ours="$TF_TMP/x/etc/tmpfiles.d/$f"
        if ! [[ -f "$sys" && -f "$ours" ]]; then
            echo "FAIL - $f is missing from usr/lib/tmpfiles.d or etc/tmpfiles.d"
            fail=1
        elif ! tf_lines "$sys" | grep -qF " $path "; then
            echo "FAIL - systemd's $f no longer makes $path: drop etc/tmpfiles.d/$f from the overlay"
            fail=1
        elif diff <(tf_lines "$sys" | grep -vF " $path ") <(tf_lines "$ours") >/dev/null; then
            echo "ok   - etc/tmpfiles.d/$f is systemd's without $path"
        else
            echo "FAIL - systemd's $f changed; copy it again into overlay/etc/tmpfiles.d/ without $path"
            fail=1
        fi
    done
else
    echo "FAIL - cannot extract the tmpfiles.d files from $SQSH"
    fail=1
fi

if [[ $fail -ne 0 ]]; then
    echo ""
    echo "FAILED - session stack is not as expected"
    exit 1
fi

echo ""
echo "PASSED - Wayland session stack correct"
exit 0
