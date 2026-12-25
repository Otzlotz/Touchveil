#!/usr/bin/env bash
# Touch apps test of touchveil-overlay: a private PipeWire with a GStreamer sender that
# calls itself a touch app (touchveil.mode=app, touchveil.show=ask, protocol version 2)
# and a plain stream, the overlay in a headless Sway (no GPU, no input devices).
#
#   tests/touchapps.sh [path/to/touchveil-overlay] [screenshot dir]
#
# A small Python daemon on the socket sends the touches; a Python listener stands in for
# the touch app's program. Checks that
#   1. a touch app that asks to be shown makes the closed overlay open and shows the box,
#      and "Not now" closes the overlay again,
#   2. "Show" shows it fullscreen without buttons: the program hears hello and shown,
#      one finger reaches it at once and two fingers both reach it (no zoom),
#   3. the panel gesture takes the fingers back (cancel) and lays the panel over the app,
#      which keeps running (no hidden): a tap next to the panel only closes the panel,
#      "Leave app" leaves the app for the panel (hidden),
#   4. the "touchapps" widget lists only the touch app, the "streams" widget only the
#      plain stream,
#   5. "Always show" writes [streams] always_show, and the next time it is shown without
#      asking.
#   6. widgets of [[streams.overlay]] lie over the app: a button runs its command, a
#      toggle switches, a button with send presses the app's button, and fingers on
#      them do not reach the app while fingers next to them still do.
#   7. one finger up from the bottom edge opens the switcher (the app stays shown): a tap next to the bar goes back to the app, another app's card
#      shows that app (the first hears hidden), a sideways move scrolls, "Screen" closes
#      the overlay, and the touchapps widget brings the app back.
#   8. the scratchpad and the mirror gesture work over an app too, and leave it.
#   9. with the overlay closed, the switcher comes alone over the screen: it follows the
#      gesture, "Screen" closes, an app's card shows the app, and the panel is back after.
#   10. the tray's entries work over an app too, and leave it (it hears hidden).
#   11. the panel over an app: a button in it works and does not reach the app, one that
#      closes and pushing the panel away close only the panel, a widget with a view of its
#      own leaves the app, the panel stays when the app ends; panel_outside = "app" passes
#      fingers next to it on; panel = "leave" leaves the app at once.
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
export XDG_STATE_HOME="$WORK/state" XDG_CONFIG_HOME="$WORK/config" XDG_DATA_HOME="$WORK/data"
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


# Where the box's buttons are (normalized, for 1280x800 with the config below).
SHOW_X=0.692 SHOW_Y=0.616
ALWAYS_X=0.5 ALWAYS_Y=0.616
NOT_NOW_X=0.308 NOT_NOW_Y=0.616

# Waits up to 10 s until file $1 has at least $2 lines matching $3.
expect_count() {
    for _ in $(seq 100); do
        [ "$(grep -c -- "$3" "$1" 2>/dev/null || true)" -ge "$2" ] && return 0
        sleep 0.1
    done
    fail "expected $2 times \"$3\" in $(basename "$1"), found $(grep -c -- "$3" "$1" || true)"
}

# The touch app's program: logs every line, one connection after the other.
APP_SOCK="$WORK/game.sock"
APP_LOG="$WORK/game.log"
ATLAS_SOCK="$WORK/atlas.sock"
ATLAS_LOG="$WORK/atlas.log"
listen() {
    python3 -I -c '
import socket, sys
s = socket.socket(socket.AF_UNIX)
s.bind(sys.argv[1])
s.listen(4)
log = open(sys.argv[2], "w", buffering=1)
while True:
    conn = s.accept()[0]
    for line in conn.makefile():
        log.write(line)
    log.write("-- closed\n")
' "$1" "$2" &
    touch "$2"
}
listen "$APP_SOCK" "$APP_LOG"
listen "$ATLAS_SOCK" "$ATLAS_LOG"

