#!/usr/bin/env bash
# Volume test of touchveil-overlay: a private PipeWire and WirePlumber with a silent
# output (null sink) and GStreamer test tones as apps, the overlay in a headless Sway
# (no GPU, no input devices), on a 1280x800 screen.
#
#   tests/volume.sh [path/to/touchveil-overlay] [screenshot dir]
#
# A small Python daemon on the socket sends the touches. Checks that
#   1. the overlay is not connected to PipeWire while closed,
#   2. a `volume` widget in master mode sets the default output where it is touched,
#   3. a `volume` widget opens the panel: the default output on top, a column per app,
#   4. dragging the wide slider and an app's column changes their volume (relative to
#      where the finger came down), a double tap sets 100 %, the mute button mutes,
#   5. an app that starts gets a column and one that ends loses it,
#   6. ✕ goes back to the panel, and closing disconnects from PipeWire.
# With a screenshot dir, grim saves a picture of every step there.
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
    tail -n 5 "$WORK"/gst-*.log 2>/dev/null || true
    echo "--- wpctl status"
    wpctl status 2>&1 | sed -n '/^Audio/,/^Video/p' || true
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

send() { echo "$*" >"$CMDS"; sleep 0.1; }

# Normalized coordinates of pixel x y on the 1280x800 screen.
at() { python3 -I -c 'import sys; print(f"{int(sys.argv[1]) / 1280:.4f} {int(sys.argv[2]) / 800:.4f}")' "$1" "$2"; }

tap() { send "down 0 $(at "$1" "$2")"; send "up 0"; sleep 0.4; }

# A finger from x1 y1 to x2 y2 in ten steps.
drag() {
    send "down 0 $(at "$1" "$2")"
    for i in $(seq 1 10); do
        send "move 0 $(at $(($1 + ($3 - $1) * i / 10)) $(($2 + ($4 - $2) * i / 10)))"
    done
    send "up 0"
    sleep 0.6
}

shot() { if [ -n "$SHOTS" ]; then grim -o HEADLESS-1 "$SHOTS/$1.png"; fi; }

# PipeWire's id of the node whose property $1 is $2.
node_id() {
    pw-dump 2>/dev/null | python3 -I -c '
import json, sys
for o in json.load(sys.stdin):
    props = (o.get("info") or {}).get("props") or {}
    if o.get("type", "").endswith(":Node") and props.get(sys.argv[1]) == sys.argv[2]:
        print(o["id"])
        break
' "$1" "$2"
}

# Volume of node $1 as wpctl prints it ("0.50" or "0.50 [MUTED]").
volume() { wpctl get-volume "$1" | sed 's/^Volume: //'; }

# Waits up to 5 s until the volume of node $1 lies between $2 and $3 (and, with a
# fourth argument "muted" or "unmuted", is muted or not).
expect_volume() {
    local v
    for _ in $(seq 50); do
        v=$(volume "$1")
        if python3 -I -c '
import sys
v, lo, hi, want = sys.argv[1], float(sys.argv[2]), float(sys.argv[3]), sys.argv[4]
n = float(v.split()[0])
muted = "MUTED" in v
ok = lo <= n <= hi and (want == "" or (want == "muted") == muted)
sys.exit(0 if ok else 1)
' "$v" "$2" "$3" "${4:-}"; then
            return 0
        fi
        sleep 0.1
    done
    fail "volume of node $1 is $v, expected $2 to $3 ${4:-}"
}

# Number of the overlay's connections to PipeWire.
clients() { pw-cli ls Client 2>/dev/null | grep -c 'application.name = "touchveil-overlay"' || true; }

expect_clients() {
    for _ in $(seq 100); do
        [ "$(clients)" = "$1" ] && return 0
        sleep 0.1
    done
    fail "expected $1 PipeWire connections of the overlay, found $(clients)"
}

# --- PipeWire, WirePlumber (needs a session bus), a silent output and two apps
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

pw-cli create-node adapter '{ factory.name = support.null-audio-sink node.name = test-speakers
    node.description = "Test Speakers" media.class = Audio/Sink audio.position = [ FL FR ]
    object.linger = true }' >/dev/null
for _ in $(seq 100); do
    SINK=$(node_id node.name test-speakers)
    [ -n "$SINK" ] && break
    sleep 0.1
done
[ -n "$SINK" ] || fail "no null sink"
wpctl set-default "$SINK"
wpctl set-volume "$SINK" 0.5

