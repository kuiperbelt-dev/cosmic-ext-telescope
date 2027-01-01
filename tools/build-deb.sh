#!/usr/bin/env bash
# Builds the .deb on Ubuntu 24.04 and leaves it in dist/. The release workflow and the
# container check in tools/check-deb.sh both use this, so a package built on a
# developer machine (newer glibc) is never what ships.
# Needs root or sudo, and a Rust toolchain new enough for edition 2024 on PATH.
# Run tools/build-hevc.sh first: the Mac package then fits each FFmpeg and not only this system's.
# `tools/build-deb.sh deps` installs only the packages the build and the tests need.
set -euo pipefail
cd "$(dirname "$0")/.."

SUDO=""
[ "$(id -u)" = 0 ] || SUDO="sudo"

# debian/control lists rust-all, which on Ubuntu 24.04 is too old for edition 2024.
# The rustup toolchain stands in for it, so the other Build-Depends are installed by name
# and dpkg-buildpackage runs with -d.
$SUDO apt-get update
$SUDO env DEBIAN_FRONTEND=noninteractive apt-get install -y --no-install-recommends \
    build-essential ca-certificates dbus-daemon debhelper dpkg-dev fakeroot git just \
    curl libasound2-dev libclang-dev libssl-dev libwayland-dev libxkbcommon-dev pkg-config

[ "${1:-}" != deps ] || exit 0

[ -d target/hevc ] || { echo "run tools/build-hevc.sh first" >&2; exit 1; }

cargo --version
rm -rf dist
mkdir dist
dpkg-buildpackage -us -uc -b -d
mv ../cosmic-ext-telescope*_*.deb dist/
ls -l dist