GAME_PROPS="p,media.class=Video/Source,node.description=Game,touchveil.mode=app"
GAME_PROPS="$GAME_PROPS,touchveil.show=ask,touchveil.input=unix:$APP_SOCK"
GAME_PROPS="$GAME_PROPS,touchveil.input.version=2"
GAME_PID=""
# (Re)starts the touch app's sender: a new PipeWire node, which asks again.
game() {
    if [ -n "$GAME_PID" ]; then
        kill "$GAME_PID"
        wait "$GAME_PID" 2>/dev/null || true
    fi
    gst-launch-1.0 -q videotestsrc is-live=true pattern=ball ! \
        video/x-raw,format=BGRx,width=640,height=360,framerate=15/1 ! \
        pipewiresink mode=provide "stream-properties=$GAME_PROPS" >"$WORK/gst-game.log" 2>&1 &
    GAME_PID=$!
}
gst-launch-1.0 -q videotestsrc is-live=true pattern=smpte ! \
    video/x-raw,format=BGRx,width=640,height=360,framerate=15/1 ! \
    pipewiresink mode=provide \
    "stream-properties=p,media.class=Video/Source,node.description=Plain" \
    >"$WORK/gst-plain.log" 2>&1 &
for _ in $(seq 100); do
    pw-cli ls Node 2>/dev/null | grep -q 'node.description = "Plain"' && break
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

# Stand-in for the daemon: passes the lines of the command pipe on to the overlay and
# logs what the overlay asks for.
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
touch "$WORK/daemon.log"

# Panel from the right, half the width: touch apps on top, streams below.
cat >"$WORK/config.toml" <<'EOF'
[gesture]
edge = "right"
fingers = 2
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
[[widget]]
type = "touchapps"
label = "Touch apps"
col = 1
row = 1
[[widget]]
type = "streams"
label = "Streams"
col = 1
row = 2
EOF

"$BIN" --socket "$SOCK" --config "$WORK/config.toml" >"$WORK/overlay.log" 2>&1 &
OVERLAY_PID=$!
expect_in "$WORK/overlay.log" "^connected:"

# 1. The touch app appears and asks: the overlay asks the daemon to open.
game
expect_count "$WORK/daemon.log" 1 "^open$"
send open
sleep 0.5
shot 1-box
# Not now: the overlay closes again.
tap "$NOT_NOW_X" "$NOT_NOW_Y"
expect_count "$WORK/daemon.log" 1 "^close$"
send close
[ -s "$APP_LOG" ] && fail "the program heard something before it was shown: $(cat "$APP_LOG")"
echo "ok: a touch app that asks opens the overlay with the box, Not now closes it"

# 2. Again (a new node asks again), this time Show.
game
expect_count "$WORK/daemon.log" 2 "^open$"
send open
sleep 0.5
tap "$SHOW_X" "$SHOW_Y"
expect_in "$APP_LOG" "^shown$"
grep -q "^hello 2 1280 720$" "$APP_LOG" || fail "wrong hello: $(cat "$APP_LOG")"
expect_picture 300 200 680 400
shot 2-app
# One finger: down at once (no 60 ms wait), relative to the picture (1280x720, centred).
send "down 0 0.5 0.5"
expect_in "$APP_LOG" "^down 0 0.50000 0.50000$"
send "move 0 0.25 0.5"
send "up 0"
expect_in "$APP_LOG" "^up 0$"
grep -q "^move 0 0.25000 0.50000$" "$APP_LOG" || fail "wrong move: $(cat "$APP_LOG")"
# Two fingers at once both reach it (a pinch would zoom in a plain stream).
printf '%s\n' "down 1 0.4 0.5" "down 2 0.6 0.5" >"$CMDS"
sleep 0.2
printf '%s\n' "move 1 0.3 0.5" "move 2 0.7 0.5" >"$CMDS"
sleep 0.2
printf '%s\n' "up 1" "up 2" >"$CMDS"
expect_in "$APP_LOG" "^up 2$"
for l in "down 1 0.40000 0.50000" "down 2 0.60000 0.50000" "move 1 0.30000 0.50000" \
    "move 2 0.70000 0.50000" "up 1"; do
    grep -q "^$l$" "$APP_LOG" || fail "missing \"$l\": $(cat "$APP_LOG")"
done
grep -q "mirror-map [^o]" "$WORK/daemon.log" && fail "a touch app sent a mirror map"
echo "ok: Show shows the app, hello and shown, one and two fingers reach it at once"

