#!/usr/bin/env bash
# Streams test of touchveil-overlay: a private PipeWire with GStreamer test pictures in
# several formats, the overlay in a headless Sway (no GPU, no input devices).
#
#   tests/streams.sh [path/to/touchveil-overlay] [screenshot dir]
#
# A small Python daemon on the socket sends the touches. Checks that
#   1. a stream widget in the panel shows its stream,
#   2. the list shows every stream (BGRx, YUY2, I420, MJPEG) with a live preview,
#   3. a tap shows one fullscreen and only that one stays connected, pause and a
#      three-finger swipe work,
#   3b. one finger on a stream that names a socket in `touchveil.input` reaches the
#      sending program there, two fingers only zoom,
#   4. a stream that goes away takes the fullscreen view back to the list, and closing
#      the overlay disconnects everything.
# With a screenshot dir, grim saves a picture of every step there.
# STREAMS_DMABUF=1 runs it with `[streams] dmabuf = true`: the overlay also offers GPU
# buffers (with Mesa's software renderer, no GPU needed), and the senders, which only
# have memory buffers, must still be shown.
set -euo pipefail

cd "$(dirname "$0")/.."
BIN=$(realpath "${1:-target/debug/touchveil-overlay}")
SHOTS=${2:-}
[ -x "$BIN" ] || { echo "not found: $BIN (cargo build -p touchveil-overlay)"; exit 1; }
[ -n "$SHOTS" ] && mkdir -p "$SHOTS" && SHOTS=$(realpath "$SHOTS")

WORK=$(mktemp -d)
export XDG_RUNTIME_DIR="$WORK/run"
mkdir -m 700 "$XDG_RUNTIME_DIR"
unset WAYLAND_DISPLAY SWAYSOCK HYPRLAND_INSTANCE_SIGNATURE DBUS_SESSION_BUS_ADDRESS
# PipeWire and WirePlumber keep state here; keep it out of the real home.
export XDG_STATE_HOME="$WORK/state" XDG_CONFIG_HOME="$WORK/config"
SOCK="$XDG_RUNTIME_DIR/touchveil.sock"
CMDS="$WORK/commands"

cleanup() {
    jobs -p | xargs -r kill 2>/dev/null || true
    wait 2>/dev/null || true
    rm -rf "$WORK"
}
trap cleanup EXIT

fail() {
    echo "FAIL: $*"
    echo "--- overlay log"
    grep -v -i -e egl -e mesa -e "^$" "$WORK/overlay.log" | tail -25 || true
    echo "--- PipeWire nodes"
    pw-cli ls Node 2>&1 | grep -e "node.name" -e "node.description" || true
    exit 1
}

# Waits up to 10 s until file $1 contains the line pattern $2.
expect_in() {
    for _ in $(seq 100); do
        grep -q -- "$2" "$1" 2>/dev/null && return 0
        sleep 0.1
    done
    fail "expected \"$2\" in $(basename "$1")"
}

# Number of the overlay's own stream connections in PipeWire.
connections() { pw-cli ls Node 2>/dev/null | grep -c 'node.name = "touchveil-stream"' || true; }

# Waits up to 10 s until the overlay has $1 stream connections.
expect_connections() {
    for _ in $(seq 100); do
        [ "$(connections)" = "$1" ] && return 0
        sleep 0.1
    done
    fail "expected $1 stream connections, found $(connections)"
}

send() { echo "$*" >"$CMDS"; sleep 0.15; }

# A tap at normalized x y.
tap() { send "down 0 $1 $2"; send "up 0"; sleep 0.5; }

shot() { if [ -n "$SHOTS" ]; then grim -o HEADLESS-1 "$SHOTS/$1.png"; fi; }

# Distinct colours in a part of the screen (x y w h in pixels): a picture has many,
# an empty tile or a status text few.
colours() {
    grim -o HEADLESS-1 -t ppm -g "$1,$2 ${3}x$4" "$WORK/part.ppm"
    python3 -I -c '
import sys
data = open(sys.argv[1], "rb").read()
# P6 header: magic, width, height, max, then the pixels.
fields, pos = [], 0
while len(fields) < 4:
    while data[pos:pos + 1].isspace():
        pos += 1
    start = pos
    while not data[pos:pos + 1].isspace():
        pos += 1
    fields.append(data[start:pos])
px = data[pos + 1:]
print(len({px[i:i + 3] for i in range(0, len(px), 3)}))
' "$WORK/part.ppm"
}

