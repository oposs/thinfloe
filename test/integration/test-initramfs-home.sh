#!/bin/bash
# Offline tests for the initramfs home restore helpers in thinfloe-lib.sh.
#
# The home restore moved out of /etc/profile.d/10-thinfloe-session.sh and into
# the initramfs so that /home/tfuser is populated before multi-user.target -
# which is what lets the SSH host keys ride along inside the home archive
# instead of needing their own EFI file or boot-server endpoint. See
# docs/superpowers/specs/2026-08-12-four-defects-design.md.
#
# This runs without a container and without root: it stubs dracut's logging
# functions and curl, and calls the library functions directly. It therefore
# proves the logic, not the integration - setup-overlay.sh calling
# restore_home at the right moment is covered by make qemu-smoke.
#
# Usage: test/integration/test-initramfs-home.sh

set -uo pipefail

REPO="$(cd "$(dirname "$0")/../.." && pwd)"
LIB="$REPO/overlay/usr/lib/dracut/modules.d/90thinfloe/thinfloe-lib.sh"

if [[ ! -f "$LIB" ]]; then
    echo "FAIL: $LIB not found" >&2
    exit 1
fi

WORK=$(mktemp -d)
trap 'rm -rf "$WORK"' EXIT

fail=0
ok()  { echo "ok   - $1"; }
bad() { echo "FAIL - $1"; fail=1; }

# dracut's logging helpers are absent outside an initramfs. Define them
# before sourcing so the library's "type info || . /lib/dracut-lib.sh"
# guard does not try to pull in the real one.
info() { :; }
warn() { echo "warn: $*" >>"$WORK/warnings"; }
dinfo() { :; }
tf_log() { :; }
# restore_home hands home-layout to tfuser; the test runs unprivileged.
chown() { echo "$@" >>"$WORK/chown"; }
die()  { echo "die: $*" >>"$WORK/deaths"; return 1; }
: >"$WORK/warnings"
: >"$WORK/deaths"
: >"$WORK/chown"

# thinfloe-lib.sh guards its body with "if [ -z "$_TF_LIB_LOADED" ]", which
# under bash's `set -u` needs the variable to already exist (even unset) or
# referencing it aborts the script before the guard can even run.
_TF_LIB_LOADED=""

# shellcheck source=/dev/null
. "$LIB"
# The library redefines tf_log to write to /dev/console; silence it again.
tf_log() { :; }

# --- tf_home_url ------------------------------------------------------

url=$(tf_home_url "http://boot.example.org/tl/ramroot.sqsh" "aa:bb:cc:dd:ee:ff")
if [[ "$url" == "http://boot.example.org/tl/home.pkg?mac=aa:bb:cc:dd:ee:ff" ]]; then
    ok "tf_home_url builds the archive URL from the ramroot URL"
else
    bad "tf_home_url returned '$url'"
fi

if tf_home_url "" "aa:bb:cc:dd:ee:ff" >/dev/null 2>&1; then
    bad "tf_home_url accepted an empty ramroot URL"
else
    ok "tf_home_url rejects an empty ramroot URL"
fi

if tf_home_url "http://x/tl/ramroot.sqsh" "" >/dev/null 2>&1; then
    bad "tf_home_url accepted an empty MAC"
else
    ok "tf_home_url rejects an empty MAC"
fi

# --- tf_record_boot_mac ----------------------------------------------

mkdir -p "$WORK/sysfs/eth0" "$WORK/state"
echo "de:ad:be:ef:00:01" >"$WORK/sysfs/eth0/address"

if tf_record_boot_mac "$WORK/sysfs/eth0/address" "$WORK/state" &&
   [[ "$(cat "$WORK/state/boot-mac")" == "de:ad:be:ef:00:01" ]]; then
    ok "tf_record_boot_mac writes the MAC to <state-dir>/boot-mac"
else
    bad "tf_record_boot_mac did not record the MAC"
fi

if tf_record_boot_mac "$WORK/sysfs/nosuch/address" "$WORK/state" 2>/dev/null; then
    bad "tf_record_boot_mac succeeded on a missing address file"
else
    ok "tf_record_boot_mac fails on a missing address file"
fi

# --- tf_route_iface ---------------------------------------------------
#
# The boot MAC comes from the interface holding the default route, not from
# the first /sys/class/net entry.

routes='default via 10.0.2.2 dev enp0s3 proto dhcp src 10.0.2.15 metric 1024
default via 192.168.1.1 dev enp1s0 proto dhcp src 192.168.1.9 metric 2048'
got=$(printf '%s\n' "$routes" | tf_route_iface)
[[ "$got" == enp0s3 ]] && ok "tf_route_iface picks the first default route's device" \
    || bad "tf_route_iface returned '$got', want enp0s3"
if got=$(printf '' | tf_route_iface); then
    bad "tf_route_iface succeeded with no default route (printed '$got')"
else
    ok "tf_route_iface fails with no default route"
fi

MS_SRC="$REPO/overlay/usr/lib/dracut/modules.d/90thinfloe/mount-squashfs.sh"
if grep -qE '\bdhclient\b|/sys/class/net/\*' < <(grep -v '^[[:space:]]*#' "$MS_SRC"); then
    bad "mount-squashfs.sh still runs dhclient or picks the first /sys/class/net entry"
else
    ok "mount-squashfs.sh leaves DHCP to networkd and takes the lease's interface"
fi

# --- tf_restore_home_from_file ---------------------------------------

# Build a home archive the way thinfloe-save-home does: tar czf from inside
# $HOME, so members are stored as ./relative paths.
mkdir -p "$WORK/src-home/.thinlinc"
echo "layout=ch" >"$WORK/src-home/.thinfloe-environment"
echo "tlconf" >"$WORK/src-home/.thinlinc/tlclient.conf"
( cd "$WORK/src-home" && tar czf "$WORK/home.tar.gz" . )

TARGET="$WORK/newroot/home/tfuser"
mkdir -p "$TARGET"

if tf_restore_home_from_file "$WORK/home.tar.gz" "$TARGET" &&
   [[ -f "$TARGET/.thinfloe-environment" ]] &&
   [[ -f "$TARGET/.thinlinc/tlclient.conf" ]]; then
    ok "restore_home_from_file extracts the archive into the target home"
else
    bad "restore_home_from_file did not extract the archive"
fi

# An absent archive is the normal first-boot case, not an error condition -
# it must not be fatal and must leave the default home alone.
mkdir -p "$WORK/newroot2/home/tfuser"
echo "shipped-default" >"$WORK/newroot2/home/tfuser/.bashrc"
if tf_restore_home_from_file "$WORK/nope.tar.gz" "$WORK/newroot2/home/tfuser" 2>/dev/null; then
    bad "restore_home_from_file reported success on a missing archive"
else
    ok "restore_home_from_file fails quietly on a missing archive"
fi
if [[ "$(cat "$WORK/newroot2/home/tfuser/.bashrc")" == "shipped-default" ]]; then
    ok "missing archive leaves the shipped default home intact"
else
    bad "missing archive damaged the default home"
fi

# A corrupt archive must warn and return non-zero, never abort the boot.
echo "this is not a tarball" >"$WORK/corrupt.tar.gz"
mkdir -p "$WORK/newroot3/home/tfuser"
if tf_restore_home_from_file "$WORK/corrupt.tar.gz" "$WORK/newroot3/home/tfuser" 2>/dev/null; then
    bad "restore_home_from_file reported success on a corrupt archive"
else
    ok "restore_home_from_file fails on a corrupt archive"
fi
if [[ ! -s "$WORK/deaths" ]]; then
    ok "no die() was called on any failure path"
else
    bad "a failure path called die(): $(cat "$WORK/deaths")"
fi

# Valid gzip that is not a tar: decompresses cleanly, lists no members, and
# GNU tar exits 0 on it. Without an explicit member check this reports a
# successful restore having restored nothing - see the comment in
# tf_restore_home_from_file for why that is worse than it sounds.
printf 'gzipped, but not a tar archive' | gzip > "$WORK/gz-not-tar.tar.gz"
mkdir -p "$WORK/newroot7/home/tfuser"
echo "shipped-default" >"$WORK/newroot7/home/tfuser/.bashrc"
if tf_restore_home_from_file "$WORK/gz-not-tar.tar.gz" \
        "$WORK/newroot7/home/tfuser" 2>/dev/null; then
    bad "restore_home_from_file reported success on a valid-gzip non-tar payload"
else
    ok "restore_home_from_file rejects a valid-gzip non-tar payload"
fi
if [[ "$(cat "$WORK/newroot7/home/tfuser/.bashrc")" == "shipped-default" ]]; then
    ok "valid-gzip non-tar payload leaves the default home intact"
else
    bad "valid-gzip non-tar payload damaged the default home"
fi

# --- tf_restore_home_from_url ----------------------------------------

# Stub curl. $TF_TEST_CURL_MODE selects the behaviour under test.
STUBS="$WORK/stubs"
mkdir -p "$STUBS"
cat >"$STUBS/curl" <<'STUB'
#!/bin/bash
# Minimal curl stand-in: find the -o target, act per TF_TEST_CURL_MODE.
out=""
prev=""
for a in "$@"; do
    [[ "$prev" == "-o" ]] && out="$a"
    prev="$a"
done
case "${TF_TEST_CURL_MODE:-ok}" in
    ok)      cp "$TF_TEST_CURL_PAYLOAD" "$out"; exit 0 ;;
    notfound) exit 22 ;;   # curl -f exit code for an HTTP 4xx
    timeout)  exit 28 ;;   # curl exit code for a timeout
esac
STUB
chmod +x "$STUBS/curl"
PATH="$STUBS:$PATH"
export TF_TEST_CURL_PAYLOAD="$WORK/home.tar.gz"

mkdir -p "$WORK/newroot4/home/tfuser"
TF_TEST_CURL_MODE=ok
export TF_TEST_CURL_MODE
if tf_restore_home_from_url "http://boot/tl/home.pkg?mac=x" \
        "$WORK/newroot4/home/tfuser" 5 "$WORK/dl.pkg" &&
   [[ -f "$WORK/newroot4/home/tfuser/.thinfloe-environment" ]]; then
    ok "restore_home_from_url extracts a fetched archive"
else
    bad "restore_home_from_url did not extract a fetched archive"
fi
if [[ ! -e "$WORK/dl.pkg" ]]; then
    ok "restore_home_from_url removes its temporary download"
else
    bad "restore_home_from_url left $WORK/dl.pkg behind"
fi

# First netboot of a machine the server has never seen: a 404 is expected,
# not a fault.
mkdir -p "$WORK/newroot5/home/tfuser"
TF_TEST_CURL_MODE=notfound
if tf_restore_home_from_url "http://boot/tl/home.pkg?mac=x" \
        "$WORK/newroot5/home/tfuser" 5 "$WORK/dl5.pkg" 2>/dev/null; then
    bad "restore_home_from_url reported success on a 404"
else
    ok "restore_home_from_url fails quietly on a 404"
fi

# A hanging boot server must not hang the boot.
mkdir -p "$WORK/newroot6/home/tfuser"
TF_TEST_CURL_MODE=timeout
if tf_restore_home_from_url "http://boot/tl/home.pkg?mac=x" \
        "$WORK/newroot6/home/tfuser" 5 "$WORK/dl6.pkg" 2>/dev/null; then
    bad "restore_home_from_url reported success on a timeout"
else
    ok "restore_home_from_url fails quietly on a timeout"
fi

# The bounded wait is the whole point: the login-time script this replaces
# looped on ping forever, which in an initramfs is a machine that never boots
# and has no console to interrupt it.
if grep -q -- '--max-time' \
        "$REPO/overlay/usr/lib/dracut/modules.d/90thinfloe/thinfloe-lib.sh"; then
    ok "the fetch is bounded by --max-time"
else
    bad "no --max-time in the fetch - an unbounded wait would hang the boot"
fi

if [[ ! -s "$WORK/deaths" ]]; then
    ok "still no die() on any failure path"
else
    bad "a failure path called die(): $(cat "$WORK/deaths")"
fi

# --- restore_home (orchestrator) ----------------------------------------