# 3. Two fingers from the right edge inward: cancel, and the panel over the running app.
# The panel's margin at its inner edge has the panel's dark blue (the app is black there,
# with a white ball now and then).
panel_there() {
    grim -o HEADLESS-1 -t ppm -g "650,440 1x1" "$WORK/part.ppm"
    python3 -I -c '
import sys
r, g, b = open(sys.argv[1], "rb").read()[-3:]
sys.exit(not (r < g < b < 60))
' "$WORK/part.ppm"
}
panel_gesture() {
    printf '%s\n' "down 3 0.99 0.4" "down 4 0.99 0.6" >"$CMDS"
    sleep 0.2
    for x in 0.96 0.93 0.9 0.87; do
        printf '%s\n' "move 3 $x 0.4" "move 4 $x 0.6" >"$CMDS"
        sleep 0.1
    done
    printf '%s\n' "up 3" "up 4" >"$CMDS"
    sleep 0.5
}
panel_gesture
for f in 3 4; do
    expect_in "$APP_LOG" "^cancel $f$"
done
grep -q "^up 3$" "$APP_LOG" && fail "a cancelled finger was released too"
grep -q "^hidden$" "$APP_LOG" && fail "the panel over the app hid it"
expect_picture 300 200 300 400 # the app next to the panel
panel_there || fail "the panel is not over the app"
shot 3-panel-over
# Next to the panel: only the panel closes, and the app gets fingers again.
closes=$(grep -c "^close$" "$WORK/daemon.log")
tap 0.2 0.3
expect_picture 700 200 300 400
grep -q "^down 0 0.2" "$APP_LOG" && fail "the tap next to the panel reached the app"
send "down 8 0.75 0.5"
send "up 8"
expect_in "$APP_LOG" "^up 8$"
[ "$(grep -c "^close$" "$WORK/daemon.log")" = "$closes" ] || fail "closing the panel closed the overlay"
grep -q "^hidden$" "$APP_LOG" && fail "closing the panel hid the app"
# Leave app (top left in the panel).
panel_gesture
tap 0.55 0.07
expect_in "$APP_LOG" "^hidden$"
sleep 0.3
shot 3b-panel
echo "ok: the panel lies over the running app, a tap next to it goes back, Leave app leaves"

# 4. The lists: touch apps (top widget) has Game only, streams (bottom) Plain only.
tap 0.75 0.25
expect_connections 1
expect_picture 30 130 560 280
shot 4-touchapps
tap 0.25 0.3 # the first tile: the app again
expect_count "$APP_LOG" 2 "^shown$"
send close
expect_count "$APP_LOG" 2 "^hidden$"
send open
sleep 0.3
tap 0.75 0.75
expect_connections 1
expect_picture 30 130 560 280
shot 5-streams
send close
echo "ok: each list shows only its kind"

# 5. Always show: written into the config, next time no box.
game
expect_count "$WORK/daemon.log" 3 "^open$"
send open
sleep 0.5
tap "$ALWAYS_X" "$ALWAYS_Y"
expect_count "$APP_LOG" 3 "^shown$"
grep -q '^always_show = \["Game"\]' "$WORK/config.toml" ||
    fail "always_show not written: $(grep -A20 '^\[streams\]' "$WORK/config.toml")"
send close
game
expect_count "$WORK/daemon.log" 4 "^open$"
send open
expect_count "$APP_LOG" 4 "^shown$"
shot 6-always
send close
echo "ok: Always show is saved and shows the app without asking"