# An app playing a quiet tone: name $1, what it plays $2.
app() {
    gst-launch-1.0 -q audiotestsrc is-live=true volume=0.01 ! audioconvert ! \
        pipewiresink "stream-properties=p,application.name=$1,media.name=$2" \
        >"$WORK/gst-$1.log" 2>&1 &
    APP_PID=$!
}
app Alpha "Song"
app Beta "Radio"
for _ in $(seq 100); do
    ALPHA=$(node_id application.name Alpha)
    BETA=$(node_id application.name Beta)
    [ -n "$ALPHA" ] && [ -n "$BETA" ] && break
    sleep 0.1
done
if [ -z "$ALPHA" ] || [ -z "$BETA" ]; then fail "the test apps do not play"; fi
expect_volume "$ALPHA" 0.99 1.01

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

# Panel from the right, half the width, no header: the master slider on top, the button
# below. Font and padding fixed, so the places in the volume panel are known:
#   ✕ row 20..84, panel area from y 100 (x 16..1264), the default output's band
#   y 100..184 with its slider x 304..1056; app columns 130 wide, 20 apart, centered:
#   two of them at x 500..630 and 650..780, sliders y 356..712 (centers x 565, 715),
#   mute buttons y 722..774.
cat >"$WORK/config.toml" <<'EOF'
[overlay]
monitor = "HEADLESS-1"
edge_hint = "off"
title = ""
close_button = false
edit_button = false
size = 0.5
[theme]
font_size = 20
padding = 20
gap = 20
[grid]
columns = 1
rows = 2
# Without asking touch apps: that keeps a PipeWire connection of its own (listing only)
# while closed, and this test counts the volume panel's connections.
[streams]
ask = false
[[widget]]
type = "volume"
mode = "master"
label = "Volume"
col = 1
row = 1
[[widget]]
type = "volume"
label = "Mixer"
col = 1
row = 2
EOF

"$BIN" --socket "$SOCK" --config "$WORK/config.toml" >"$WORK/overlay.log" 2>&1 &
expect_in "$WORK/overlay.log" "^connected:"
sleep 0.5

# 1. Closed: no connection to PipeWire.
[ "$(clients)" = 0 ] || fail "connected to PipeWire while closed"
echo "ok: not connected to PipeWire while closed"

# 2. The master slider (panel x 660..1260) follows the default output and sets it.
send open
expect_clients 1
sleep 0.5
shot 1-panel
tap 810 200
expect_volume "$SINK" 0.22 0.28
shot 2-master-set
echo "ok: the master slider sets the default output ($(volume "$SINK"))"

# 3. The volume panel.
tap 960 600
sleep 0.8
shot 3-volume-panel
expect_clients 1
echo "ok: the volume panel opens"

# 4. Wide slider: 376 px to the right is +50 % (752 px for 100 %).
drag 500 142 876 142
expect_volume "$SINK" 0.70 0.80
# Alpha's column: 178 px down is -50 % (356 px for 100 %).
drag 565 400 565 578
expect_volume "$ALPHA" 0.45 0.55
expect_volume "$BETA" 0.99 1.01
shot 4-dragged
# A double tap sets 100 %.
send "down 0 $(at 565 500)"; send "up 0"; send "down 0 $(at 565 500)"; send "up 0"
expect_volume "$ALPHA" 0.99 1.01
# A tap on the slider alone does not change it.
tap 715 650
sleep 0.4
expect_volume "$BETA" 0.99 1.01
# Mute and unmute Beta.
tap 715 748
expect_volume "$BETA" 0.99 1.01 muted
shot 5-muted
tap 715 748
expect_volume "$BETA" 0.99 1.01 unmuted
echo "ok: sliders move relative to the finger, double tap sets 100 %, mute works"

# 5. A third app gets a column (the columns move to make room), and loses it again.
app Gamma "Podcast"
for _ in $(seq 100); do
    GAMMA=$(node_id application.name Gamma)
    [ -n "$GAMMA" ] && break
    sleep 0.1
done
[ -n "$GAMMA" ] || fail "the third app does not play"
sleep 0.6
shot 6-three-apps
# Three columns: x 425..555, 575..705, 725..855; Gamma's slider is the third.
drag 790 400 790 578
expect_volume "$GAMMA" 0.45 0.55
kill "$APP_PID"
sleep 0.8
# Two columns again: Beta's slider is back at x 715.
drag 715 400 715 489
expect_volume "$BETA" 0.70 0.80
echo "ok: apps that start or end come and go"

# 6. ✕ (x 1132..1260, y 20..84) goes back to the panel; closing disconnects.
tap 1200 52
sleep 0.4
shot 7-back
tap 810 200
expect_volume "$SINK" 0.22 0.28
send close
expect_clients 0
echo "ok: ✕ goes back to the panel, closing disconnects from PipeWire"