# USB boot: ramroot is a relative path, archive sits at the EFI mount root.
mkdir -p "$WORK/usb/efi" "$WORK/usb/state" "$WORK/usb/newroot/home/tfuser"
cp "$WORK/home.tar.gz" "$WORK/usb/efi/home.tar.gz"
if restore_home "$WORK/usb/newroot" "$WORK/usb/efi" "$WORK/usb/state" \
        "tl/ramroot.sqsh" &&
   [[ -f "$WORK/usb/newroot/home/tfuser/.thinfloe-environment" ]]; then
    ok "restore_home restores from the EFI partition on USB boot"
else
    bad "restore_home did not restore from the EFI partition"
fi
if [[ "$(cat "$WORK/usb/state/home-restore" 2>/dev/null)" == "ok" ]]; then
    ok "restore_home records 'ok' after a successful USB restore"
else
    bad "restore_home did not record 'ok' after a successful USB restore (got: $(cat "$WORK/usb/state/home-restore" 2>/dev/null))"
fi

# USB boot, corrupt archive: thinfloe-save-home must NOT be allowed to save
# over the good archive with this default home, so the marker is "failed",
# not "absent" - there WAS something at the archive path, it just did not
# restore.
mkdir -p "$WORK/usbcorrupt/efi" "$WORK/usbcorrupt/state" "$WORK/usbcorrupt/newroot/home/tfuser"
echo "this is not a tarball" >"$WORK/usbcorrupt/efi/home.tar.gz"
if restore_home "$WORK/usbcorrupt/newroot" "$WORK/usbcorrupt/efi" \
        "$WORK/usbcorrupt/state" "tl/ramroot.sqsh"; then
    ok "restore_home returns 0 on a corrupt USB archive"
else
    bad "restore_home returned non-zero on a corrupt USB archive"
fi
if [[ "$(cat "$WORK/usbcorrupt/state/home-restore" 2>/dev/null)" == "failed" ]]; then
    ok "restore_home records 'failed' for a corrupt USB archive"
else
    bad "restore_home did not record 'failed' for a corrupt USB archive (got: $(cat "$WORK/usbcorrupt/state/home-restore" 2>/dev/null))"
fi

# Netboot: uses the recorded boot MAC to build the URL.
mkdir -p "$WORK/net/efi" "$WORK/net/state" "$WORK/net/newroot/home/tfuser"
echo "de:ad:be:ef:00:01" >"$WORK/net/state/boot-mac"
TF_TEST_CURL_MODE=ok
if restore_home "$WORK/net/newroot" "$WORK/net/efi" "$WORK/net/state" \
        "http://boot.example.org/tl/ramroot.sqsh" &&
   [[ -f "$WORK/net/newroot/home/tfuser/.thinfloe-environment" ]]; then
    ok "restore_home fetches from the boot server on netboot"
else
    bad "restore_home did not fetch from the boot server"
fi
if [[ "$(cat "$WORK/net/state/home-restore" 2>/dev/null)" == "ok" ]]; then
    ok "restore_home records 'ok' after a successful netboot restore"
else
    bad "restore_home did not record 'ok' after a successful netboot restore (got: $(cat "$WORK/net/state/home-restore" 2>/dev/null))"
fi

# Netboot, server 404s: the ordinary first-netboot case for a machine the
# server has never seen, not a fault - "absent", and saving at logout is
# correct.
mkdir -p "$WORK/net404/efi" "$WORK/net404/state" "$WORK/net404/newroot/home/tfuser"
echo "de:ad:be:ef:00:02" >"$WORK/net404/state/boot-mac"
TF_TEST_CURL_MODE=notfound
if restore_home "$WORK/net404/newroot" "$WORK/net404/efi" "$WORK/net404/state" \
        "http://boot.example.org/tl/ramroot.sqsh"; then
    ok "restore_home returns 0 on a netboot 404"
else
    bad "restore_home returned non-zero on a netboot 404"
fi
if [[ "$(cat "$WORK/net404/state/home-restore" 2>/dev/null)" == "absent" ]]; then
    ok "restore_home records 'absent' for a netboot 404"
else
    bad "restore_home did not record 'absent' for a netboot 404 (got: $(cat "$WORK/net404/state/home-restore" 2>/dev/null))"
fi

# Netboot, server times out: something was presumably there and it could not
# be fetched - "failed", so thinfloe-save-home must not overwrite it.
mkdir -p "$WORK/nettimeout/efi" "$WORK/nettimeout/state" "$WORK/nettimeout/newroot/home/tfuser"
echo "de:ad:be:ef:00:03" >"$WORK/nettimeout/state/boot-mac"
TF_TEST_CURL_MODE=timeout
if restore_home "$WORK/nettimeout/newroot" "$WORK/nettimeout/efi" \
        "$WORK/nettimeout/state" "http://boot.example.org/tl/ramroot.sqsh"; then
    ok "restore_home returns 0 on a netboot timeout"
else
    bad "restore_home returned non-zero on a netboot timeout"
fi
if [[ "$(cat "$WORK/nettimeout/state/home-restore" 2>/dev/null)" == "failed" ]]; then
    ok "restore_home records 'failed' for a netboot timeout"
else
    bad "restore_home did not record 'failed' for a netboot timeout (got: $(cat "$WORK/nettimeout/state/home-restore" 2>/dev/null))"
fi
TF_TEST_CURL_MODE=ok

# Netboot with no recorded MAC: skip, do not guess. Guessing is exactly the
# failure this design removed - a wrong key means the home is posted where
# it will never be found again. No boot MAC is a fault in the boot itself,
# not a normal "nothing to restore", so the marker is "failed".
mkdir -p "$WORK/nomac/efi" "$WORK/nomac/state" "$WORK/nomac/newroot/home/tfuser"
if restore_home "$WORK/nomac/newroot" "$WORK/nomac/efi" "$WORK/nomac/state" \
        "http://boot.example.org/tl/ramroot.sqsh"; then
    ok "restore_home returns 0 when no boot MAC was recorded"
else
    bad "restore_home returned non-zero with no boot MAC"
fi
if [[ "$(cat "$WORK/nomac/state/home-restore" 2>/dev/null)" == "failed" ]]; then
    ok "restore_home records 'failed' when no boot MAC was recorded"
else
    bad "restore_home did not record 'failed' with no boot MAC (got: $(cat "$WORK/nomac/state/home-restore" 2>/dev/null))"
fi

# The base the URL was built from must be recorded, so thinfloe-save-home posts
# to the same place instead of re-deriving it with a greedy sed over the whole
# /proc/cmdline. That sed backtracks to the last slash ANYWHERE in the command
# line, so a later parameter containing "/" (root=/dev/sda1, init=/sbin/init)
# silently produces a different base and orphans the client's home.
if [[ "$(cat "$WORK/net/state/boot-home-base" 2>/dev/null)" == "http://boot.example.org/tl" ]]; then
    ok "restore_home records boot-home-base for the save side to reuse"
else
    bad "restore_home did not record boot-home-base (got: $(cat "$WORK/net/state/boot-home-base" 2>/dev/null))"
fi

# USB boot never builds a URL, so there is nothing to record and its absence
# must not be treated as a fault.
if [[ ! -e "$WORK/usb/state/boot-home-base" ]]; then
    ok "no boot-home-base recorded on USB boot"
else
    bad "boot-home-base was recorded on USB boot, where it has no meaning"
fi

# Every failure mode must still return 0: restore_home is called from
# setup-overlay.sh, where a non-zero return would abort the boot.
mkdir -p "$WORK/fail/efi" "$WORK/fail/state" "$WORK/fail/newroot/home/tfuser"
TF_TEST_CURL_MODE=timeout
if restore_home "$WORK/fail/newroot" "$WORK/fail/efi" "$WORK/fail/state" \
        "tl/ramroot.sqsh"; then
    ok "restore_home returns 0 when the USB archive is absent"
else
    bad "restore_home returned non-zero on a missing USB archive"
fi
if [[ "$(cat "$WORK/fail/state/home-restore" 2>/dev/null)" == "absent" ]]; then
    ok "restore_home records 'absent' when the USB archive is absent"
else
    bad "restore_home did not record 'absent' for a missing USB archive (got: $(cat "$WORK/fail/state/home-restore" 2>/dev/null))"
fi
TF_TEST_CURL_MODE=ok

if [[ ! -s "$WORK/deaths" ]]; then
    ok "restore_home never calls die()"
else
    bad "restore_home called die(): $(cat "$WORK/deaths")"
fi

# --- install_local_network ---
WGUNIT=/usr/lib/systemd/system/wg-quick@.service
# The cases below use the 4.x paths (~/wifi.yaml ...), so the state says legacy.
LEG="$WORK/state-legacy"; mkdir -p "$LEG"; echo legacy >"$LEG/home-layout"

mkhome() {  # mkhome <name>: fake newroot with a home, prints its path
    mkdir -p "$WORK/$1/home/tfuser"
    echo "$WORK/$1"
}

nr=$(mkhome net-both)
echo "network: {version: 2}" >"$nr/home/tfuser/wifi.yaml"
echo "[Interface]" >"$nr/home/tfuser/wg0.conf"
install_local_network "$nr" "" "$LEG"; rc=$?
[[ $rc -eq 0 ]] && ok "install_local_network returns 0 with both files"     || bad "install_local_network returned $rc with both files"
if cmp -s "$nr/home/tfuser/wifi.yaml" "$nr/etc/netplan/wifi.yaml" \
        && [[ "$(stat -c%a "$nr/etc/netplan/wifi.yaml")" == 600 ]]; then
    ok "wifi.yaml copied to etc/netplan, mode 600"
else
    bad "wifi.yaml not copied intact with mode 600"
fi
[[ "$(stat -c%a "$nr/etc/wireguard" 2>/dev/null)" == 700 ]] \
    && ok "etc/wireguard is mode 700" || bad "etc/wireguard is not mode 700"
if cmp -s "$nr/home/tfuser/wg0.conf" "$nr/etc/wireguard/wg0.conf" \
        && [[ "$(stat -c%a "$nr/etc/wireguard/wg0.conf")" == 600 ]]; then
    ok "wg0.conf copied to etc/wireguard, mode 600"
else
    bad "wg0.conf not copied intact with mode 600"
fi
wl="$nr/etc/systemd/system/multi-user.target.wants/wg-quick@wg0.service"
if [[ -L "$wl" && "$(readlink "$wl")" == "$WGUNIT" ]]; then
    ok "wg-quick@wg0 wants symlink points at the template unit"
else
    bad "wg-quick@wg0 wants symlink missing or wrong"
fi

nr=$(mkhome net-none)
install_local_network "$nr" "" "$LEG"; rc=$?
if [[ $rc -eq 0 && ! -e "$nr/etc/netplan/wifi.yaml" && ! -e "$nr/etc/wireguard" \
        && ! -L "$nr/etc/systemd/system/multi-user.target.wants/wg-quick@wg0.service" ]]; then
    ok "no files: returns 0 and creates nothing"
else
    bad "no files: rc=$rc or something was created"
fi

nr=$(mkhome net-wg)
echo "[Interface]" >"$nr/home/tfuser/wg0.conf"
install_local_network "$nr" "" "$LEG"; rc=$?
if [[ $rc -eq 0 && ! -e "$nr/etc/netplan/wifi.yaml" \
        && -f "$nr/etc/wireguard/wg0.conf" \
        && -L "$nr/etc/systemd/system/multi-user.target.wants/wg-quick@wg0.service" ]]; then
    ok "wg0.conf alone installs the WireGuard half only"
else
    bad "wg0.conf alone: rc=$rc, wrong result"
fi

nr=$(mkhome net-template)
cp "$REPO/test/fixtures/legacy-wifi.yaml" "$nr/home/tfuser/wifi.yaml"
install_local_network "$nr" "" "$LEG"; rc=$?
if [[ $rc -eq 0 && ! -e "$nr/etc/netplan/wifi.yaml" ]]; then
    ok "unedited wifi.yaml template is not installed, returns 0"
else
    bad "template wifi.yaml was installed or rc=$rc"
fi

nr=$(mkhome net-symlink)
echo secret >"$WORK/target.yaml"
ln -s "$WORK/target.yaml" "$nr/home/tfuser/wifi.yaml"
install_local_network "$nr" "" "$LEG"; rc=$?
if [[ $rc -eq 0 && ! -e "$nr/etc/netplan/wifi.yaml" ]]; then
    ok "symlinked wifi.yaml is rejected, returns 0"