# 6. Widgets over the app (8x5 grid over the 1280x800 screen, cells 137.5 x 136).
cat >>"$WORK/config.toml" <<EOF
[[streams.overlay]]
match = "Gam*"
columns = 8
rows = 5
[[streams.overlay.widget]]
type = "button"
label = "Mark"
exec = "touch $WORK/marked"
col = 1
row = 5
[[streams.overlay.widget]]
type = "toggle"
label = "Lamp"
on = "touch $WORK/lamp"
off = "rm -f $WORK/lamp"
state = "test -e $WORK/lamp"
col = 2
row = 5
w = 2
[[streams.overlay.widget]]
type = "display"
label = "Time"
exec = "echo 12:34"
col = 7
row = 5
w = 2
[[streams.overlay.widget]]
type = "button"
label = "Map"
send = 7
col = 8
row = 1
EOF
game
expect_count "$WORK/daemon.log" 5 "^open$"
send open
expect_count "$APP_LOG" 5 "^shown$"
sleep 0.8
shot 7-overlay
tap 0.069 0.89 # Mark
for _ in $(seq 50); do [ -e "$WORK/marked" ] && break; sleep 0.1; done
[ -e "$WORK/marked" ] || fail "the overlay's button did not run its command"
tap 0.246 0.89 # Lamp
for _ in $(seq 50); do [ -e "$WORK/lamp" ] && break; sleep 0.1; done
[ -e "$WORK/lamp" ] || fail "the overlay's toggle did not switch"
tap 0.93 0.11 # Map: the app's button 7
expect_in "$APP_LOG" "^button 7 up$"
grep -q "^button 7 down$" "$APP_LOG" || fail "no button 7 down: $(cat "$APP_LOG")"
# Next to the widgets the app still gets every finger.
send "down 9 0.5 0.5"
send "up 9"
expect_in "$APP_LOG" "^up 9$"
grep -E -q "^down 0 0\.(06|24|93)" "$APP_LOG" && fail "a finger on a widget reached the app"
sleep 0.5
shot 8-overlay-used
send close
echo "ok: widgets over the app run their commands, press its button, the rest reaches it"

# 7. The switcher, with a second app. Its cards (505x284) are Screen, Atlas and Game;
# three do not fit, so with Game shown the row starts scrolled to its end.
gst-launch-1.0 -q videotestsrc is-live=true pattern=smpte ! \
    video/x-raw,format=BGRx,width=640,height=360,framerate=15/1 ! \
    pipewiresink mode=provide \
    "stream-properties=p,media.class=Video/Source,node.description=Atlas,touchveil.mode=app,touchveil.input=unix:$ATLAS_SOCK,touchveil.input.version=2" \
    >"$WORK/gst-atlas.log" 2>&1 &
for _ in $(seq 100); do
    pw-cli ls Node 2>/dev/null | grep -q 'node.description = "Atlas"' && break
    sleep 0.1
done
# One finger from the bottom edge up.
swipe_up() {
    send "down 5 0.5 0.99"
    for y in 0.96 0.92 0.88 0.84; do send "move 5 0.5 $y"; done
    send "up 5"
    sleep 0.6
}
# A fresh sender: GStreamer's sometimes stops sending when it is connected to again.
game
expect_count "$WORK/daemon.log" 6 "^open$"
send open
expect_count "$APP_LOG" 6 "^shown$"
expect_picture 300 200 680 400
hidden=$(grep -c "^hidden$" "$APP_LOG")
swipe_up
[ "$(grep -c "^hidden$" "$APP_LOG")" = "$hidden" ] || fail "the switcher alone already hid the app"
expect_picture 240 470 480 200 # Atlas' preview
expect_picture 770 470 480 200 # Game's own picture
shot 9-switcher
# Next to the bar: back to the app, which gets fingers again.
tap 0.5 0.2
send "down 6 0.5 0.4"
send "up 6"
expect_in "$APP_LOG" "^up 6$"
[ "$(grep -c "^down 0 0.5" "$APP_LOG")" = 1 ] || fail "the tap that closed the switcher reached the app"
# Atlas' card: Game is left, Atlas shown.
swipe_up
tap 0.38 0.75
expect_in "$ATLAS_LOG" "^shown$"
[ "$(grep -c "^hidden$" "$APP_LOG")" -gt "$hidden" ] || fail "the app left did not hear hidden"
# Atlas is in the middle now; drag the row to its start, then Screen.
swipe_up
send "down 7 0.3 0.75"
for x in 0.5 0.7 0.9; do send "move 7 $x 0.75"; done
send "up 7"
sleep 0.3
shot 10-switcher-scrolled
closes=$(grep -c "^close$" "$WORK/daemon.log")
tap 0.2 0.75
expect_count "$WORK/daemon.log" $((closes + 1)) "^close$"
send close
expect_in "$ATLAS_LOG" "^hidden$"
# The touchapps widget brings it back.
send open
sleep 0.3
tap 0.75 0.25
sleep 0.5
shot 11-paused
tap 0.25 0.3
expect_count "$ATLAS_LOG" 2 "^shown$"
send close
echo "ok: the switcher goes back, to another app and to the screen, and the app comes back"