# Fails unless a part of the screen shows a picture (more than 100 colours).
expect_picture() {
    local n
    for _ in $(seq 50); do
        n=$(colours "$@")
        [ "$n" -gt 100 ] && return 0
        sleep 0.2
    done
    fail "no picture at $* ($n colours)"
}

# --- PipeWire with four test streams (WirePlumber needs a session bus)
dbus-daemon --session --address="unix:path=$XDG_RUNTIME_DIR/bus" --nofork --nopidfile \
    >"$WORK/dbus.log" 2>&1 &
for _ in $(seq 100); do
    [ -S "$XDG_RUNTIME_DIR/bus" ] && break
    sleep 0.1
done
export DBUS_SESSION_BUS_ADDRESS="unix:path=$XDG_RUNTIME_DIR/bus"
pipewire >"$WORK/pipewire.log" 2>&1 &
for _ in $(seq 100); do
    [ -S "$XDG_RUNTIME_DIR/pipewire-0" ] && break
    sleep 0.1
done
[ -S "$XDG_RUNTIME_DIR/pipewire-0" ] || { cat "$WORK/pipewire.log"; echo "FAIL: pipewire did not start"; exit 1; }
# No Bluetooth: its logind check fails without systemd and stops WirePlumber
# (0.4 reads the Lua file, 0.5 the conf file).
mkdir -p "$XDG_CONFIG_HOME/wireplumber/bluetooth.lua.d" "$XDG_CONFIG_HOME/wireplumber/wireplumber.conf.d"
echo 'bluez_monitor.enabled = false' >"$XDG_CONFIG_HOME/wireplumber/bluetooth.lua.d/80-off.lua"
printf '%s\n' 'wireplumber.profiles = {' '  main = {' '    monitor.bluez = disabled' \
    '    monitor.bluez-midi = disabled' '  }' '}' \
    >"$XDG_CONFIG_HOME/wireplumber/wireplumber.conf.d/90-off.conf"
wireplumber >"$WORK/wireplumber.log" 2>&1 &

source_props() { echo "stream-properties=p,media.class=Video/Source,node.description=$1$EXTRA"; }
EXTRA=""
gst() {
    local name=$1
    shift
    gst-launch-1.0 -q "$@" ! pipewiresink mode=provide "$(source_props "$name")" \
        >"$WORK/gst-$name.log" 2>&1 &
}
# Colors takes touches: a stand-in for its program logs them.
APP_SOCK="$WORK/app.sock"
APP_LOG="$WORK/app.log"
python3 -I -c '
import socket, sys
s = socket.socket(socket.AF_UNIX)
s.bind(sys.argv[1])
s.listen(1)
log = open(sys.argv[2], "w", buffering=1)
while True:
    conn = s.accept()[0]
    for line in conn.makefile():
        log.write(line)
' "$APP_SOCK" "$APP_LOG" &
touch "$APP_LOG"
EXTRA=",touchveil.input=unix:$APP_SOCK"
gst Colors videotestsrc is-live=true pattern=colors ! video/x-raw,format=BGRx,width=640,height=360,framerate=15/1
EXTRA=""
gst Zones videotestsrc is-live=true pattern=zone-plate kx2=20 ky2=20 kt=1 ! video/x-raw,format=YUY2,width=640,height=480,framerate=15/1
gst Chroma videotestsrc is-live=true pattern=chroma-zone-plate kx2=20 ky2=20 kt=1 ! video/x-raw,format=I420,width=480,height=270,framerate=15/1
gst Jpeg videotestsrc is-live=true pattern=gradient ! video/x-raw,width=640,height=360,framerate=10/1 ! jpegenc
GONE_PID=$!
for _ in $(seq 100); do
    [ "$(pw-cli ls Node 2>/dev/null | grep -c 'media.class = "Video/Source"')" = 4 ] && break
    sleep 0.1
done

# --- Sway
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

# Stand-in for the daemon: passes the lines of the command pipe on to the overlay.
mkfifo "$CMDS"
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

# Panel from the right, half the width: the list widget on top, the Colors stream below.
cat >"$WORK/config.toml" <<'EOF'
[overlay]
monitor = "HEADLESS-1"
edge_hint = "off"
title = ""
close_button = false
size = 0.5
[theme]
padding = 20
gap = 20
[grid]
columns = 1
rows = 2
[streams]
columns = 2
dmabuf = DMABUF
[[widget]]
type = "streams"
label = "Streams"
col = 1
row = 1
[[widget]]
type = "stream"
source = "Colors"
label = "Colors"
col = 1
row = 2
EOF
if [ "${STREAMS_DMABUF:-0}" = 1 ]; then DMABUF=true; else DMABUF=false; fi
sed -i "s/^dmabuf = DMABUF$/dmabuf = $DMABUF/" "$WORK/config.toml"