else
    bad "symlinked wifi.yaml was installed or rc=$rc"
fi

# --- install_local_network: ethernet.yaml ---

mkship() {  # mkship <newroot>: the DHCP default the image ships
    mkdir -p "$1/etc/netplan"
    echo "shipped: dhcp" >"$1/etc/netplan/ethernet.yaml"
}

nr=$(mkhome net-eth); mkship "$nr"
echo "network: {ethernets: {eth0: {dhcp4: false}}}" >"$nr/home/tfuser/ethernet.yaml"
install_local_network "$nr" "tl/ramroot.sqsh" "$LEG"; rc=$?
if [[ $rc -eq 0 ]] && cmp -s "$nr/home/tfuser/ethernet.yaml" "$nr/etc/netplan/ethernet.yaml" \
        && [[ "$(stat -c%a "$nr/etc/netplan/ethernet.yaml")" == 600 ]]; then
    ok "ethernet.yaml installed with mode 600"
else
    bad "ethernet.yaml not installed intact with mode 600 (rc=$rc)"
fi

nr=$(mkhome net-eth-link); mkship "$nr"
echo secret >"$WORK/eth-target.yaml"
ln -s "$WORK/eth-target.yaml" "$nr/home/tfuser/ethernet.yaml"
install_local_network "$nr" "tl/ramroot.sqsh" "$LEG"; rc=$?
if [[ $rc -eq 0 && "$(cat "$nr/etc/netplan/ethernet.yaml")" == "shipped: dhcp" ]]; then
    ok "ethernet.yaml symlink refused (shipped file unchanged)"
else
    bad "symlinked ethernet.yaml was installed or rc=$rc"
fi

nr=$(mkhome net-eth-none); mkship "$nr"
install_local_network "$nr" "tl/ramroot.sqsh" "$LEG"; rc=$?
if [[ $rc -eq 0 && "$(cat "$nr/etc/netplan/ethernet.yaml")" == "shipped: dhcp" ]]; then
    ok "no ethernet.yaml leaves the shipped file"
else
    bad "no ethernet.yaml: rc=$rc, shipped file changed"
fi

nr=$(mkhome net-eth-netboot); mkship "$nr"
echo "network: {version: 2}" >"$nr/home/tfuser/wifi.yaml"
echo "custom: static" >"$nr/home/tfuser/ethernet.yaml"
install_local_network "$nr" "https://boot.example/ramroot.sqsh" "$LEG"; rc=$?
if [[ $rc -eq 0 && "$(cat "$nr/etc/netplan/ethernet.yaml")" == "shipped: dhcp" \
        && -f "$nr/etc/netplan/wifi.yaml" ]]; then
    ok "netboot skips ethernet.yaml but installs wifi.yaml"
else
    bad "netboot: rc=$rc, ethernet.yaml installed or wifi.yaml missing"
fi

# A regular file where the directory should be makes the copy fail.
nr=$(mkhome net-eth-fail)
mkdir -p "$nr/etc"
echo "not a dir" >"$nr/etc/netplan"
echo "custom: static" >"$nr/home/tfuser/ethernet.yaml"
echo "[Interface]" >"$nr/home/tfuser/wg0.conf"
install_local_network "$nr" "tl/ramroot.sqsh" "$LEG" 2>/dev/null; rc=$?
if [[ $rc -eq 0 && -f "$nr/etc/wireguard/wg0.conf" ]]; then
    ok "a failing ethernet copy still installs wg0"
else
    bad "failing ethernet copy: rc=$rc, wg0 not installed"
fi

# --- tf_write_hostname ---

nr="$WORK/host-ok"; mkdir -p "$nr/etc"
tf_write_hostname "$nr" "abcdef0123456789abcdef0123456789"; rc=$?
if [[ $rc -eq 0 && "$(cat "$nr/etc/hostname")" == "thinfloe-abcdef" ]]; then
    ok "tf_write_hostname writes thinfloe-<first 6 of machine-id>"
else
    bad "tf_write_hostname: rc=$rc content=$(cat "$nr/etc/hostname" 2>&1)"
fi

for short in "" "abc12"; do
    nr="$WORK/host-short-${short:-empty}"; mkdir -p "$nr/etc"
    : >"$WORK/warnings"
    tf_write_hostname "$nr" "$short"; rc=$?
    if [[ $rc -eq 0 && ! -e "$nr/etc/hostname" && -s "$WORK/warnings" ]]; then
        ok "machine-id '${short}': no hostname written, warned, returns 0"
    else
        bad "machine-id '${short}': rc=$rc file=$(ls "$nr/etc") warnings=$(cat "$WORK/warnings")"
    fi
done

nr="$WORK/host-noetc"; mkdir -p "$nr"
: >"$WORK/warnings"
tf_write_hostname "$nr" "abcdef0123456789"; rc=$?
if [[ $rc -eq 0 && -s "$WORK/warnings" ]]; then
    ok "unwritable /etc: warns and returns 0"
else
    bad "unwritable /etc: rc=$rc warnings=$(cat "$WORK/warnings")"
fi

# --- tf_write_hostname: the Plymouth boot screen ---
#
# The name is also shown on the boot screen, through the daemon that runs in
# the initramfs. A stub plymouth records its arguments.

mkdir -p "$WORK/plybin" "$WORK/noply"
cat >"$WORK/plybin/plymouth" <<'STUB'
#!/bin/sh
echo "$*" >>"$PLY_LOG"
case "$1" in --ping) exit "${PLY_PING_RC:-0}" ;; esac
exit "${PLY_RC:-0}"
STUB
chmod +x "$WORK/plybin/plymouth"
ln -s "$(command -v tr)" "$WORK/noply/tr"
export PLY_LOG="$WORK/ply.log"

nr="$WORK/host-ply"; mkdir -p "$nr/etc"; : >"$PLY_LOG"
PATH="$WORK/plybin:$PATH" tf_write_hostname "$nr" "abcdef0123456789abcdef0123456789"; rc=$?
if [[ $rc -eq 0 && "$(cat "$PLY_LOG")" == $'--ping\ndisplay-message --text=thinfloe-abcdef' ]]; then
    ok "tf_write_hostname shows the name on the boot screen when the daemon answers"
else
    bad "boot screen message: rc=$rc log=$(cat "$PLY_LOG")"
fi

nr="$WORK/host-ply-down"; mkdir -p "$nr/etc"; : >"$PLY_LOG"
PLY_PING_RC=1 PATH="$WORK/plybin:$PATH" tf_write_hostname "$nr" "abcdef0123456789abcdef0123456789"; rc=$?
if [[ $rc -eq 0 && "$(cat "$PLY_LOG")" == "--ping" && -f "$nr/etc/hostname" ]]; then
    ok "no daemon (plymouth --ping fails): no message, hostname still written"
else
    bad "plymouth down: rc=$rc log=$(cat "$PLY_LOG")"
fi

nr="$WORK/host-ply-fail"; mkdir -p "$nr/etc"; : >"$PLY_LOG"
PLY_RC=1 PATH="$WORK/plybin:$PATH" tf_write_hostname "$nr" "abcdef0123456789abcdef0123456789"; rc=$?
if [[ $rc -eq 0 && -f "$nr/etc/hostname" ]]; then
    ok "a failing display-message does not fail tf_write_hostname"
else
    bad "failing display-message: rc=$rc"
fi

nr="$WORK/host-ply-none"; mkdir -p "$nr/etc"
PATH="$WORK/noply" tf_write_hostname "$nr" "abcdef0123456789abcdef0123456789"; rc=$?
if [[ $rc -eq 0 && "$(cat "$nr/etc/hostname")" == "thinfloe-abcdef" ]]; then
    ok "no plymouth binary: hostname written, returns 0"
else
    bad "no plymouth binary: rc=$rc"
fi

# --- tf_write_hostname: boot MAC ---

mkstate() { mkdir -p "$WORK/$1/etc" "$WORK/$1/state"; echo "$WORK/$1"; }
# --- tf_status: the step line on the boot screen ---
#
# Boot steps reach the theme as "plymouth update --status=tf:<text>", only
# when the daemon answers, and never fail the hook.

: >"$PLY_LOG"
PATH="$WORK/plybin:$PATH" tf_status "Restoring the home directory"; rc=$?
if [[ $rc -eq 0 && "$(cat "$PLY_LOG")" == $'--ping\nupdate --status=tf:Restoring the home directory' ]]; then
    ok "tf_status sends the step to the boot screen when the daemon answers"
else
    bad "tf_status: rc=$rc log=$(cat "$PLY_LOG")"
fi

: >"$PLY_LOG"
PLY_PING_RC=1 PATH="$WORK/plybin:$PATH" tf_status "Loading the system"; rc=$?
if [[ $rc -eq 0 && "$(cat "$PLY_LOG")" == "--ping" ]]; then
    ok "tf_status with no daemon: no update, returns 0"
else
    bad "tf_status, daemon down: rc=$rc log=$(cat "$PLY_LOG")"
fi

: >"$PLY_LOG"
PLY_RC=1 PATH="$WORK/plybin:$PATH" tf_status "Loading the system" >"$WORK/tfs-out" 2>&1; rc=$?
if [[ $rc -eq 0 && ! -s "$WORK/tfs-out" ]]; then
    ok "a failing plymouth update does not fail tf_status and prints nothing"
else
    bad "tf_status, failing update: rc=$rc out=$(cat "$WORK/tfs-out")"
fi

PATH="$WORK/noply" tf_status "Loading the system"; rc=$?
if [[ $rc -eq 0 ]]; then
    ok "tf_status with no plymouth binary returns 0"
else
    bad "tf_status, no plymouth: rc=$rc"
fi

MID=0123456789abcdef0123456789abcdef

nr=$(mkstate mac-ok); echo "52:54:00:AB:CD:EF" >"$nr/state/boot-mac"
tf_write_hostname "$nr" "$MID" "$nr/state"; rc=$?
if [[ $rc -eq 0 && "$(cat "$nr/etc/hostname")" == "thinfloe-abcdef" ]]; then
    ok "boot MAC 52:54:00:AB:CD:EF -> thinfloe-abcdef (last six, lowercase, not the OUI)"
else
    bad "boot MAC hostname: rc=$rc content=$(cat "$nr/etc/hostname" 2>&1)"
fi

nr=$(mkstate mac-none)
tf_write_hostname "$nr" "$MID" "$nr/state"; rc=$?
if [[ $rc -eq 0 && "$(cat "$nr/etc/hostname")" == "thinfloe-012345" ]]; then
    ok "no boot-mac (USB boot) -> machine-id name"
else
    bad "no boot-mac: rc=$rc content=$(cat "$nr/etc/hostname" 2>&1)"
fi

nr=$(mkstate mac-bad); echo "zz" >"$nr/state/boot-mac"; : >"$WORK/warnings"
tf_write_hostname "$nr" "$MID" "$nr/state"; rc=$?
if [[ $rc -eq 0 && "$(cat "$nr/etc/hostname")" == "thinfloe-012345" && -s "$WORK/warnings" ]]; then
    ok "malformed MAC -> warns, falls back to machine-id"
else
    bad "malformed MAC: rc=$rc content=$(cat "$nr/etc/hostname" 2>&1) warnings=$(cat "$WORK/warnings")"
fi

nr=$(mkstate mac-nonhex); echo "52:54:00:ab:cd:gh" >"$nr/state/boot-mac"; : >"$WORK/warnings"
tf_write_hostname "$nr" "$MID" "$nr/state"
if [[ "$(cat "$nr/etc/hostname")" == "thinfloe-012345" && -s "$WORK/warnings" ]]; then
    ok "non-hex MAC digits -> warns, falls back to machine-id"
else
    bad "non-hex MAC: content=$(cat "$nr/etc/hostname" 2>&1)"
fi

nr=$(mkstate mac-both); echo "aa:bb:cc:11:22:33" >"$nr/state/boot-mac"
tf_write_hostname "$nr" "$MID" "$nr/state"
if [[ "$(cat "$nr/etc/hostname")" == "thinfloe-112233" ]]; then
    ok "MAC wins over machine-id when both are present"
else
    bad "MAC vs machine-id: content=$(cat "$nr/etc/hostname" 2>&1)"