# 8. Two fingers from the top: the scratchpad; from the left: the mirror (its default edge).
swaymsg -q create_output
printf '%s\n' '[mirror]' 'output = "HEADLESS-2"' >>"$WORK/config.toml"
# Two fingers from $1 $2 and $3 $4 (normalized), moved by $5 $6 in four steps.
two_fingers() {
    printf '%s\n' "down 3 $1 $2" "down 4 $3 $4" >"$CMDS"
    sleep 0.2
    for k in 1 2 3 4; do
        python3 -I -c '
import sys
x1, y1, x2, y2, dx, dy, k = map(float, sys.argv[1:])
print("move 3", x1 + dx * k, y1 + dy * k)
print("move 4", x2 + dx * k, y2 + dy * k)
' "$@" "$k" >"$CMDS"
        sleep 0.1
    done
    printf '%s\n' "up 3" "up 4" >"$CMDS"
}
# Shows Atlas, the first of the touch apps, for the ${1}th time.
atlas() {
    send open
    sleep 0.3
    tap 0.75 0.25
    tap 0.25 0.3
    expect_count "$ATLAS_LOG" "$1" "^shown$"
}
atlas 3
two_fingers 0.4 0.01 0.6 0.01 0 0.03
expect_in "$WORK/overlay.log" "^Scratchpad: "
expect_count "$ATLAS_LOG" 3 "^hidden$"
sleep 0.5
shot 12-scratchpad
send close
atlas 4
two_fingers 0.01 0.4 0.01 0.6 0.03 0
expect_in "$WORK/daemon.log" "^mirror-map HEADLESS-2 "
expect_count "$ATLAS_LOG" 4 "^hidden$"
shot 13-mirror
send close
echo "ok: the scratchpad and mirror gestures work over an app"

# 9. The daemon's switcher gesture. Its row starts with Screen, then Atlas.
send "switcher-progress 0.5"
sleep 0.4
shot 14-pulled
send "switcher-progress 1"
send "open switcher"
sleep 0.6
expect_picture 550 470 460 200 # Atlas' preview
shot 15-alone
closes=$(grep -c "^close$" "$WORK/daemon.log")
tap 0.2 0.75
expect_count "$WORK/daemon.log" $((closes + 1)) "^close$"
send close
send "open switcher"
sleep 0.6
tap 0.5 0.2 # next to the bar
expect_count "$WORK/daemon.log" $((closes + 2)) "^close$"
send close
send "open switcher"
sleep 0.6
tap 0.6 0.75
expect_count "$ATLAS_LOG" 5 "^shown$"
swipe_up # over the app: Atlas is in the middle, pushed to the start Screen is in view
send "down 7 0.3 0.75"
for x in 0.5 0.7 0.9; do send "move 7 $x 0.75"; done
send "up 7"
tap 0.2 0.75
expect_count "$WORK/daemon.log" $((closes + 3)) "^close$"
send close
expect_count "$ATLAS_LOG" 5 "^hidden$"
# Cancelled, then the panel: it is there and its widget opens the list.
send "switcher-progress 0.3"
send "switcher-progress 0"
atlas 6
send close
echo "ok: the switcher works alone over the screen"

