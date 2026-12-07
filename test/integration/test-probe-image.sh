#!/bin/bash
# thinfloe-probe image guards: the script is executable, its unit is enabled,
# wg, wg-quick and resolvconf survive slim-rootfs.sh, and one --once round in
# the build container (no network) writes a probe file with an absent wg0.
#
# Usage: TF_UBUNTU_IMAGE=<image> test/integration/test-probe-image.sh [path/to/ramroot.sqsh]

set -uo pipefail

SQSH="${1:-artifacts/rootfs/ramroot.sqsh}"

if [[ ! -f "$SQSH" ]]; then
    echo "FAIL: $SQSH not found - run 'make rootfs' first" >&2
    exit 1
fi
if ! command -v unsquashfs >/dev/null 2>&1; then
    echo "FAIL: unsquashfs not installed (apt install squashfs-tools)" >&2
    exit 1
fi

# unsquashfs starts a thread per core; the build box is shared.
unsquashfs() { command unsquashfs -processors "${BUILD_JOBS:-4}" "$@"; }

WORK=$(mktemp -d)
trap 'chmod -R u+rwX "$WORK" 2>/dev/null; rm -rf "$WORK"' EXIT
ROOT="$WORK/root"

FAILED=0
fail() { echo "FAIL: $*" >&2; FAILED=1; }

FILES=(
    usr/libexec/thinfloe/thinfloe-probe
    etc/systemd/system/thinfloe-probe.service
    etc/systemd/system/multi-user.target.wants/thinfloe-probe.service
    usr/bin/wg
    usr/bin/wg-quick
    usr/sbin/resolvconf
)
unsquashfs -d "$ROOT" -f "$SQSH" "${FILES[@]}" >/dev/null 2>&1

[[ -x "$ROOT/usr/libexec/thinfloe/thinfloe-probe" ]] \
    || fail "/usr/libexec/thinfloe/thinfloe-probe is missing or not executable"
U="$ROOT/etc/systemd/system/thinfloe-probe.service"
if [[ ! -f "$U" ]] || [[ -L "$U" ]]; then
    fail "/etc/systemd/system/thinfloe-probe.service is missing"
elif ! grep -Fqx "ExecStart=/usr/libexec/thinfloe/thinfloe-probe" "$U"; then
    fail "thinfloe-probe.service does not start /usr/libexec/thinfloe/thinfloe-probe"
fi
# systemctl enable makes an absolute link; do not follow it onto the host.
L="$ROOT/etc/systemd/system/multi-user.target.wants/thinfloe-probe.service"
if [[ ! -L "$L" ]]; then
    fail "thinfloe-probe.service is not enabled (multi-user.target.wants link missing)"
elif [[ "$(readlink "$L")" != /etc/systemd/system/thinfloe-probe.service ]]; then
    fail "multi-user.target.wants link target is $(readlink "$L")"
fi
for f in usr/bin/wg usr/bin/wg-quick usr/sbin/resolvconf; do
    # A link may point into the image; test it there, not on this host.
    if ! { [[ -e "$ROOT/$f" ]] || [[ -L "$ROOT/$f" ]]; }; then
        fail "/$f is missing (slim-rootfs.sh or the package list dropped it)"
    fi
done

# One round in the build container: no network, a want file asking for vpn.
if [[ -n "${TF_UBUNTU_IMAGE:-}" ]]; then
    OUT=$(podman run --rm --log-driver=none --network=none "$TF_UBUNTU_IMAGE" bash -c '
        d=$(mktemp -d)
        echo vpn > "$d/want"
        TF_PROBE_WANT="$d/want" TF_PROBE_OUT="$d/probe" TF_PROBE_SYS="$d/sys" \
            /usr/libexec/thinfloe/thinfloe-probe --once || exit 1
        cat "$d/probe"' 2>&1)
    [[ $? -eq 0 ]] || fail "thinfloe-probe --once failed: $OUT"
    grep -Eq '^time	[0-9]+$' <<<"$OUT" || fail "probe output has no time line: $OUT"
    grep -Fqx "wg	absent	-	0	0	0	0" <<<"$OUT" || fail "probe output has no 'wg absent' line: $OUT"
else
    fail "TF_UBUNTU_IMAGE is not set"
fi

if [[ $FAILED -ne 0 ]]; then
    exit 1
fi
echo "PASS: thinfloe-probe files, enabled unit, wg tools and one --once round"
