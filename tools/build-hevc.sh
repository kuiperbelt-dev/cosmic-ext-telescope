#!/usr/bin/env bash
# Builds the Mac picture decoder once for each version of FFmpeg, in a container of the system that has it, into
# target/hevc. One package then fits them all: Telescope loads the one that matches the system's FFmpeg.
# Needs Docker. DOCKER_CPUS limits a container's cores.
set -euo pipefail
cd "$(dirname "$0")/.."
cpus=()
[ -z "${DOCKER_CPUS:-}" ] || cpus=(--cpus "$DOCKER_CPUS")
rm -rf target/hevc
mkdir -p target/hevc
for at in 60=ubuntu:24.04 61=debian:13 62=ubuntu:26.04; do
    version=${at%%=*} image=${at#*=}
    echo "libavcodec $version on $image"
    docker run --rm "${cpus[@]}" -v "$PWD":/src:ro -v "$PWD/target/hevc":/out \
        -e VERSION="$version" -e OWNER="$(id -u):$(id -g)" "$image" bash -euo pipefail -c '
export DEBIAN_FRONTEND=noninteractive CARGO_HOME=/tmp/cargo RUSTUP_HOME=/tmp/rustup CARGO_TARGET_DIR=/tmp/target
apt-get update -qq
apt-get install -y -qq --no-install-recommends build-essential ca-certificates curl git libavcodec-dev libavutil-dev libclang-dev pkg-config > /dev/null
curl -sSf https://sh.rustup.rs | sh -s -- -y -q --profile minimal
cd /src
/tmp/cargo/bin/cargo build --locked --release -p telescope-hevc
library=/tmp/target/release/libtelescope_hevc.so
strip --strip-unneeded "$library"
objdump -p "$library" | grep "NEEDED.*libavcodec.so.$VERSION\$"
install -m 0644 -o "${OWNER%:*}" -g "${OWNER#*:}" "$library" "/out/libtelescope_hevc-$VERSION.so"
'
done
ls -l target/hevc