fi

nr=$(mkstate mac-neither); echo "zz" >"$nr/state/boot-mac"; : >"$WORK/warnings"
tf_write_hostname "$nr" "" "$nr/state"; rc=$?
if [[ $rc -eq 0 && ! -e "$nr/etc/hostname" && -s "$WORK/warnings" ]]; then
    ok "neither MAC nor machine-id usable -> no hostname, warned, returns 0"
else
    bad "neither usable: rc=$rc file=$(ls "$nr/etc")"
fi

# --- install_local_time ---------------------------------------------------

# mktime <name> <generated/time text>: a new root with a zoneinfo tree, the
# Ubuntu pools file and the home file; prints its path.
mktime() {
    local r="$WORK/time-$1"
    mkdir -p "$r/usr/share/zoneinfo/Europe" "$r/etc/chrony/sources.d" \
        "$r/home/tfuser/.config/thinfloe/generated"
    printf 'TZif2' >"$r/usr/share/zoneinfo/Europe/Zurich"
    printf 'TZif2' >"$r/usr/share/zoneinfo/UTC"
    printf 'TZif2' >"$r/usr/share/zoneinfo/Europe/Gone"
    printf '# c\nCH\t+4723+00832\tEurope/Zurich\n' >"$r/usr/share/zoneinfo/zone.tab"
    ln -sfn ../usr/share/zoneinfo/UTC "$r/etc/localtime"
    echo "pool 1.ntp.ubuntu.com" >"$r/etc/chrony/sources.d/ubuntu-ntp-pools.sources"
    [[ -n "$2" ]] && printf '%b' "$2" >"$r/home/tfuser/.config/thinfloe/generated/time"
    echo "$r"
}
TH="# Generated by the ThinFloe menu. Edits here are lost.\n"
POOLS=etc/chrony/sources.d/ubuntu-ntp-pools.sources

r=$(mktime zone "${TH}zone=Europe/Zurich\n")
install_local_time "$r"; rc=$?
if [[ $rc -eq 0 && "$(readlink "$r/etc/localtime")" == "../usr/share/zoneinfo/Europe/Zurich" \
        && "$(cat "$r/etc/thinfloe/time")" == "zone=Europe/Zurich" && -f "$r/$POOLS" \
        && ! -e "$r/etc/chrony/sources.d/thinfloe.sources" ]]; then
    ok "install_local_time: zone_link_written"
else
    bad "install_local_time: zone: rc=$rc link=$(readlink "$r/etc/localtime")"
fi

r=$(mktime utc "zone=UTC\n")
install_local_time "$r"
[[ "$(readlink "$r/etc/localtime")" == "../usr/share/zoneinfo/UTC" && -f "$r/etc/thinfloe/time" ]] \
    && ok "install_local_time: UTC is a zone" || bad "install_local_time: UTC not installed"

r=$(mktime ntp "${TH}ntp=ntp.example.ch\nntp=10.0.0.1\n")
install_local_time "$r"
if [[ "$(cat "$r/etc/chrony/sources.d/thinfloe.sources")" == $'server ntp.example.ch iburst\nserver 10.0.0.1 iburst' \
        && -f "$r/$POOLS.thinfloe-off" && ! -e "$r/$POOLS" \
        && "$(readlink "$r/etc/localtime")" == "../usr/share/zoneinfo/UTC" ]]; then
    ok "install_local_time: servers_and_rename"
else
    bad "install_local_time: servers: $(ls "$r/etc/chrony/sources.d")"
fi

for z in Europe/Nowhere Europe/Gone ../../etc/passwd /etc/passwd; do
    r=$(mktime unknown "zone=$z\nntp=10.0.0.1\n")
    install_local_time "$r"; rc=$?
    if [[ $rc -eq 0 && "$(readlink "$r/etc/localtime")" == "../usr/share/zoneinfo/UTC" \
            && "$(cat "$r/etc/thinfloe/time")" == "ntp=10.0.0.1" ]]; then
        ok "install_local_time: unknown_zone_is_skipped ($z)"
    else
        bad "install_local_time: zone '$z' not skipped: link=$(readlink "$r/etc/localtime")"
    fi
done

r=$(mktime badntp 'ntp=a;b\nntp=-x\nntp=x y\nfoo=bar\nntp=10.0.0.9\n')
install_local_time "$r"
[[ "$(cat "$r/etc/chrony/sources.d/thinfloe.sources")" == "server 10.0.0.9 iburst" ]] \
    && ok "install_local_time: bad_server_line_skipped" \
    || bad "install_local_time: bad lines reached chrony: $(cat "$r/etc/chrony/sources.d/thinfloe.sources")"

r=$(mktime nine "$(for i in 1 2 3 4 5 6 7 8 9; do printf 'ntp=10.0.0.%s\\n' $i; done)")
install_local_time "$r"
[[ $(grep -c '^server' "$r/etc/chrony/sources.d/thinfloe.sources") -eq 8 ]] \
    && ok "install_local_time: at most 8 servers" || bad "install_local_time: more than 8 servers"

r=$(mktime link "")
printf 'zone=Europe/Zurich\n' >"$WORK/time-outside"
ln -s "$WORK/time-outside" "$r/home/tfuser/.config/thinfloe/generated/time"
install_local_time "$r"; rc=$?
[[ $rc -eq 0 && ! -e "$r/etc/thinfloe/time" && "$(readlink "$r/etc/localtime")" == "../usr/share/zoneinfo/UTC" ]] \
    && ok "install_local_time: symlinked_file_refused" || bad "install_local_time: followed a link"

r=$(mktime linkdir "")
mkdir -p "$WORK/time-elsewhere"; printf 'zone=Europe/Zurich\n' >"$WORK/time-elsewhere/time"
rmdir "$r/home/tfuser/.config/thinfloe/generated"
ln -s "$WORK/time-elsewhere" "$r/home/tfuser/.config/thinfloe/generated"
install_local_time "$r"
[[ ! -e "$r/etc/thinfloe/time" ]] && ok "install_local_time: symlinked generated dir refused" \
    || bad "install_local_time: followed a linked generated dir"

r=$(mktime none "")
install_local_time "$r"; rc=$?
[[ $rc -eq 0 && ! -e "$r/etc/thinfloe" && -f "$r/$POOLS" && "$(readlink "$r/etc/localtime")" == "../usr/share/zoneinfo/UTC" ]] \
    && ok "install_local_time: no_file_changes_nothing" || bad "install_local_time: no file changed something"

# --- only the initramfs's command set -----------------------------------
#
# The dev host has cut, basename, head and install; the initramfs does not.
# tf_write_hostname used `cut` and passed every test here while writing
# the hostname "thinfloe-" at boot. So run the initramfs helpers with a PATH
# holding only what module-setup.sh installs (parsed, not hard-coded) plus
# the dracut base tools the helpers rely on. A call to anything else fails.

MS="$REPO/overlay/usr/lib/dracut/modules.d/90thinfloe/module-setup.sh"
BIN="$WORK/initramfs-bin"; mkdir -p "$BIN"
installed=$(grep -E '^[[:space:]]*inst_multiple' "$MS" | sed 's/#.*//' \
    | tr ' ' '\n' | grep -vE '^(inst_multiple|-o|)$|^/' || true)
