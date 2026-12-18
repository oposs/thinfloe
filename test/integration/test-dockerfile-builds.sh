#!/bin/bash
# Two rules for the build steps of the ubuntu Dockerfile. Static: needs no
# built image.
#
# - Every RUN that lets apt download (apt-get install, source, build-dep)
#   runs apt-get update itself. podman reuses a cached layer with old
#   package lists, and the archive answers 404 for versions it has replaced
#   (2026-12-18: libheif1 and libjxl0.11 when the labwc .deb was installed).
#   A RUN with --network=none downloads nothing and is left out.
# - The labwc build runs at most 4 jobs (DEB_BUILD_OPTIONS=parallel=4):
#   without it, ninja starts one job per host core.
#
# Usage: test/integration/test-dockerfile-builds.sh [path/to/Dockerfile]

set -uo pipefail

DOCKERFILE="${1:-containers/ubuntu/Dockerfile}"

if [[ ! -f "$DOCKERFILE" ]]; then
    echo "FAIL: $DOCKERFILE not found" >&2
    exit 1
fi

fail=0

# One line per RUN instruction: "<first line number>: <joined text>", the
# continuation lines (ending in a backslash) joined, comment lines left out.
runs=$(awk '
    !on && /^[Rr][Uu][Nn][[:space:]]/ { on = 1; start = NR; text = "" }
    on {
        if ($0 !~ /^[[:space:]]*#/) {
            line = $0
            sub(/\\$/, "", line)
            text = text " " line
        }
        if ($0 !~ /\\$/) { print start ":" text; on = 0 }
    }' "$DOCKERFILE")

stale=$(grep -E 'apt-get[[:space:]]+(-[^[:space:]]+[[:space:]]+)*(install|source|build-dep)' <<<"$runs" |
    grep -v -- '--network=none' | grep -v 'apt-get update' | cut -d: -f1)
if [[ -z $stale ]]; then
    echo "ok   - every RUN that downloads with apt-get runs apt-get update"
else
    echo "FAIL - every RUN that downloads with apt-get runs apt-get update (no update in the RUN at line $(tr '\n' ' ' <<<"$stale"))"
    fail=1
fi

labwc=$(grep -E 'dpkg-buildpackage' <<<"$runs")
if [[ -z $labwc ]]; then
    echo "FAIL - the labwc build runs at most 4 jobs (no RUN calls dpkg-buildpackage)"
    fail=1
elif grep -qE 'DEB_BUILD_OPTIONS="?parallel=4"?[[:space:]]+dpkg-buildpackage' <<<"$labwc"; then
    echo "ok   - the labwc build runs at most 4 jobs"
else
    echo "FAIL - the labwc build runs at most 4 jobs (dpkg-buildpackage without DEB_BUILD_OPTIONS=parallel=4)"
    fail=1
fi

if [[ $fail -eq 0 ]]; then
    echo "PASSED"
else
    echo "FAILED"
    exit 1
fi