# 10. The tray's "Open scratchpad" while an app is shown.
atlas 7
tray=("org.kde.StatusNotifierItem-$OVERLAY_PID-1" /MenuBar com.canonical.dbusmenu)
entry=$(busctl --user --json=short call -- "${tray[@]}" GetLayout iias 0 -1 0 | python3 -I -c '
import json, sys
for i in json.load(sys.stdin)["data"][1][2]:
    if i["data"][1].get("label", {}).get("data") == "Open scratchpad":
        print(i["data"][0])')
busctl --user call -- "${tray[@]}" Event isvu "$entry" clicked s "" 0
expect_count "$ATLAS_LOG" 7 "^hidden$"
send close
echo "ok: the tray leaves an app"

# 11. The panel over an app, with a button that closes and one that does not.
sed -i 's/^rows = 2$/rows = 4/' "$WORK/config.toml"
cat >>"$WORK/config.toml" <<EOF
[[widget]]
type = "button"
label = "Stay"
exec = "touch $WORK/stay"
col = 1
row = 3
[[widget]]
type = "button"
label = "Go"
exec = "touch $WORK/go"
close = true
col = 1
row = 4
EOF
# Rows of the panel: header to 0.11, then four tiles of 0.2 (centres below).
ROW1=0.23 ROW3=0.67 ROW4=0.88
wait_file() {
    for _ in $(seq 50); do [ -e "$1" ] && return 0; sleep 0.1; done
    fail "$(basename "$1") was not made"
}
game
# Always shown (step 5), so it opens by itself.
shown=$(grep -c "^shown$" "$APP_LOG")
send open
expect_count "$APP_LOG" $((shown + 1)) "^shown$"
expect_picture 300 200 680 400
hidden=$(grep -c "^hidden$" "$APP_LOG")
closes=$(grep -c "^close$" "$WORK/daemon.log")
downs=$(grep -c "^down 0 " "$APP_LOG")
panel_gesture
shot 16-over
tap 0.75 "$ROW3"
wait_file "$WORK/stay"
panel_there || fail "a button that stays closed the panel"
tap 0.75 "$ROW4"
wait_file "$WORK/go"
expect_picture 700 200 300 400
panel_gesture
send "down 0 0.75 0.99" # the panel's margin: push it back to its edge
for x in 0.82 0.9 0.98; do send "move 0 $x 0.99"; done
send "up 0"
expect_picture 700 200 300 400
[ "$(grep -c "^close$" "$WORK/daemon.log")" = "$closes" ] || fail "the panel's ways to close closed the overlay"
[ "$(grep -c "^hidden$" "$APP_LOG")" = "$hidden" ] || fail "the panel's ways to close hid the app"
[ "$(grep -c "^down 0 " "$APP_LOG")" = "$downs" ] || fail "a finger on the panel reached the app"
# A widget with a view of its own leaves the app.
panel_gesture
tap 0.75 "$ROW1"
expect_count "$APP_LOG" $((hidden + 1)) "^hidden$"
expect_picture 30 130 560 280 # the list
send close
# The app ends under the panel: the panel stays.
atlas_shown=$(grep -c "^shown$" "$ATLAS_LOG")
atlas $((atlas_shown + 1))
panel_gesture
pkill -P $$ -f "node.description=Atlas"
sleep 1
rm "$WORK/stay"
tap 0.75 "$ROW3"
wait_file "$WORK/stay"
shot 17-ended
send close
# Fingers next to the panel for the app.
sed -i 's/^\[streams\]$/[streams]\npanel_outside = "app"/' "$WORK/config.toml"
shown=$(grep -c "^shown$" "$APP_LOG")
send open
sleep 0.3
tap 0.75 "$ROW1"
tap 0.25 0.3
expect_count "$APP_LOG" $((shown + 1)) "^shown$"
expect_picture 300 200 680 400
panel_gesture
send "down 6 0.21 0.4"
send "up 6"
expect_in "$APP_LOG" "^down 6 0.21"
rm "$WORK/stay"
tap 0.75 "$ROW3"
wait_file "$WORK/stay"
send close
# And the way it was before.
sed -i 's/^panel_outside = "app"$/panel = "leave"/' "$WORK/config.toml"
hidden=$(grep -c "^hidden$" "$APP_LOG")
send open
sleep 0.3
tap 0.75 "$ROW1"
tap 0.25 0.3
expect_count "$APP_LOG" $((shown + 2)) "^shown$"
panel_gesture
expect_count "$APP_LOG" $((hidden + 1)) "^hidden$"
send close
echo "ok: buttons in the panel over an app, its ways to close, leaving, and both options"
echo "all touch app tests passed"
