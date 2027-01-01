#!/usr/bin/env bash
# Pictures of the window's states with made-up computers, in a virtual desktop of its own.
#
#   tools/screenshots.sh OUTDIR STATE...      STATE is a --demo name; "main" is the plain list
#
# WIDTH, HEIGHT, THEME (dark or light), DENSITY (compact, standard, spacious), CORNERS=square and
# SCALE (a display scale such as 1.25) set how. Needs a debug build.
# The app gets a home, a runtime folder and a bus of its own.
set -euo pipefail
OUT=${1:?usage: screenshots.sh OUTDIR STATE...}
shift
mkdir -p "$OUT"
OUT=$(cd "$OUT" && pwd)
W=${WIDTH:-1080} H=${HEIGHT:-720} THEME=${THEME:-dark} DENSITY=${DENSITY:-standard}
BIN=$(readlink -f "${CARGO_TARGET_DIR:-target}/debug/cosmic-ext-telescope")
export VDESK_NAME=${VDESK_NAME:-telescope}
unset WAYLAND_DISPLAY DISPLAY DBUS_SESSION_BUS_ADDRESS

RIG=$(mktemp -d)
APP=
STARTED=
cleanup() {
    [ -n "$APP" ] && kill "$APP" 2> /dev/null || true
    # Only the desktop this run started: another run may have one of the same name.
    [ -n "$STARTED" ] && vdesk stop > /dev/null 2>&1 || true
    rm -rf "${RIG:?}"
}
trap cleanup EXIT
mkdir -p "$RIG"/{home,config,cache,data,state,run,tmp}
chmod 700 "$RIG/run"

cosmic=$RIG/config/cosmic
mkdir -p "$cosmic/com.system76.CosmicTheme.Mode/v1"
[ "$THEME" = dark ] && echo -n true > "$cosmic/com.system76.CosmicTheme.Mode/v1/is_dark" ||
    echo -n false > "$cosmic/com.system76.CosmicTheme.Mode/v1/is_dark"
case $DENSITY in
    compact) s="0 4 4 8 8 16 24 32 48 64" ;;
    spacious) s="4 8 12 16 24 32 48 64 128 160" ;;
    *) s="0 4 8 12 16 24 32 48 64 128" ;;
esac
read -r a b c d e f g h i j <<< "$s"
mkdir -p "$cosmic/com.system76.CosmicTk/v1"
for key in header_size interface_density; do
    echo "${DENSITY^}" > "$cosmic/com.system76.CosmicTk/v1/$key"
done
for theme in Dark Light; do
    for v in v1 v2; do
        mkdir -p "$cosmic/com.system76.CosmicTheme.$theme/$v"
        [ "${CORNERS:-}" != square ] ||
            echo "(radius_0: (0.0, 0.0, 0.0, 0.0), radius_xs: (2.0, 2.0, 2.0, 2.0), radius_s: (2.0, 2.0, 2.0, 2.0), radius_m: (2.0, 2.0, 2.0, 2.0), radius_l: (2.0, 2.0, 2.0, 2.0), radius_xl: (2.0, 2.0, 2.0, 2.0))" \
                > "$cosmic/com.system76.CosmicTheme.$theme/$v/corner_radii"
        echo "(space_none: $a, space_xxxs: $b, space_xxs: $c, space_xs: $d, space_s: $e, space_m: $f, space_l: $g, space_xl: $h, space_xxl: $i, space_xxxl: $j)" \
            > "$cosmic/com.system76.CosmicTheme.$theme/$v/spacing"
    done
done

vdesk start "${W}x${H}" > /dev/null
STARTED=1
if [ -n "${SCALE:-}" ]; then
    vdesk sh swaymsg "output * scale $SCALE" > /dev/null
    # What a window can use, in its own units.
    W=$(awk -v n="$W" -v s="$SCALE" 'BEGIN { printf "%d", n / s }')
    H=$(awk -v n="$H" -v s="$SCALE" 'BEGIN { printf "%d", n / s }')
fi
# A session's window alone and as large as the picture.
match='[title="^(Office PC|Studio Mac|Accounting)"]'
for command in "floating enable" "resize set $W $H" "move position 0 0"; do
    vdesk sh swaymsg "for_window $match $command" > /dev/null
done
socket=$(vdesk sh sh -c 'echo "$XDG_RUNTIME_DIR/$WAYLAND_DISPLAY"')
for state in "$@"; do
    name=$state
    [ "$state" = main ] && state=
    vdesk sh env HOME="$RIG/home" XDG_CONFIG_HOME="$RIG/config" XDG_CACHE_HOME="$RIG/cache" \
        XDG_DATA_HOME="$RIG/data" XDG_STATE_HOME="$RIG/state" XDG_RUNTIME_DIR="$RIG/run" WAYLAND_DISPLAY="$socket" \
        TMPDIR="$RIG/tmp" sh -c 'exec "$@" >> "$0" 2>&1' "$OUT/app.log" "$BIN" "--demo=$state" &
    APP=$!
    sleep "${SETTLE:-4}"
    vdesk shot "$OUT/$name-$W-$THEME-$DENSITY${SCALE:+-x$SCALE}.png"
    kill "$APP" 2> /dev/null || true
    wait "$APP" 2> /dev/null || true
    APP=
    echo "$name-$W-$THEME-$DENSITY${SCALE:+-x$SCALE}.png"
done
