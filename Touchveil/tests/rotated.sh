#!/usr/bin/env bash
# Mirror of rotated and flipped monitors, tested in a headless Sway (no GPU, no input
# devices).
#
#   tests/rotated.sh [path/to/touchveil-overlay] [screenshot dir]
#
# The second monitor shows a wallpaper with four colored quadrants (red, green / blue,
# white). It is turned in several ways, and for each the overlay mirrors it on the first
# monitor. Checks that
#   1. the picture in the mirror is upright: every quadrant shows its color where it is
#      on the monitor (Sway hands out frames as the panel shows them),
#   2. the map sent to the daemon covers the whole monitor (touches land where shown),
#   3. a region of a rotated monitor shows only that part, in logical coordinates.
# With a screenshot dir, grim saves the mirror of every case there.
set -euo pipefail

cd "$(dirname "$0")/.."
BIN=$(realpath "${1:-target/debug/touchveil-overlay}")
SHOTS=${2:-}
[ -x "$BIN" ] || { echo "not found: $BIN (cargo build -p touchveil-overlay)"; exit 1; }
[ -n "$SHOTS" ] && mkdir -p "$SHOTS" && SHOTS=$(realpath "$SHOTS")

WORK=$(mktemp -d)
export XDG_RUNTIME_DIR="$WORK/run"
mkdir -m 700 "$XDG_RUNTIME_DIR"
export XDG_STATE_HOME="$WORK/state"  # the log
unset WAYLAND_DISPLAY SWAYSOCK HYPRLAND_INSTANCE_SIGNATURE DBUS_SESSION_BUS_ADDRESS
SOCK="$XDG_RUNTIME_DIR/touchveil.sock"
CMDS="$WORK/commands"

cleanup() {
    jobs -p | xargs -r kill 2>/dev/null || true
    wait 2>/dev/null || true
    [ -n "${KEEP:-}" ] || rm -rf "$WORK"
}
trap cleanup EXIT

fail() {
    echo "FAIL: $*"
    echo "--- overlay log"
    grep -v -i -e egl -e mesa -e '^$' "$WORK/overlay.log" || true
    exit 1
}

send() { echo "$*" >"$CMDS"; sleep 0.15; }