for tool in $installed cat rm mv sleep; do
    src=$(command -v "$tool" 2>/dev/null) && [[ "$src" == /* ]] && \
        ln -sf "$src" "$BIN/$tool"
done

if [[ -x "$BIN/tr" && -x "$BIN/mkdir" ]] \
   && ! PATH="$BIN" command -v cut >/dev/null 2>&1 \
   && ! PATH="$BIN" command -v basename >/dev/null 2>&1; then
    ok "initramfs PATH sandbox holds module-setup.sh's tools, and no cut/basename"
else
    bad "initramfs PATH sandbox is wrong (is cut/basename listed in inst_multiple?)"
fi

nr=$(mkstate sb-mac); echo "52:54:00:AB:CD:EF" >"$nr/state/boot-mac"
nr2=$(mkstate sb-id)
mkdir -p "$WORK/sb-net/home/tfuser"; echo "x: 1" >"$WORK/sb-net/home/tfuser/wifi.yaml"
echo "52:54:00:ab:cd:ef" >"$WORK/sb-addr"
SBT=$(mktime sandbox "zone=Europe/Zurich\nntp=10.0.0.1\n")
: >"$WORK/warnings"
(
    PATH="$BIN"
    tf_write_hostname "$nr" "$MID" "$nr/state"
    tf_write_hostname "$nr2" "$MID" "$nr2/state"
    tf_record_boot_mac "$WORK/sb-addr" "$WORK/sb-state"
    install_local_network "$WORK/sb-net" "" "$LEG"
    install_local_time "$SBT"
    tf_status "Loading the system"
) 2>"$WORK/sb-stderr"
if [[ "$(cat "$nr/etc/hostname")" == "thinfloe-abcdef" \
   && "$(cat "$nr2/etc/hostname")" == "thinfloe-012345" \
   && "$(cat "$WORK/sb-state/boot-mac" 2>&1)" == "52:54:00:ab:cd:ef" \
   && -f "$WORK/sb-net/etc/netplan/wifi.yaml" \
   && "$(readlink "$SBT/etc/localtime")" == "../usr/share/zoneinfo/Europe/Zurich" \
   && -f "$SBT/etc/chrony/sources.d/thinfloe.sources" \
   && ! -s "$WORK/sb-stderr" && ! -s "$WORK/warnings" ]]; then
    ok "hostname, boot-mac, local-network and local-time helpers work with only the initramfs's tools"
else
    bad "helpers failed under the initramfs PATH: hostnames=$(cat "$nr/etc/hostname" "$nr2/etc/hostname" 2>&1 | tr '\n' ' ') stderr=$(cat "$WORK/sb-stderr") warnings=$(cat "$WORK/warnings")"
fi

# --- home names: dbrrg -> thinfloe ---------------------------------------
#
# A stick in the field carries a home saved by 3.x with ~/.dbrrg-* names. The
# first ThinFloe boot that restores it renames them once, inside the
# initramfs restore, and writes ~/.thinfloe-home-version. After that the home
# is native and the old names mean nothing. The archive decides, never the
# disk: the default home already holds the marker, .thinfloe-environment and
# .thinfloe-sessionrc.

OLD_NAMES=".dbrrg-environment .dbrrg-sessionrc .dbrrg-password .dbrrg-ssh-host-keys .config/dbrrg"

# mkdefault <dir> [nomarker]: a fake newroot holding the 4.0 default home.
# With nomarker the default home lacks the marker, so a test can see whether
# the restore wrote one.
mkdefault() {
    mkdir -p "$1/newroot/home/tfuser" "$1/efi" "$1/state"
    echo default-env >"$1/newroot/home/tfuser/.thinfloe-environment"
    echo default-rc  >"$1/newroot/home/tfuser/.thinfloe-sessionrc"
    [[ "${2:-}" == nomarker ]] || echo 1 >"$1/newroot/home/tfuser/.thinfloe-home-version"
}

# mk3x <srcdir>: the content of a 3.x home archive.
mk3x() {
    mkdir -p "$1/.dbrrg-ssh-host-keys" "$1/.config/dbrrg/menu"
    echo "XKB_DEFAULT_LAYOUT=ch" >"$1/.dbrrg-environment"
    echo "user-rc"   >"$1/.dbrrg-sessionrc"
    echo "pw-hash"   >"$1/.dbrrg-password"
    echo "hostkey"   >"$1/.dbrrg-ssh-host-keys/ssh_host_ed25519_key"
    echo "[Desktop Entry]" >"$1/.config/dbrrg/menu/x.desktop"
}

# no_old_names <home>: true when none of the 3.x names is left, not even as
# a symlink.
no_old_names() {
    local n
    for n in $OLD_NAMES; do
        [[ -e "$1/$n" || -L "$1/$n" ]] && return 1
    done
    return 0
}

# check_3x_result <label> <home> <state>
check_3x_result() {
    local label="$1" h="$2" st="$3" n problems=""
    [[ "$(cat "$h/.thinfloe-environment" 2>/dev/null)" == "XKB_DEFAULT_LAYOUT=ch" ]] || problems+=" env-content"
    [[ "$(cat "$h/.thinfloe-sessionrc" 2>/dev/null)" == "user-rc" ]] || problems+=" rc-content"
    [[ "$(cat "$h/.thinfloe-password" 2>/dev/null)" == "pw-hash" ]] || problems+=" pw-content"
    [[ -f "$h/.thinfloe-ssh-host-keys/ssh_host_ed25519_key" ]] || problems+=" hostkey"
    [[ -f "$h/.config/thinfloe/menu/x.desktop" ]] || problems+=" menu"
    no_old_names "$h" || problems+=" old-names-left"
    for n in $OLD_NAMES; do
        grep -qxF "$n" "$st/home-renamed" 2>/dev/null || problems+=" renamed:$n"
    done
    [[ "$(cat "$h/.thinfloe-home-version" 2>/dev/null)" == "1" ]] || problems+=" marker"
    [[ "$(cat "$st/home-restore" 2>/dev/null)" == "ok" ]] || problems+=" state"
    if [[ -z "$problems" ]]; then ok "$label"; else bad "$label:$problems"; fi
}

if [[ "$(cat "$REPO/overlay/home/tfuser/.config/thinfloe/home-version" 2>/dev/null)" == "2" ]]; then
    ok "the image's default home carries ~/.config/thinfloe/home-version 2"
else
    bad "overlay/home/tfuser/.config/thinfloe/home-version missing or not 2"
fi
[[ ! -e "$REPO/overlay/home/tfuser/.thinfloe-home-version" ]] \
    && ok "the image's default home carries no legacy marker" \
    || bad "overlay/home/tfuser/.thinfloe-home-version must not ship"

# The default home ships the marker, so after extraction it is on disk
# whatever the archive held. The 3.x archive does not list it: migrated.
d="$WORK/hn-usb"; mkdefault "$d"; mkdir -p "$d/src"; mk3x "$d/src"
tar -C "$d/src" -czf "$d/efi/home.tar.gz" .
tf_log() { echo "$@" >>"$WORK/tflog"; }
: >"$WORK/tflog"
restore_home "$d/newroot" "$d/efi" "$d/state" "tl/ramroot.sqsh"
tf_log() { :; }
check_3x_result "3.x archive over a default home that ships the marker: migrated" \
    "$d/newroot/home/tfuser" "$d/state"
if grep -qxF "thinfloe: renamed ~/.dbrrg-environment to ~/.thinfloe-environment" "$WORK/tflog" \
   && grep -qxF "thinfloe: renamed ~/.config/dbrrg to ~/.config/thinfloe" "$WORK/tflog"; then
    ok "the rename is logged as 'thinfloe: renamed ~/old to ~/new'"
else
    bad "rename log lines missing: $(cat "$WORK/tflog")"
fi

# The same 3.x archive over a default home without the marker: the restore
# writes it.
d="$WORK/hn-usb-nomarker"; mkdefault "$d" nomarker; mkdir -p "$d/src"; mk3x "$d/src"
tar -C "$d/src" -czf "$d/efi/home.tar.gz" .
restore_home "$d/newroot" "$d/efi" "$d/state" "tl/ramroot.sqsh"
check_3x_result "3.x archive: the restore writes the marker" \
    "$d/newroot/home/tfuser" "$d/state"

# The account is tfuser; a 3.x archive (made as tluser, same uid 1001) lands
# in /home/tfuser of the new root.
d="$WORK/hn-tfuser"; mkdir -p "$d/src" "$d/efi" "$d/state" "$d/newroot/home/tfuser"
mk3x "$d/src"
tar -C "$d/src" -czf "$d/efi/home.tar.gz" .
restore_home "$d/newroot" "$d/efi" "$d/state" "tl/ramroot.sqsh"
if [[ "$(cat "$d/newroot/home/tfuser/.thinfloe-environment" 2>/dev/null)" == "XKB_DEFAULT_LAYOUT=ch" \
      && ! -e "$d/newroot/home/tluser" ]]; then
    ok "a 3.x archive restores into /home/tfuser"
else
    bad "a 3.x archive restores into /home/tfuser: $(ls "$d/newroot/home" 2>&1 | tr '\n' ' ')"
fi

# A native archive (it lists the marker) with real .dbrrg-* entries beside
# the new names: a 3.x fallback save put them there. Nothing is renamed or
# removed; the old entries stay exactly as extracted.
d="$WORK/hn-native"; mkdefault "$d"; mkdir -p "$d/src/.dbrrg-ssh-host-keys"
echo 1 >"$d/src/.thinfloe-home-version"
echo mine >"$d/src/.thinfloe-environment"
echo pw-4x >"$d/src/.thinfloe-password"
echo written-by-3x >"$d/src/.dbrrg-environment"
echo pw-3x >"$d/src/.dbrrg-password"
echo k3 >"$d/src/.dbrrg-ssh-host-keys/ssh_host_ed25519_key"
ln -s .thinfloe-sessionrc "$d/src/.dbrrg-sessionrc"
tar -C "$d/src" -czf "$d/efi/home.tar.gz" .
tf_log() { echo "$@" >>"$WORK/tflog"; }
: >"$WORK/tflog"; : >"$WORK/warnings"
restore_home "$d/newroot" "$d/efi" "$d/state" "tl/ramroot.sqsh"
tf_log() { :; }
h="$d/newroot/home/tfuser"
if [[ "$(cat "$h/.thinfloe-environment")" == "mine" && "$(cat "$h/.thinfloe-password")" == "pw-4x" \
   && "$(cat "$h/.thinfloe-sessionrc")" == "default-rc" && ! -e "$h/.thinfloe-ssh-host-keys" \
   && -f "$h/.dbrrg-environment" && ! -L "$h/.dbrrg-environment" \
   && "$(cat "$h/.dbrrg-environment")" == "written-by-3x" \
   && "$(cat "$h/.dbrrg-password")" == "pw-3x" && ! -L "$h/.dbrrg-password" \
   && -d "$h/.dbrrg-ssh-host-keys" && ! -L "$h/.dbrrg-ssh-host-keys" \
   && "$(readlink "$h/.dbrrg-sessionrc")" == ".thinfloe-sessionrc" \
   && ! -e "$d/state/home-renamed" && "$(cat "$d/state/home-restore")" == "ok" \
   && ! -s "$WORK/warnings" ]] && ! grep -q "renamed\|replaces" "$WORK/tflog"; then
    ok "native archive: new files untouched, .dbrrg-* left as extracted, no home-renamed"
else
    bad "native archive: env=$(cat "$h/.thinfloe-environment") pw=$(cat "$h/.thinfloe-password") $(ls -la "$h" | tr '\n' ' ') renamed=$(cat "$d/state/home-renamed" 2>&1) log=$(cat "$WORK/tflog") warnings=$(cat "$WORK/warnings")"
fi

# An archive saved by a development build of 4.0: the new names, the old
# names as symlinks, no marker. The new files stay, the symlinks go, the
# marker is written, and nothing counts as renamed.
d="$WORK/hn-devbuild"; mkdefault "$d" nomarker
mkdir -p "$d/src/.thinfloe-ssh-host-keys" "$d/src/.config/thinfloe/menu"
echo mine >"$d/src/.thinfloe-environment"
echo pw >"$d/src/.thinfloe-password"
echo k4 >"$d/src/.thinfloe-ssh-host-keys/ssh_host_ed25519_key"
echo "[Desktop Entry]" >"$d/src/.config/thinfloe/menu/y.desktop"
ln -s .thinfloe-environment "$d/src/.dbrrg-environment"
ln -s .thinfloe-password "$d/src/.dbrrg-password"
ln -s .thinfloe-ssh-host-keys "$d/src/.dbrrg-ssh-host-keys"
ln -s thinfloe "$d/src/.config/dbrrg"
ln -s elsewhere "$d/src/.dbrrg-sessionrc"
tar -C "$d/src" -czf "$d/efi/home.tar.gz" .
: >"$WORK/warnings"
restore_home "$d/newroot" "$d/efi" "$d/state" "tl/ramroot.sqsh"
h="$d/newroot/home/tfuser"
if [[ "$(cat "$h/.thinfloe-environment")" == "mine" && "$(cat "$h/.thinfloe-password")" == "pw" \
   && "$(cat "$h/.thinfloe-sessionrc")" == "default-rc" \
   && "$(cat "$h/.thinfloe-ssh-host-keys/ssh_host_ed25519_key")" == "k4" \
   && -f "$h/.config/thinfloe/menu/y.desktop" \
   && "$(cat "$h/.thinfloe-home-version" 2>/dev/null)" == "1" \
   && ! -e "$d/state/home-renamed" && "$(cat "$d/state/home-restore")" == "ok" \
   && ! -s "$WORK/warnings" ]] && no_old_names "$h"; then
    ok "development-build archive: new files kept, old symlinks removed, marker written"
else
    bad "development-build archive: $(ls -la "$h" "$h/.config" 2>&1 | tr '\n' ' ') renamed=$(cat "$d/state/home-renamed" 2>&1) warnings=$(cat "$WORK/warnings")"
fi

# Both names real in an unmarked archive, which only a development build can
# have produced: the new file stays, and the real old one is left alone.
d="$WORK/hn-both"; mkdefault "$d"; mkdir -p "$d/src"
echo old >"$d/src/.dbrrg-sessionrc"; echo new >"$d/src/.thinfloe-sessionrc"
tar -C "$d/src" -czf "$d/efi/home.tar.gz" .
restore_home "$d/newroot" "$d/efi" "$d/state" "tl/ramroot.sqsh"
h="$d/newroot/home/tfuser"
if [[ "$(cat "$h/.thinfloe-sessionrc")" == "new" && "$(cat "$h/.dbrrg-sessionrc")" == "old" \
   && ! -L "$h/.dbrrg-sessionrc" && ! -e "$d/state/home-renamed" \
   && "$(cat "$h/.thinfloe-home-version")" == "1" && "$(cat "$d/state/home-restore")" == "ok" ]]; then
    ok "unmarked archive with both names real: the new one wins, the old one stays"
else
    bad "both names: new=$(cat "$h/.thinfloe-sessionrc") old=$(cat "$h/.dbrrg-sessionrc" 2>&1)"
fi

# Listing fails although extraction worked: tar lists every member and then
# exits non-zero, so the listing cannot be trusted to decide the rename. The
# restore counts as failed, the real old files stay, and no marker is written.
d="$WORK/hn-listfail"; mkdefault "$d" nomarker; mkdir -p "$d/src" "$d/fakebin"
mk3x "$d/src"; tar -C "$d/src" -czf "$d/efi/home.tar.gz" .
REALTAR=$(command -v tar)
cat >"$d/fakebin/tar" <<STUB
#!/bin/bash
# List mode prints the real listing, then fails.
case "\$1" in
    -t*) $REALTAR "\$@"; exit 2 ;;
esac
exec $REALTAR "\$@"
STUB
chmod +x "$d/fakebin/tar"
: >"$WORK/warnings"
( PATH="$d/fakebin:$PATH"; restore_home "$d/newroot" "$d/efi" "$d/state" "tl/ramroot.sqsh" )
h="$d/newroot/home/tfuser"
if [[ "$(cat "$d/state/home-restore")" == "failed" && ! -e "$d/state/home-renamed" \
   && -f "$h/.dbrrg-password" && ! -L "$h/.dbrrg-password" \
   && "$(cat "$h/.dbrrg-environment")" == "XKB_DEFAULT_LAYOUT=ch" \
   && ! -e "$h/.thinfloe-home-version" ]] \
   && grep -q "listing of .* failed, home names not migrated" "$WORK/warnings"; then
    ok "listing failure after extraction: restore failed, real old files kept, no marker"
else
    bad "listing failure: state=$(cat "$d/state/home-restore") ls=$(ls -la "$h" | tr '\n' ' ')"
fi

# Extraction fails: failed, and no marker.
d="$WORK/hn-xfail"; mkdefault "$d" nomarker; mkdir -p "$d/src" "$d/fakebin"
mk3x "$d/src"; tar -C "$d/src" -czf "$d/efi/home.tar.gz" .
cat >"$d/fakebin/tar" <<STUB
#!/bin/bash
case "\$1" in
    -x*) $REALTAR "\$@"; exit 2 ;;
esac
exec $REALTAR "\$@"
STUB
chmod +x "$d/fakebin/tar"
( PATH="$d/fakebin:$PATH"; restore_home "$d/newroot" "$d/efi" "$d/state" "tl/ramroot.sqsh" )
h="$d/newroot/home/tfuser"
if [[ "$(cat "$d/state/home-restore")" == "failed" && ! -e "$d/state/home-renamed" \
   && ! -e "$h/.thinfloe-home-version" ]]; then
    ok "extraction failure: restore failed, no marker, no home-renamed"
else
    bad "extraction failure: state=$(cat "$d/state/home-restore") ls=$(ls -la "$h" | tr '\n' ' ')"
fi

# A corrupt archive (empty listing): failed, no marker, no home-renamed.
d="$WORK/hn-corrupt"; mkdefault "$d" nomarker; echo "not a tarball" >"$d/efi/home.tar.gz"
restore_home "$d/newroot" "$d/efi" "$d/state" "tl/ramroot.sqsh"
h="$d/newroot/home/tfuser"
if [[ "$(cat "$d/state/home-restore")" == "failed" && ! -e "$d/state/home-renamed" \
   && ! -e "$h/.thinfloe-home-version" ]] && no_old_names "$h"; then
    ok "corrupt archive: failed, no marker, no home-renamed"
else
    bad "corrupt archive: $(ls -la "$h" 2>&1 | tr '\n' ' ')"
fi

# Writing the marker fails: a warning, not a failed restore. The next boot
# migrates again, which changes nothing.
d="$WORK/hn-markfail"; mkdefault "$d" nomarker; mkdir -p "$d/src"; mk3x "$d/src"
mkdir "$d/newroot/home/tfuser/.thinfloe-home-version"
tar -C "$d/src" -czf "$d/efi/home.tar.gz" .
: >"$WORK/warnings"
restore_home "$d/newroot" "$d/efi" "$d/state" "tl/ramroot.sqsh"
h="$d/newroot/home/tfuser"
if [[ "$(cat "$d/state/home-restore")" == "ok" \
   && "$(cat "$h/.thinfloe-environment")" == "XKB_DEFAULT_LAYOUT=ch" ]] \
   && grep -q "could not write ~/.thinfloe-home-version" "$WORK/warnings"; then
    ok "a marker that cannot be written is a warning, the restore is ok"
else
    bad "marker write failure: state=$(cat "$d/state/home-restore") warnings=$(cat "$WORK/warnings")"
fi

# The archive is decompressed twice per restore: one listing, one extraction.
# A third pass (listing again for the rename) cost boot time on every boot.
d="$WORK/hn-tarcount"; mkdefault "$d"; mkdir -p "$d/src" "$d/fakebin"
mk3x "$d/src"; tar -C "$d/src" -czf "$d/efi/home.tar.gz" .
cat >"$d/fakebin/tar" <<STUB
#!/bin/bash
echo "\$1" >>"$d/tarcalls"
exec $REALTAR "\$@"
STUB
chmod +x "$d/fakebin/tar"
( PATH="$d/fakebin:$PATH"; restore_home "$d/newroot" "$d/efi" "$d/state" "tl/ramroot.sqsh" )
calls=$(tr '\n' ' ' <"$d/tarcalls")
if [[ "$calls" == "-tzf -xzf " ]]; then
    check_3x_result "one listing and one extraction per restore, 3.x home migrated" \
        "$d/newroot/home/tfuser" "$d/state"
else
    bad "tar calls per restore: $calls"
fi

# Early failed returns (netboot without a boot MAC, or without a home URL)
# make no old names.
d="$WORK/hn-nomac"; mkdefault "$d"
restore_home "$d/newroot" "$d/efi" "$d/state" "http://boot.example.org/tl/ramroot.sqsh"
h="$d/newroot/home/tfuser"
if [[ "$(cat "$d/state/home-restore")" == "failed" && ! -e "$d/state/home-renamed" ]] \
   && no_old_names "$h"; then
    ok "netboot without boot MAC: failed, no old names made"
else
    bad "no-MAC path: $(ls -la "$h" | tr '\n' ' ')"
fi
d="$WORK/hn-nourl"; mkdefault "$d"
echo "de:ad:be:ef:00:04" >"$d/state/boot-mac"
( tf_home_url() { return 1; }
  restore_home "$d/newroot" "$d/efi" "$d/state" "http://boot.example.org/tl/ramroot.sqsh" )
h="$d/newroot/home/tfuser"
if [[ "$(cat "$d/state/home-restore")" == "failed" && ! -e "$d/state/home-renamed" ]] \
   && no_old_names "$h"; then
    ok "netboot without a home URL: failed, no old names made"
else
    bad "no-URL path: state=$(cat "$d/state/home-restore" 2>&1) $(ls -la "$h" | tr '\n' ' ')"
fi

# Absent archive: the default home stays as it is.
d="$WORK/hn-absent"; mkdefault "$d"
restore_home "$d/newroot" "$d/efi" "$d/state" "tl/ramroot.sqsh"
h="$d/newroot/home/tfuser"
if [[ "$(cat "$d/state/home-restore")" == "absent" && ! -e "$d/state/home-renamed" \
   && "$(cat "$h/.thinfloe-environment")" == "default-env" ]] && no_old_names "$h"; then
    ok "absent archive: default home untouched, no old names, no home-renamed"
else
    bad "absent archive: $(ls -la "$h" 2>&1 | tr '\n' ' ')"
fi

# _tf_move_over keeps both names when the move itself fails: the new name is
# moved aside first and moved back, never removed before the move worked.
d="$WORK/hn-moveover"; mkdir -p "$d/old" "$d/new"
echo k3 >"$d/old/key"; echo k4 >"$d/new/key"
_mo_n=0
mv() { _mo_n=$((_mo_n + 1)); [ "$_mo_n" -eq 2 ] && return 1; command mv "$@"; }
_tf_move_over "$d/old" "$d/new"; _mo_rc=$?
unset -f mv
if [[ "$_mo_rc" -ne 0 && "$(cat "$d/old/key")" == k3 && "$(cat "$d/new/key")" == k4 \
      && ! -e "$d/new.tf-aside" ]]; then
    ok "a failed move over a directory keeps both names"
else
    bad "failed move: rc=$_mo_rc $(ls -la "$d")"
fi
_tf_move_over "$d/old" "$d/new"
if [[ "$(cat "$d/new/key")" == k3 && ! -e "$d/old" && ! -e "$d/new.tf-aside" ]]; then
    ok "a move over a directory replaces it whole"
else
    bad "move over: $(ls -la "$d")"
fi
# A leftover aside from an interrupted boot goes, even when there is no new
# name to move aside.
d="$WORK/hn-moveleft"; mkdir -p "$d/old" "$d/new.tf-aside"; echo k3 >"$d/old/key"
echo stale >"$d/new.tf-aside/key"
_tf_move_over "$d/old" "$d/new"
if [[ "$(cat "$d/new/key")" == k3 && ! -e "$d/new.tf-aside" ]]; then
    ok "a leftover .tf-aside is removed"
else
    bad "leftover aside: $(ls -la "$d")"
fi

# Members without ./ (tar -C dir -czf archive .dbrrg-environment).
d="$WORK/hn-noslash"; mkdefault "$d"; mkdir -p "$d/src"
echo "XKB_DEFAULT_LAYOUT=de" >"$d/src/.dbrrg-environment"
tar -C "$d/src" -czf "$d/efi/home.tar.gz" .dbrrg-environment
grep -qxF .dbrrg-environment < <(tar -tzf "$d/efi/home.tar.gz") || bad "fixture: member has a ./ prefix"
restore_home "$d/newroot" "$d/efi" "$d/state" "tl/ramroot.sqsh"
h="$d/newroot/home/tfuser"
if [[ "$(cat "$h/.thinfloe-environment")" == "XKB_DEFAULT_LAYOUT=de" && ! -e "$h/.dbrrg-environment" ]]; then
    ok "members listed without ./ are renamed"
else
    bad "members without ./: env=$(cat "$h/.thinfloe-environment")"
fi

# A marker listed without ./ makes the archive native too.
d="$WORK/hn-noslash-native"; mkdefault "$d"; mkdir -p "$d/src"
echo 1 >"$d/src/.thinfloe-home-version"; echo "XKB_DEFAULT_LAYOUT=de" >"$d/src/.dbrrg-environment"
tar -C "$d/src" -czf "$d/efi/home.tar.gz" .thinfloe-home-version .dbrrg-environment
restore_home "$d/newroot" "$d/efi" "$d/state" "tl/ramroot.sqsh"
h="$d/newroot/home/tfuser"
if [[ "$(cat "$h/.thinfloe-environment")" == "default-env" && -f "$h/.dbrrg-environment" ]]; then
    ok "a marker listed without ./ makes the archive native"
else
    bad "marker without ./: env=$(cat "$h/.thinfloe-environment")"
fi

# A directory listed only through its members, no entry of its own.
d="$WORK/hn-deep"; mkdefault "$d"; mkdir -p "$d/src/.config/dbrrg/menu" "$d/newroot/home/tfuser/.config/thinfloe/menu"
echo default >"$d/newroot/home/tfuser/.config/thinfloe/menu/default.desktop"
echo user >"$d/src/.config/dbrrg/menu/x.desktop"
tar -C "$d/src" -czf "$d/efi/home.tar.gz" .config/dbrrg/menu/x.desktop
if grep -qxF ".config/dbrrg/" < <(tar -tzf "$d/efi/home.tar.gz"); then
    bad "fixture: archive lists the directory itself"
fi
restore_home "$d/newroot" "$d/efi" "$d/state" "tl/ramroot.sqsh"
h="$d/newroot/home/tfuser"
if [[ -f "$h/.config/thinfloe/menu/x.desktop" && ! -e "$h/.config/thinfloe/menu/default.desktop" \
   && ! -e "$h/.config/dbrrg" && ! -L "$h/.config/dbrrg" ]]; then
    ok "a directory listed only through its members is renamed over the default"
else
    bad "deep members only: $(ls -R "$h/.config" 2>&1 | tr '\n' ' ')"
fi

# A ~/.config that is a symlink: renaming or removing below it would act on
# whatever it points to, possibly outside the home. The .config/dbrrg entry is
# skipped with a warning; the other names are handled as usual.
d="$WORK/hn-cfglink"; mkdefault "$d"; mkdir -p "$d/src" "$d/outside/dbrrg/menu" "$d/outside/thinfloe"
echo outside >"$d/outside/dbrrg/menu/x.desktop"
echo "XKB_DEFAULT_LAYOUT=fr" >"$d/src/.dbrrg-environment"
ln -s "$d/outside" "$d/src/.config"
tar -C "$d/src" -czf "$d/efi/home.tar.gz" .
: >"$WORK/warnings"
restore_home "$d/newroot" "$d/efi" "$d/state" "tl/ramroot.sqsh"
h="$d/newroot/home/tfuser"
if [[ -L "$h/.config" && -d "$d/outside/dbrrg" && ! -L "$d/outside/dbrrg" \
   && ! -e "$d/outside/thinfloe/menu" \
   && "$(cat "$h/.thinfloe-environment")" == "XKB_DEFAULT_LAYOUT=fr" \
   && "$(grep -c 'is a symlink' "$WORK/warnings")" -eq 1 ]]; then
    ok "a symlinked ~/.config: .config/dbrrg skipped and warned once, the rest migrated"
else
    bad "symlinked .config: outside=$(ls -la "$d/outside" | tr '\n' ' ') warnings=$(cat "$WORK/warnings")"
fi

# The same archive restored again warns again: once per restore, not once
# per shell.
: >"$WORK/warnings"
restore_home "$d/newroot" "$d/efi" "$d/state" "tl/ramroot.sqsh"
if [[ "$(grep -c 'is a symlink' "$WORK/warnings")" -eq 1 ]]; then
    ok "a symlinked ~/.config is warned about once on every restore"
else
    bad "second restore with symlinked .config: warnings=$(cat "$WORK/warnings")"
fi

# Netboot: the same 3.x archive through the curl stub.
d="$WORK/hn-net"; mkdefault "$d"; mkdir -p "$d/src"; mk3x "$d/src"
tar -C "$d/src" -czf "$d/home.pkg" .
echo "de:ad:be:ef:00:03" >"$d/state/boot-mac"
TF_TEST_CURL_PAYLOAD="$d/home.pkg" TF_TEST_CURL_MODE=ok \
    restore_home "$d/newroot" "$d/efi" "$d/state" "http://boot.example.org/tl/ramroot.sqsh"
check_3x_result "netboot: the 3.x home.pkg gets the same renames" \
    "$d/newroot/home/tfuser" "$d/state"

# Idempotent: a second run changes nothing.
d="$WORK/hn-idem"; mkdefault "$d"; mkdir -p "$d/src"; mk3x "$d/src"
tar -C "$d/src" -czf "$d/a.tgz" .
h="$d/newroot/home/tfuser"
tar -xzf "$d/a.tgz" -C "$h"
tf_migrate_home_names "$h" "$(tar -tzf "$d/a.tgz")" "$d/ren"
snap1=$(cd "$h" && find . -printf '%p %y %l\n' | sort | tr '\n' ';')
tf_migrate_home_names "$h" "$(tar -tzf "$d/a.tgz")" "$d/ren"
snap2=$(cd "$h" && find . -printf '%p %y %l\n' | sort | tr '\n' ';')
if [[ "$snap1" == "$snap2" && "$(cat "$h/.thinfloe-environment")" == "XKB_DEFAULT_LAYOUT=ch" ]]; then
    ok "the migration run twice gives the same tree"
else
    bad "not idempotent: $snap1 <> $snap2"
fi

# The migration with only the initramfs's tools, on the 3.x archive.
d="$WORK/hn-sb"; mkdefault "$d"; mkdir -p "$d/src"; mk3x "$d/src"
tar -C "$d/src" -czf "$d/a.tgz" .
h="$d/newroot/home/tfuser"
tar -xzf "$d/a.tgz" -C "$h"
: >"$WORK/warnings"
( PATH="$BIN"; tf_migrate_home_names "$h" "$(tar -tzf "$d/a.tgz")" "$d/state/home-renamed" ) 2>"$d/stderr"
echo ok >"$d/state/home-restore"
if [[ ! -s "$d/stderr" && ! -s "$WORK/warnings" ]]; then
    check_3x_result "the migration works with only the initramfs's tools" "$h" "$d/state"
else
    bad "sandboxed rename: stderr=$(cat "$d/stderr") warnings=$(cat "$WORK/warnings")"
fi

# Removing a development build's old-name symlinks with only those tools.
d="$WORK/hn-sb-dev"; mkdefault "$d" nomarker; mkdir -p "$d/src/.config/thinfloe"
echo mine >"$d/src/.thinfloe-environment"
ln -s .thinfloe-environment "$d/src/.dbrrg-environment"
ln -s thinfloe "$d/src/.config/dbrrg"
tar -C "$d/src" -czf "$d/a.tgz" .
h="$d/newroot/home/tfuser"
tar -xzf "$d/a.tgz" -C "$h"
: >"$WORK/warnings"
( PATH="$BIN"; tf_migrate_home_names "$h" "$(tar -tzf "$d/a.tgz")" "$d/ren" ) 2>"$d/stderr"
if [[ "$(cat "$h/.thinfloe-environment")" == "mine" && "$(cat "$h/.thinfloe-home-version")" == "1" \
   && ! -e "$d/ren" && ! -s "$d/stderr" && ! -s "$WORK/warnings" ]] && no_old_names "$h"; then
    ok "old-name symlinks are removed with only the initramfs's tools"
else
    bad "sandboxed symlink removal: $(ls -la "$h" | tr '\n' ' ') stderr=$(cat "$d/stderr") warnings=$(cat "$WORK/warnings")"
fi

# --- tf_finalize_upgrade, inside the same sandbox ---------------------
#
# The tl.new -> tl -> tl.old rotation called sync, which the initramfs did not
# have, so every sync in it failed with "command not found" on the stick.
#
# The rotation used to run on every boot that found a tl.new, also when the
# boot loader had loaded the kernel from tl/: the old kernel then ran on the
# new ramroot.sqsh, whose modules are for the new kernel, and every module not
# already in the initramfs (igc, an i226-V NIC) failed to load. thinfloe-upgrade
# now points syslinux at the new "LABEL new" entry, which boots the kernel
# from tl.new/, and the rotation runs only on such a boot.

SYSLINUX_CFG='DEFAULT new
LABEL current
    KERNEL /tl/vmlinuz
    APPEND ramroot=tl/ramroot.sqsh
LABEL new
    KERNEL /tl.new/vmlinuz
    APPEND ramroot=tl.new/ramroot.sqsh'

mkesp() {  # mkesp <name>: fake ESP with tl, tl.old, a complete tl.new and DEFAULT new
    local d="$WORK/$1"
    mkdir -p "$d/tl" "$d/tl.old" "$d/tl.new" "$d/efi/boot"
    echo current >"$d/tl/marker"; echo previous >"$d/tl.old/marker"
    for f in vmlinuz initrd.img ramroot.sqsh; do echo new >"$d/tl.new/$f"; done
    printf '%s\n' "$SYSLINUX_CFG" >"$d/syslinux.cfg"
    printf '%s\n' "$SYSLINUX_CFG" >"$d/efi/boot/syslinux.cfg"
    echo "$d"
}
defaults() {  # defaults <esp>: the DEFAULT line of both syslinux.cfg copies
    grep -h '^DEFAULT' "$1/syslinux.cfg" "$1/efi/boot/syslinux.cfg" | tr '\n' ' '
}

esp=$(mkesp esp-rotate); echo tl.new/ramroot.sqsh >"$WORK/rr-rotate"
( PATH="$BIN"; tf_finalize_upgrade "$esp" tl.new/ramroot.sqsh "$WORK/rr-rotate" ) \
    2>"$WORK/fu-stderr"; rc=$?
if [[ $rc -eq 0 && -f "$esp/tl/ramroot.sqsh" && ! -e "$esp/tl.new" \
   && "$(cat "$esp/tl.old/marker")" == current && ! -s "$WORK/fu-stderr" ]]; then
    ok "a boot from tl.new rotates tl.new -> tl -> tl.old with only the initramfs's tools"
else
    bad "tf_finalize_upgrade under the initramfs PATH: rc=$rc stderr=$(cat "$WORK/fu-stderr") esp=$(ls "$esp" | tr '\n' ' ')"
fi
if [[ "$(defaults "$esp")" == "DEFAULT current DEFAULT current " ]]; then
    ok "after the rotation both syslinux.cfg copies boot current again"
else
    bad "syslinux.cfg defaults after the rotation: $(defaults "$esp")"
fi
if [[ "$(cat "$WORK/rr-rotate")" == tl/ramroot.sqsh ]]; then
    ok "after the rotation the squashfs is mounted from tl/"
else
    bad "ramroot after the rotation: $(cat "$WORK/rr-rotate")"
fi

esp=$(mkesp esp-from-tl); echo tl/ramroot.sqsh >"$WORK/rr-from-tl"
( PATH="$BIN"; tf_finalize_upgrade "$esp" tl/ramroot.sqsh "$WORK/rr-from-tl" ) 2>/dev/null; rc=$?
if [[ $rc -eq 0 && -d "$esp/tl.new" && "$(cat "$esp/tl/marker")" == current \
   && "$(cat "$WORK/rr-from-tl")" == tl/ramroot.sqsh ]]; then
    ok "a boot whose kernel came from tl/ leaves a pending tl.new alone"
else
    bad "boot from tl/ with tl.new pending: rc=$rc ramroot=$(cat "$WORK/rr-from-tl") esp=$(ls "$esp" | tr '\n' ' ')"
fi

esp=$(mkesp esp-incomplete); rm "$esp/tl.new/ramroot.sqsh"; echo tl.new/ramroot.sqsh >"$WORK/rr-inc"
( PATH="$BIN"; tf_finalize_upgrade "$esp" tl.new/ramroot.sqsh "$WORK/rr-inc" ) 2>/dev/null; rc=$?
if [[ $rc -eq 0 && -d "$esp/tl.new" && "$(cat "$esp/tl/marker")" == current \
   && "$(cat "$WORK/rr-inc")" == tl.new/ramroot.sqsh ]]; then
    ok "an incomplete tl.new is left alone"
else
    bad "incomplete tl.new: rc=$rc esp=$(ls "$esp" | tr '\n' ' ')"
fi

esp="$WORK/esp-none"; mkdir -p "$esp/tl"; echo tl/ramroot.sqsh >"$WORK/rr-none"
( PATH="$BIN"; tf_finalize_upgrade "$esp" tl/ramroot.sqsh "$WORK/rr-none" ) 2>/dev/null; rc=$?
if [[ $rc -eq 0 && -d "$esp/tl" && ! -e "$esp/tl.old" ]]; then
    ok "no pending upgrade: nothing is touched"
else
    bad "no pending upgrade: rc=$rc esp=$(ls "$esp" | tr '\n' ' ')"
fi

# Resetting DEFAULT works on a stick without the EFI copy, and leaves every
# other line alone.
esp=$(mkesp esp-default); rm "$esp/efi/boot/syslinux.cfg"
( PATH="$BIN"; tf_set_boot_default "$esp" current ) 2>"$WORK/sd-stderr"; rc=$?
if [[ $rc -eq 0 && "$(sed 1d "$esp/syslinux.cfg")" == "$(printf '%s\n' "$SYSLINUX_CFG" | sed 1d)" \
   && "$(head -n1 "$esp/syslinux.cfg")" == "DEFAULT current" && ! -s "$WORK/sd-stderr" \
   && ! -e "$esp/syslinux.cfg.tmp" ]]; then
    ok "tf_set_boot_default changes only the DEFAULT line"
else
    bad "tf_set_boot_default: rc=$rc stderr=$(cat "$WORK/sd-stderr") cfg=$(cat "$esp/syslinux.cfg")"
fi

# The pre-mount hook used to run in parallel with the cmdline hook that writes
# /tmp/thinfloe-ramroot, so it must read ramroot= from the command line itself.
# Reading the file made every netboot wait 60s for an ESP. It does write the
# file, after a rotation; the drop-in orders that write after the cmdline
# hook's.
FU="$REPO/overlay/usr/lib/dracut/modules.d/90thinfloe/finalize-upgrade.sh"
if grep -qE '(cat|<)[[:space:]]*/tmp/thinfloe-ramroot' < <(grep -v '^[[:space:]]*#' "$FU"); then
    bad "finalize-upgrade.sh reads /tmp/thinfloe-ramroot, which may not exist yet in pre-mount"
else
    ok "finalize-upgrade.sh does not read the cmdline hook's /tmp/thinfloe-ramroot"
fi
if grep -qE '^[[:space:]]*tf_finalize_upgrade "\$efi_mount" "\$ramroot" /tmp/thinfloe-ramroot$' "$FU"; then
    ok "finalize-upgrade.sh passes the boot's ramroot= and the mount hook's file"
else
    bad "finalize-upgrade.sh does not call tf_finalize_upgrade with ramroot= and /tmp/thinfloe-ramroot"
fi

# finalize-upgrade.sh itself mounts the ESP and so cannot run here; this
# pins the two commands it was missing.
for tool in sync rmdir; do
    if [[ -x "$BIN/$tool" ]]; then
        ok "module-setup.sh installs $tool"
    else
        bad "module-setup.sh does not install $tool, which finalize-upgrade needs"
    fi
done

# restore_home names its step on the boot screen.
d="$WORK/rh-step"; mkdefault "$d"; mkdir -p "$d/src"; echo hi >"$d/src/f"
tar -C "$d/src" -czf "$d/efi/home.tar.gz" .
: >"$PLY_LOG"
( PATH="$WORK/plybin:$PATH"; restore_home "$d/newroot" "$d/efi" "$d/state" "tl/ramroot.sqsh" )
if grep -qx 'update --status=tf:Restoring the home directory' "$PLY_LOG"; then
    ok "restore_home shows 'Restoring the home directory' on the boot screen"
else
    bad "restore_home sent no step: log=$(cat "$PLY_LOG")"
fi

# --- home layout: old (legacy) or new ~/.config/thinfloe/ ----------------
#
# restore_home records in <state>/home-layout whether the restored home keeps
# its files at the 4.x paths ("legacy") or below ~/.config/thinfloe/ ("new").
# The archive decides: only an archive that lists .config/thinfloe/home-version
# is new. No archive, or no listing at all, is new.

hl() { cat "$1/home-layout" 2>/dev/null; }

d="$WORK/hl-none"; mkdefault "$d"
: >"$WORK/chown"
restore_home "$d/newroot" "$d/efi" "$d/state" "tl/ramroot.sqsh"
[[ "$(hl "$d/state")" == new ]] && ok "home-layout is new without an archive" \
    || bad "home-layout without an archive: '$(hl "$d/state")'"
grep -qxF "1001:1001 $d/state/home-layout" "$WORK/chown" \
    && ok "home-layout is given to tfuser" \
    || bad "home-layout not chowned to 1001:1001: $(cat "$WORK/chown")"

d="$WORK/hl-new"; mkdefault "$d"; mkdir -p "$d/src/.config/thinfloe"
echo 2 >"$d/src/.config/thinfloe/home-version"
tar -C "$d/src" -czf "$d/efi/home.tar.gz" .
restore_home "$d/newroot" "$d/efi" "$d/state" "tl/ramroot.sqsh"
if [[ "$(hl "$d/state")" == new && -f "$d/newroot/home/tfuser/.config/thinfloe/home-version" ]]; then
    ok "home-layout is new with a marked archive"
else
    bad "marked archive: layout '$(hl "$d/state")'"
fi

d="$WORK/hl-legacy"; mkdefault "$d"; mkdir -p "$d/src" "$d/newroot/home/tfuser/.config/thinfloe"
echo 2 >"$d/newroot/home/tfuser/.config/thinfloe/home-version"   # the shipped default
echo 1 >"$d/src/.thinfloe-home-version"; echo mine >"$d/src/.thinfloe-environment"
tar -C "$d/src" -czf "$d/efi/home.tar.gz" .
restore_home "$d/newroot" "$d/efi" "$d/state" "tl/ramroot.sqsh"
if [[ "$(hl "$d/state")" == legacy && ! -e "$d/newroot/home/tfuser/.config/thinfloe/home-version" ]]; then
    ok "home-layout is legacy with an unmarked archive, and the shipped marker is gone"
else
    bad "unmarked archive: layout '$(hl "$d/state")', marker $(ls "$d/newroot/home/tfuser/.config/thinfloe" 2>&1)"
fi

d="$WORK/hl-nomac"; mkdefault "$d"
restore_home "$d/newroot" "$d/efi" "$d/state" "http://boot.example.org/tl/ramroot.sqsh"
[[ "$(hl "$d/state")" == new ]] && ok "home-layout is new when the restore failed without a listing" \
    || bad "netboot without a MAC: layout '$(hl "$d/state")'"

d="$WORK/hl-mig"; mkdefault "$d" nomarker; mkdir -p "$d/src/.config/thinfloe"
echo 2 >"$d/src/.config/thinfloe/home-version"; echo old >"$d/src/.dbrrg-environment"
tar -C "$d/src" -czf "$d/efi/home.tar.gz" .
restore_home "$d/newroot" "$d/efi" "$d/state" "tl/ramroot.sqsh"
if [[ -e "$d/newroot/home/tfuser/.dbrrg-environment" \
      && ! -e "$d/newroot/home/tfuser/.thinfloe-home-version" ]]; then
    ok "a home with only .config/thinfloe/home-version is not renamed by the 3.x migration"
else
    bad "new-layout archive was touched by the 3.x migration"
fi

# A listing that tar cut short (non-zero exit) is not trusted: the layout is
# decided from the disk, and the marker on disk is never removed.
tar() {   # -tzf: a cut-short listing that lost the marker, exit 1
    if [[ "${1:-}" == -tzf ]]; then
        command tar "$@" | grep -v home-version
        return 1
    fi
    command tar "$@"
}
d="$WORK/hl-trunc-marker"; mkdefault "$d"; mkdir -p "$d/src/.config/thinfloe" "$d/newroot/home/tfuser/.config/thinfloe"
echo 2 >"$d/newroot/home/tfuser/.config/thinfloe/home-version"
echo 2 >"$d/src/.config/thinfloe/home-version"
command tar -C "$d/src" -czf "$d/efi/home.tar.gz" .
restore_home "$d/newroot" "$d/efi" "$d/state" "tl/ramroot.sqsh" 2>/dev/null
if [[ "$(hl "$d/state")" == new && -f "$d/newroot/home/tfuser/.config/thinfloe/home-version" ]]; then
    ok "a truncated listing with the marker on disk: new, marker kept"
else
    bad "truncated listing, marker on disk: layout '$(hl "$d/state")'"
fi
d="$WORK/hl-trunc-nomarker"; mkdefault "$d"; mkdir -p "$d/src"; echo x >"$d/src/f"
command tar -C "$d/src" -czf "$d/efi/home.tar.gz" .
restore_home "$d/newroot" "$d/efi" "$d/state" "tl/ramroot.sqsh" 2>/dev/null
[[ "$(hl "$d/state")" == legacy ]] && ok "a truncated listing without the marker on disk: legacy" \
    || bad "truncated listing, no marker: layout '$(hl "$d/state")'"
unset -f tar

# install_local_network by layout
mkst() { mkdir -p "$WORK/$1"; echo "$2" >"$WORK/$1/home-layout"; echo "$WORK/$1"; }
mknet() {  # mknet <name>: newroot whose home holds both layouts' files
    local n; n=$(mkhome "$1"); local h="$n/home/tfuser"
    mkdir -p "$h/.config/thinfloe/generated"
    echo "gen-wifi" >"$h/.config/thinfloe/generated/wifi.yaml"
    echo "gen-eth"  >"$h/.config/thinfloe/generated/ethernet.yaml"
    echo "gen-wg"   >"$h/.config/thinfloe/wg0.conf"
    echo "old-wifi" >"$h/wifi.yaml"
    echo "old-eth"  >"$h/ethernet.yaml"
    echo "old-wg"   >"$h/wg0.conf"
    echo "$n"
}
S_NEW=$(mkst st-new new); S_LEG=$(mkst st-leg legacy)

nr=$(mknet ln-new); install_local_network "$nr" "" "$S_NEW"
if [[ "$(cat "$nr/etc/netplan/wifi.yaml" 2>/dev/null)" == gen-wifi \
   && "$(stat -c%a "$nr/etc/netplan/wifi.yaml")" == 600 \
   && "$(cat "$nr/etc/netplan/ethernet.yaml" 2>/dev/null)" == gen-eth ]]; then
    ok "new layout installs generated/wifi.yaml"
else
    bad "new layout wifi/ethernet: $(cat "$nr/etc/netplan/"* 2>&1 | tr '\n' ' ')"
fi
if [[ "$(cat "$nr/etc/wireguard/wg0.conf" 2>/dev/null)" == gen-wg \
   && -L "$nr/etc/systemd/system/multi-user.target.wants/wg-quick@wg0.service" ]]; then
    ok "new layout installs ~/.config/thinfloe/wg0.conf"
else
    bad "new layout wg0.conf: $(cat "$nr/etc/wireguard/wg0.conf" 2>&1)"
fi

nr=$(mknet ln-leg); install_local_network "$nr" "" "$S_LEG"
[[ "$(cat "$nr/etc/netplan/wifi.yaml" 2>/dev/null)" == old-wifi ]] \
    && ok "legacy layout installs ~/wifi.yaml" || bad "legacy layout wifi.yaml"
[[ "$(cat "$nr/etc/wireguard/wg0.conf" 2>/dev/null)" == old-wg ]] \
    && ok "legacy layout installs ~/wg0.conf" || bad "legacy layout wg0.conf"

nr=$(mknet ln-netboot); install_local_network "$nr" "http://boot.example/ramroot.sqsh" "$S_NEW"
[[ "$(cat "$nr/etc/netplan/wifi.yaml" 2>/dev/null)" == gen-wifi && ! -e "$nr/etc/netplan/ethernet.yaml" ]] \
    && ok "netboot skips generated/ethernet.yaml but installs generated/wifi.yaml" \
    || bad "netboot, new layout"

TPL='device name of your wifi card'
nr=$(mknet ln-tpl-new); echo "$TPL" >"$nr/home/tfuser/.config/thinfloe/generated/wifi.yaml"
install_local_network "$nr" "" "$S_NEW"
nr2=$(mknet ln-tpl-leg); echo "$TPL" >"$nr2/home/tfuser/wifi.yaml"
install_local_network "$nr2" "" "$S_LEG"
if grep -qF "$TPL" "$nr/etc/netplan/wifi.yaml" 2>/dev/null && [[ ! -e "$nr2/etc/netplan/wifi.yaml" ]]; then
    ok "the template check applies to the legacy layout only"
else
    bad "template check: new installed=$([[ -e $nr/etc/netplan/wifi.yaml ]] && echo y || echo n), legacy installed=$([[ -e $nr2/etc/netplan/wifi.yaml ]] && echo y || echo n)"
fi

# wg-quick@wg0 follows generated/wireguard (new layout only)
wgcase() {  # wgcase <name> <layout-state> <setup-cmd>: sets wg_conf, wg_link (y/n)
    local nr; nr=$(mknet "$1"); local g="$nr/home/tfuser/.config/thinfloe/generated"
    eval "$3"
    install_local_network "$nr" "" "$2"
    wg_conf=n; wg_link=n
    local c; c=$(cat "$nr/etc/wireguard/wg0.conf" 2>/dev/null)
    [[ $c == gen-wg || $c == old-wg ]] && wg_conf=y
    [[ -L "$nr/etc/systemd/system/multi-user.target.wants/wg-quick@wg0.service" ]] && wg_link=y
}
wgcase wg-off "$S_NEW" 'printf "# header\noff\n" >"$g/wireguard"'
[[ $wg_conf$wg_link == yn ]] && ok "switch off: wg0.conf installed, no wg-quick link" || bad "switch off: conf=$wg_conf link=$wg_link"
wgcase wg-on "$S_NEW" 'printf "# header\non\n" >"$g/wireguard"'
[[ $wg_conf$wg_link == yy ]] && ok "switch on: wg0.conf and wg-quick link" || bad "switch on: conf=$wg_conf link=$wg_link"
wgcase wg-last "$S_NEW" 'printf "# header\noff\non\n" >"$g/wireguard"'
[[ $wg_conf$wg_link == yy ]] && ok "the last on/off line wins (off, then on)" || bad "last line: conf=$wg_conf link=$wg_link"
wgcase wg-last-off "$S_NEW" 'printf "# header\non\noff\n" >"$g/wireguard"'
[[ $wg_conf$wg_link == yn ]] && ok "the last on/off line wins (on, then off)" || bad "last line off: conf=$wg_conf link=$wg_link"
wgcase wg-missing "$S_NEW" ':'
[[ $wg_conf$wg_link == yy ]] && ok "no generated/wireguard: link as before" || bad "missing file: conf=$wg_conf link=$wg_link"
wgcase wg-header "$S_NEW" 'printf "# header\n" >"$g/wireguard"'
[[ $wg_conf$wg_link == yy ]] && ok "header-only generated/wireguard: link" || bad "header only: conf=$wg_conf link=$wg_link"
wgcase wg-symlink "$S_NEW" 'printf "off\n" >"$g/real-off"; ln -s real-off "$g/wireguard"'
[[ $wg_conf$wg_link == yy ]] && ok "symlinked generated/wireguard is ignored: link" || bad "symlink: conf=$wg_conf link=$wg_link"
wgcase wg-legacy "$S_LEG" 'printf "# header\noff\n" >"$g/wireguard"'
[[ $wg_conf$wg_link == yy ]] && ok "legacy layout ignores generated/wireguard: link" || bad "legacy: conf=$wg_conf link=$wg_link"

nr=$(mknet ln-nostate); install_local_network "$nr" "" "$WORK/no-such-state"
[[ "$(cat "$nr/etc/netplan/wifi.yaml" 2>/dev/null)" == gen-wifi ]] \
    && ok "a missing home-layout file means the new layout" || bad "missing state file"


if [[ $fail -ne 0 ]]; then
    echo ""
    echo "FAILED - initramfs home helpers"
    exit 1
fi

echo ""
echo "PASSED - initramfs home helpers"
exit 0
