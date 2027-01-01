#!/usr/bin/env bash
# Installs the packages with apt in a fresh container, runs the program, looks that the Mac decoder fits the
# system's FFmpeg and that the sound decoder takes a Mac's format, then removes everything and checks that
# nothing is left. Usage: tools/check-deb.sh <folder with the .deb files> <image>
# (image: ubuntu:24.04, ubuntu:26.04, debian:13). DOCKER_CPUS limits the container's cores.
set -euo pipefail

dir=$(realpath "${1:?usage: check-deb.sh folder image}")
image=${2:?usage: check-deb.sh folder image}
cpus=()
[ -z "${DOCKER_CPUS:-}" ] || cpus=(--cpus "$DOCKER_CPUS")

docker run --rm "${cpus[@]}" -v "$dir":/dist:ro "$image" bash -euo pipefail -c '
export DEBIAN_FRONTEND=noninteractive
p=cosmic-ext-telescope
id=dev.kuiperbelt.Telescope
lib=/usr/lib/$p
apt-get update -qq
apt-get install -y --no-install-recommends /dist/${p}*_*.deb python3-minimal libpython3-stdlib > /tmp/apt.log 2>&1 || { tail -30 /tmp/apt.log; exit 1; }
grep -i "compiling\|did not work" /tmp/apt.log || true
dpkg-query -W "$p*"

echo "--- version"
$p --version

echo "--- files"
cat /var/lib/dpkg/info/$p*.list | sort -u > /tmp/files
for f in /usr/bin/$p /usr/share/applications/$id.desktop /usr/share/metainfo/$id.metainfo.xml \
    /usr/share/icons/hicolor/scalable/apps/$id.svg /usr/share/doc/$p/copyright \
    $lib/libtelescope_hevc-{60,61,62}.so $lib/libfdk-aac.so.2; do
    test -e "$f" || { echo "missing $f"; exit 1; }
done

echo "--- dependencies"
missing=$(ldd /usr/bin/$p | grep "not found" || true)
test -z "$missing" || { echo "unresolved libraries:"; echo "$missing"; exit 1; }

echo "--- decoders"
python3 - <<"PY"
import ctypes as c, glob
fits = []
for path in sorted(glob.glob("/usr/lib/cosmic-ext-telescope/libtelescope_hevc-*.so")):
    try: library = c.CDLL(path)
    except OSError: continue
    library.telescope_hevc_open.restype = c.c_void_p
    library.telescope_hevc_open.argtypes = [c.c_uint32, c.c_uint32]
    # 3 is decoding without a graphics card.
    if library.telescope_hevc_open(3, 2): fits.append(path)
print("picture:", fits)
assert len(fits) == 1
sound = c.CDLL("/usr/lib/cosmic-ext-telescope/libfdk-aac.so.2")
sound.aacDecoder_Open.restype = c.c_void_p
handle = c.c_void_p(sound.aacDecoder_Open(0, 1))
config = (c.c_ubyte * 6)(0xf8, 0xe6, 0x51, 0x32, 0xe0, 0)
at, length = c.pointer(config), c.c_uint(6)
answer = sound.aacDecoder_ConfigRaw(handle, c.byref(at), c.byref(length))
print("sound: answer", answer)
assert answer == 0
PY

echo "--- purge"
apt-get purge -y "$p*" > /dev/null 2>&1
if [ -e "$lib" ]; then echo "left behind:"; ls -l "$lib"; exit 1; fi
while read -r f; do
    if [ -f "$f" ] || [ -L "$f" ]; then echo "left behind: $f"; exit 1; fi
done < /tmp/files
echo "OK $(sed -n "s/^PRETTY_NAME=//p" /etc/os-release)"
'
