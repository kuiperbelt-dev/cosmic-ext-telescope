# Tests and tools never need a display or a session bus.
clean-env := 'env -u WAYLAND_DISPLAY -u DISPLAY -u DBUS_SESSION_BUS_ADDRESS'

name := 'cosmic-ext-telescope'
appid := 'dev.kuiperbelt.Telescope'
rootdir := ''
prefix := '/usr'
base-dir := absolute_path(clean(rootdir / prefix))
bin-src := env('CARGO_TARGET_DIR', 'target') / 'release' / name
mac-src := env('CARGO_TARGET_DIR', 'target') / 'release' / 'libtelescope_hevc.so'
# Where the app looks for it.
mac-dst := '/usr/lib' / name / 'libtelescope_hevc.so'
bin-dst := base-dir / 'bin' / name
desktop-dst := base-dir / 'share' / 'applications' / (appid + '.desktop')
metainfo-dst := base-dir / 'share' / 'metainfo' / (appid + '.metainfo.xml')
man-dst := base-dir / 'share' / 'man' / 'man1' / (name + '.1')
icon-dst := base-dir / 'share' / 'icons' / 'hicolor' / 'scalable' / 'apps' / (appid + '.svg')

default: build-release

build-release *args:
    cargo build --release -p {{name}} {{args}}

# The decoder for the Mac's fast mode; needs FFmpeg's development files.
build-mac *args:
    cargo build --release -p telescope-hevc {{args}}

install-mac:
    install -Dm0644 {{mac-src}} {{absolute_path(clean(rootdir / mac-dst))}}

# The libraries of tools/build-hevc.sh, one for each version of FFmpeg.
install-mac-all:
    install -Dm0644 -t {{absolute_path(clean(rootdir / '/usr/lib' / name))}} target/hevc/*.so

# A Mac's sound: the source of libfdk-aac, which the package compiles on the computer it is installed on.
install-mac-sound:
    tools/fdk-aac.sh target/fdk-aac.tar.gz
    install -Dm0644 target/fdk-aac.tar.gz {{absolute_path(clean(rootdir / '/usr/share' / name / 'fdk-aac.tar.gz'))}}
    install -Dm0755 tools/build-mac-sound {{absolute_path(clean(rootdir / '/usr/lib' / name / 'build-mac-sound'))}}

install:
    install -Dm0755 {{bin-src}} {{bin-dst}}
    install -Dm0644 res/{{appid}}.desktop {{desktop-dst}}
    install -Dm0644 res/{{appid}}.metainfo.xml {{metainfo-dst}}
    install -Dm0644 res/{{name}}.1 {{man-dst}}
    install -Dm0644 res/{{appid}}.svg {{icon-dst}}

uninstall:
    rm -f {{bin-dst}} {{desktop-dst}} {{metainfo-dst}} {{man-dst}} {{icon-dst}}

test *args:
    {{clean-env}} cargo test {{args}}

# The Mac's fast mode against a stand-in, in a network of its own; needs FFmpeg's development files and ffmpeg.
test-mac *args:
    cargo build -p telescope-hevc
    {{clean-env}} cargo test -p telescope-mac --features stand-in {{args}}

check:
    cargo fmt --check
    cargo clippy --all-targets -- -D warnings

check-mac:
    cargo clippy -p telescope-hevc -p telescope-mac --all-targets --features telescope-mac/stand-in -- -D warnings

# Pictures of the window's states with made-up computers, in a virtual desktop.
shots out='target/shots' +states='main':
    cargo build -p {{name}}
    tools/screenshots.sh {{out}} {{states}}