"$BIN" --socket "$SOCK" --config "$WORK/config.toml" >"$WORK/overlay.log" 2>&1 &
expect_in "$WORK/overlay.log" "^connected:"
[ "$(connections)" = 0 ] || fail "connected to streams while closed"

# 1. The panel: the stream widget (bottom half of the panel) shows Colors.
send open
expect_connections 1
expect_picture 680 430 560 330
shot 1-panel
echo "ok: the stream widget shows its stream"
if [ "$DMABUF" = true ]; then
    # DMA-BUF was offered (Mesa's software renderer imports it), yet the senders' memory
    # buffers are shown.
    expect_in "$WORK/overlay.log" "^Streams: DMA-BUF import on the GPU"
    echo "ok: GPU buffers offered, memory buffers still shown $(grep -o '(surfaceless.*)\|(gbm.*)' "$WORK/overlay.log" | head -1)"
fi

# 2. The list: four tiles with pictures (two columns below the ✕ row).
tap 0.75 0.25
expect_connections 4
for x in 30 660; do
    for y in 130 480; do
        expect_picture "$x" "$y" 560 280
    done
done
grep -i "unsupported\|cannot" "$WORK/overlay.log" && fail "a format was refused"
shot 2-list
echo "ok: the list shows BGRx, YUY2, I420 and MJPEG streams with previews"

# 3. Tap the first tile: fullscreen, only that stream stays connected.
tap 0.25 0.3
expect_connections 1
expect_picture 300 200 680 400
shot 3-live
# Pause: the connection ends, the last frame stays.
tap 0.766 0.071
expect_connections 0
expect_picture 300 200 680 400
shot 4-paused
tap 0.766 0.071
expect_connections 1
# Three fingers swipe left: the next stream.
send "down 0 0.6 0.5"
send "down 1 0.65 0.5"
send "down 2 0.7 0.5"
for x in 0.55 0.5 0.45 0.4 0.35; do
    send "move 0 $x 0.5"
    send "move 1 $(python3 -c "print($x + 0.05)") 0.5"
    send "move 2 $(python3 -c "print($x + 0.1)") 0.5"
done
send "up 0"
send "up 1"
send "up 2"
expect_connections 1
expect_picture 300 200 680 400
shot 5-next
grep -q "mirror-map [^o]" "$WORK/daemon.log" && fail "a stream sent a mirror map (touches would reach a monitor)"
echo "ok: fullscreen, pause and swipe work"

# 3b. Now Colors (it takes touches) is shown. One finger drags: its program gets the
# finger relative to the picture (640x360 fills the width, centred).
[ -s "$APP_LOG" ] && fail "touches reached the program before any finger was on its stream"
send "down 5 0.5 0.5"
send "move 5 0.75 0.5"
send "up 5"
expect_in "$APP_LOG" "^up 5$"
grep -q "^down 5 0.50000 0.50000$" "$APP_LOG" || fail "wrong down: $(cat "$APP_LOG")"
grep -q "^move 5 0.75000 0.50000$" "$APP_LOG" || fail "wrong move: $(cat "$APP_LOG")"
# Two fingers at once: a pinch, nothing for the program.
lines=$(wc -l <"$APP_LOG")
printf '%s\n' "down 6 0.45 0.5" "down 7 0.55 0.5" >"$CMDS"
sleep 0.2
for d in 0.1 0.15 0.2; do
    printf '%s\n' "move 6 $(python3 -c "print(0.5 - $d)") 0.5" "move 7 $(python3 -c "print(0.5 + $d)") 0.5" >"$CMDS"
    sleep 0.15
done
printf '%s\n' "up 6" "up 7" >"$CMDS"
sleep 0.5
[ "$(wc -l <"$APP_LOG")" = "$lines" ] || fail "a pinch reached the program: $(tail -n +$((lines + 1)) "$APP_LOG")"
shot 5b-zoomed
echo "ok: one finger reaches the stream's program, two fingers zoom"

# 4. Show the MJPEG stream (bottom left), then stop it: back to the list with three.
tap 0.605 0.066 # ← back to the list
expect_connections 4
tap 0.25 0.75
expect_connections 1
kill "$GONE_PID"
expect_connections 3
shot 6-gone
send close
expect_connections 0
echo "ok: a stream that goes away leads back to the list, closing disconnects"
echo "all stream tests passed"