# The wallpaper: quadrants red, green (top), blue, white (bottom).
python3 -I - "$WORK/quadrants.png" <<'EOF'
import struct, sys, zlib
w, h = 64, 64
colors = [[(255, 0, 0), (0, 255, 0)], [(0, 0, 255), (255, 255, 255)]]
rows = b"".join(
    b"\0" + b"".join(bytes(colors[y * 2 // h][x * 2 // w]) for x in range(w))
    for y in range(h)
)
def chunk(kind, data):
    return struct.pack(">I", len(data)) + kind + data + struct.pack(">I", zlib.crc32(kind + data))
png = b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", struct.pack(">IIBBBBB", w, h, 8, 2, 0, 0, 0))
png += chunk(b"IDAT", zlib.compress(rows)) + chunk(b"IEND", b"")
open(sys.argv[1], "wb").write(png)
EOF

WLR_BACKENDS=headless WLR_RENDERER=pixman WLR_LIBINPUT_NO_DEVICES=1 \
    sway -c /dev/null >"$WORK/sway.log" 2>&1 &
for _ in $(seq 100); do
    SWAYSOCK=$(find "$XDG_RUNTIME_DIR" -maxdepth 1 -name 'sway-ipc.*' | head -n1)
    [ -n "$SWAYSOCK" ] && swaymsg -s "$SWAYSOCK" -t get_version >/dev/null 2>&1 && break
    sleep 0.1
done
[ -n "$SWAYSOCK" ] || { cat "$WORK/sway.log"; echo "FAIL: sway did not start"; exit 1; }
export SWAYSOCK
WAYLAND_DISPLAY=$(find "$XDG_RUNTIME_DIR" -maxdepth 1 -name 'wayland-*' ! -name '*.lock' -printf '%f\n' | head -n1)
export WAYLAND_DISPLAY
swaymsg -q output HEADLESS-1 resolution 1280x800
swaymsg -q create_output
swaymsg -q output HEADLESS-2 resolution 1280x720 position 1280 0
swaymsg -q output HEADLESS-2 background "$WORK/quadrants.png" stretch

mkfifo "$CMDS"

# Colors at the middle of the four quadrants of the picture, as the last mirror map
# places it on the first monitor: "r g b" per quadrant (top left, top right, bottom
# left, bottom right). Also checks that the map covers all of `target`.
quadrants() {
    local target=$1
    grim -t ppm -o HEADLESS-1 "$WORK/shot.ppm"
    python3 -I - "$WORK/shot.ppm" "$WORK/daemon.log" "$target" <<'EOF'
import sys
data = open(sys.argv[1], "rb").read()
parts = data.split(maxsplit=4)
w, h = int(parts[1]), int(parts[2])
pix = parts[4]
maps = [l.split() for l in open(sys.argv[2]) if l.startswith("mirror-map HEADLESS-2 ")]
if not maps:
    sys.exit("no mirror map")
v = [float(x) for x in maps[-1][3:]]
screen, target = v[0:4], v[4:8]
want = [float(x) for x in sys.argv[3].split(",")]
if any(abs(a - b) > 0.01 for a, b in zip(target, want)):
    sys.exit(f"map target {target}, expected {want}")
sx, sy, sw, sh = screen
out = []
for fy in (0.25, 0.75):
    for fx in (0.25, 0.75):
        x = int((sx + sw * fx) * w)
        y = int((sy + sh * fy) * h)
        p = (y * w + x) * 3
        out.append("".join("1" if c > 127 else "0" for c in pix[p:p + 3]))
print(" ".join(out))
EOF
}

# red green blue white, as bits per channel.
UPRIGHT="100 010 001 111"

# Mirrors HEADLESS-2 with transform $1 (and region $2), expects quadrants $3.
check() {
    local transform=$1 region=$2 expected=$3 target=$4 name=$5
    # Setting the wallpaper again makes Sway redraw it after the turn.
    swaymsg -q output HEADLESS-2 transform "$transform" background "$WORK/quadrants.png" stretch
    {
        echo "[overlay]"
        echo "monitor = \"HEADLESS-1\""
        echo "edge_hint = \"off\""
        echo "[mirror]"
        echo "output = \"HEADLESS-2\""
        [ -n "$region" ] && echo "region = $region"
    } >"$WORK/config.toml"
    "$BIN" --socket "$SOCK" --config "$WORK/config.toml" >"$WORK/overlay.log" 2>&1 &
    local pid=$!
    for _ in $(seq 100); do
        grep -q "^connected:" "$WORK/overlay.log" 2>/dev/null && break
        sleep 0.1
    done
    send "open mirror"
    local got=""
    for _ in $(seq 30); do
        sleep 0.3
        got=$(quadrants "$target" 2>/dev/null) || continue
        [ "$got" = "$expected" ] && break
    done
    [ -n "$SHOTS" ] && grim -o HEADLESS-1 "$SHOTS/$name.png"
    if [ "$got" != "$expected" ]; then
        quadrants "$target" || true
        fail "transform $transform: quadrants \"$got\", expected \"$expected\""
    fi
    kill "$pid"
    wait "$pid" 2>/dev/null || true
    echo "ok: transform $transform${region:+ region $region} is shown upright"
}

# Stand-in for the daemon: passes the lines of the command pipe on to the overlay. It
# serves one overlay connection, so every case starts a new one.
DAEMON=
restart_daemon() {
    [ -n "$DAEMON" ] && { kill "$DAEMON" 2>/dev/null || true; wait "$DAEMON" 2>/dev/null || true; }
    rm -f "$SOCK"
    python3 -I -c '
import socket, sys, threading
s = socket.socket(socket.AF_UNIX)
s.bind(sys.argv[1])
s.listen(1)
conn = s.accept()[0]
log = open(sys.argv[3], "w", buffering=1)
def read():
    for line in conn.makefile():
        log.write(line)
threading.Thread(target=read, daemon=True).start()
while True:
    with open(sys.argv[2]) as cmds:
        for line in cmds:
            conn.sendall(line.encode())
' "$SOCK" "$CMDS" "$WORK/daemon.log" &
    DAEMON=$!
    sleep 0.3
}

FULL="0,0,1,1"
restart_daemon
check normal "" "$UPRIGHT" "$FULL" normal
# Flipped transforms are left out: Sway's software renderer draws nothing on such
# outputs (the unit tests of upright.rs cover them).
for t in 90 180 270; do
    restart_daemon
    check "$t" "" "$UPRIGHT" "$FULL" "$t"
done
# Region: the top left quarter of the portrait monitor (720 x 1280 logical) is all red.
restart_daemon
check 90 "[0, 0, 360, 640]" "100 100 100 100" "0,0,0.5,0.5" region-90
echo "all rotation tests passed"
