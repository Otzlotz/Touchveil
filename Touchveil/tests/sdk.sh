#!/usr/bin/env bash
# SDK test (crates/sdk): the Rust example, the C++ example, the C# and Java examples
# (bindings/) and the OpenGL example (a GPU surface), all built on libtouchveil, as touch
# apps in front of touchveil-overlay. A private PipeWire, the
# overlay in a headless Sway (no GPU, no input devices).
#
#   tests/sdk.sh [path/to/touchveil-overlay] [screenshot dir]
#
# Needs the library, the Rust example and touchveil-check built: `cargo build
# -p touchveil-sdk --lib --examples --bins` (without --lib, libtouchveil.so is missing), and
# a C++ compiler (the test builds the C++ ones against target/debug/libtouchveil.so; the
# OpenGL one also needs libEGL and libGLESv2, and runs on Mesa's software renderer with
# memory files standing in for GPU buffers, TOUCHVEIL_SDK_DMABUF=memfd). The C# example
# needs the .NET 8 SDK (dotnet), the Java one Java 22 or later (javac and java from
# $JAVA_HOME or PATH); without them they are skipped, unless SDK_BINDINGS=require.
# A small Python daemon on the socket sends the touches. Checks for each example that
#   1. it asks to be shown (the overlay opens with the box) and Show shows its picture,
#   2. it hears hello with the picture's size and shown,
#   3. one finger and two fingers reach it as events,
#   4. its buttons (Color, the toggle Dim) are drawn over its picture: a tap presses
#      one, a finger on a button and one on the picture at once each reach their own,
#      a finger sliding off cancels the press, and no finger on a button reaches the
#      picture (not the OpenGL example, it has no buttons),
#   5. the panel gesture cancels its fingers and Leave app in the panel makes it hear hidden,
#   6. when it quits, its stream goes away.
# Before them, the connection test touchveil-check: --quick without and with the
# overlay, then the whole check with the touches it asks for.
# The OpenGL example runs twice: with the overlay taking shared memory (the SDK copies
# its GPU buffers) and, after a restart with `[streams] dmabuf = true`, taking its GPU
# buffers as DMA-BUF.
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
    for f in "$WORK"/Check.log "$WORK"/Rusty.log "$WORK"/Cpp.log "$WORK"/CSharp.log "$WORK"/Java.log "$WORK"/Gl.log "$WORK"/GlDma.log; do
        [ -f "$f" ] && { echo "--- $(basename "$f")"; tail -8 "$f"; grep -m3 -A3 "panicked" "$f" || true; }
    done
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

# Waits up to 10 s until file $1 has at least $2 lines matching $3.
expect_count() {
    for _ in $(seq 100); do
        [ "$(grep -c -- "$3" "$1" 2>/dev/null || true)" -ge "$2" ] && return 0
        sleep 0.1
    done
    fail "expected $2 times \"$3\" in $(basename "$1"), found $(grep -c -- "$3" "$1" || true)"
}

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
log = open(sys.argv[3], "w", buffering=1)
conn = None
def read(c):
    for line in c.makefile():
        log.write(line)
def accept():
    # The overlay connects again after a restart.
    global conn
    while True:
        conn = s.accept()[0]
        threading.Thread(target=read, args=(conn,), daemon=True).start()
threading.Thread(target=accept, daemon=True).start()
while True:
    with open(sys.argv[2]) as cmds:
        for line in cmds:
            if conn is not None:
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


RUST_PAINT=$(realpath target/debug/examples/paint)
[ -x "$RUST_PAINT" ] || { echo "not found: $RUST_PAINT (cargo build -p touchveil-sdk --examples)"; exit 1; }
CPP_PAINT="$WORK/paint-cpp"
"${CXX:-c++}" -std=c++17 -O2 -Wall -Wextra -Werror -I crates/sdk/include \
    crates/sdk/examples/cpp/paint.cpp -L target/debug -ltouchveil \
    -Wl,-rpath,"$PWD/target/debug" -o "$CPP_PAINT" || fail "the C++ example does not build"
GL_PAINT="$WORK/gl-paint"
"${CXX:-c++}" -std=c++17 -O2 -Wall -Wextra -Werror -I crates/sdk/include \
    crates/sdk/examples/cpp/gl_paint.cpp -L target/debug -ltouchveil -lEGL -lGLESv2 \
    -Wl,-rpath,"$PWD/target/debug" -o "$GL_PAINT" || fail "the OpenGL example does not build"

# The C# and Java examples, if their tools are there.
CS_PAINT='' JAVA_PAINT=''
if command -v dotnet >/dev/null; then
    export DOTNET_CLI_TELEMETRY_OPTOUT=1 DOTNET_NOLOGO=1
    dotnet build crates/sdk/bindings/csharp/Paint -c Release -o "$WORK/cs" >"$WORK/cs-build.log" 2>&1 ||
        { cat "$WORK/cs-build.log"; fail "the C# example does not build"; }
    CS_PAINT="$WORK/cs/Paint.dll"
fi
JAVA_BIN=${JAVA_HOME:+$JAVA_HOME/bin/}
JAVA_MAJOR=$("${JAVA_BIN}javac" -version 2>&1 | sed -n 's/^javac \([0-9]*\).*/\1/p' || true)
if [ "${JAVA_MAJOR:-0}" -ge 22 ]; then
    "${JAVA_BIN}javac" -Xlint:all,-restricted -Werror -d "$WORK/java" \
        crates/sdk/bindings/java/src/touchveil/*.java crates/sdk/bindings/java/examples/Paint.java \
        >"$WORK/java-build.log" 2>&1 || { cat "$WORK/java-build.log"; fail "the Java example does not build"; }
    JAVA_PAINT="$WORK/java"
fi
if [ "${SDK_BINDINGS:-}" = require ] && { [ -z "$CS_PAINT" ] || [ -z "$JAVA_PAINT" ]; }; then
    fail "SDK_BINDINGS=require, but dotnet or Java 22+ is missing"
fi

start_overlay() {
    "$BIN" --socket "$SOCK" --config "$WORK/config.toml" >"$WORK/overlay.log" 2>&1 &
    OVERLAY=$!
    expect_in "$WORK/overlay.log" "^connected:"
}
# The connection test, --quick, without Touchveil: it must say so and fail.
CHECK=$(realpath target/debug/touchveil-check)
[ -x "$CHECK" ] || { echo "not found: $CHECK (cargo build -p touchveil-sdk --bins)"; exit 1; }
if "$CHECK" --quick >"$WORK/check-quick-off.log" 2>&1; then
    fail "touchveil-check --quick passed without Touchveil: $(cat "$WORK/check-quick-off.log")"
fi
grep -q "^\[FAIL\] Touchveil's overlay" "$WORK/check-quick-off.log" ||
    fail "touchveil-check --quick: no overlay failure: $(cat "$WORK/check-quick-off.log")"
grep -q "^\[ ok \] PipeWire runs$" "$WORK/check-quick-off.log" ||
    fail "touchveil-check --quick: PipeWire not found: $(cat "$WORK/check-quick-off.log")"
echo "ok: touchveil-check --quick fails without Touchveil and says why"

start_overlay

# With Touchveil (the daemon is the Python stand-in, so only a warning about it).
"$CHECK" --quick >"$WORK/check-quick.log" 2>&1 ||
    fail "touchveil-check --quick failed: $(cat "$WORK/check-quick.log")"
grep -q "^\[ ok \] PipeWire runs, and Touchveil watches it for streams$" "$WORK/check-quick.log" ||
    fail "touchveil-check --quick: Touchveil not seen on PipeWire: $(cat "$WORK/check-quick.log")"
echo "ok: touchveil-check --quick passes with Touchveil running"

# The whole check, with the touches it asks for. Its picture is 1280x720 at y 40, so
# a point y on the picture is at (40 + 720 y) / 800 on the screen.
"$CHECK" --timeout 20 >"$WORK/Check.log" 2>&1 &
CHECK_PID=$!
expect_count "$WORK/daemon.log" 1 "^open$"
send open
sleep 0.5
tap "$SHOW_X" "$SHOW_Y"
expect_in "$WORK/Check.log" "^\[ ok \] Touchveil shows the picture and is connected: protocol version 3, 1280x720"
tap 0.5 0.3
expect_in "$WORK/Check.log" "hit no ring"
for ring in "0.1 0.185" "0.9 0.185" "0.9 0.815" "0.1 0.815"; do
    if [ "$ring" = "0.9 0.815" ]; then shot check-1-rings; fi
    # shellcheck disable=SC2086
    tap $ring
done
expect_in "$WORK/Check.log" "^\[ ok \] Touches arrive where they should"
sleep 0.3
shot check-2-button
tap 0.5 0.5
expect_in "$WORK/Check.log" "^\[ ok \] Buttons work"
wait "$CHECK_PID" || fail "touchveil-check failed: $(cat "$WORK/Check.log")"
grep -q "^All checks passed.$" "$WORK/Check.log" || fail "touchveil-check: $(cat "$WORK/Check.log")"
send close
sleep 0.3
OPENS=1
echo "ok: touchveil-check: shown, connected (protocol 3), four rings, button"

# Where the examples' buttons are (normalized; the picture is 1280x720 at y 40).
COLOR_X=0.895 COLOR_Y=0.149 DIM_Y=0.311

# Runs one example ($1: name for the logs, $2...: the program) through steps 1 to 6;
# $OPENS is the number of "open" the daemon has seen before.
run_example() {
    local name=$1 log="$WORK/$1.log"
    shift
    "$@" --ask --title "$name" >"$log" 2>&1 &
    local pid=$!
    expect_in "$log" "^open $name$"
    OPENS=$((OPENS + 1))
    expect_count "$WORK/daemon.log" "$OPENS" "^open$"
    send open
    sleep 0.5
    shot "$name-1-box"
    tap "$SHOW_X" "$SHOW_Y"
    expect_in "$log" "^shown$"
    grep -q "^hello 1280 720$" "$log" || fail "$name: wrong hello: $(cat "$log")"
    [ -n "${NO_BUTTONS:-}" ] || grep -q "^protocol 3$" "$log" || fail "$name: wrong protocol: $(cat "$log")"
    [ "$(grep -c "^shown$" "$log")" = 1 ] || fail "$name: shown more than once: $(cat "$log")"
    grep -q "^hello 0 0$" "$log" && fail "$name: hello without a size"
    expect_picture 300 200 680 400
    if [ -n "${GL_HOOK:-}" ]; then "$GL_HOOK" "$name"; fi
    send "down 0 0.5 0.5"
    expect_in "$log" "^down 0 0.500 0.500$"
    send "move 0 0.25 0.5"
    send "up 0"
    expect_in "$log" "^up 0$"
    grep -q "^move 0 0.250 0.500$" "$log" || fail "$name: wrong move: $(cat "$log")"
    printf '%s\n' "down 1 0.4 0.5" "down 2 0.6 0.5" >"$CMDS"
    sleep 0.3
    shot "$name-2-fingers"
    expect_in "$log" "^down 2 0.600 0.500$"
    grep -q "^down 1 0.400 0.500$" "$log" || fail "$name: finger 1 missing: $(cat "$log")"
    printf '%s\n' "up 1" "up 2" >"$CMDS"
    expect_in "$log" "^up 2$"
    echo "ok: $name asks, is shown, hears hello and shown, gets one and two fingers"

    if [ -z "${NO_BUTTONS:-}" ]; then
        tap "$COLOR_X" "$COLOR_Y"
        expect_in "$log" "^button 1 up$"
        grep -q "^button 1 down$" "$log" || fail "$name: no button 1 down: $(cat "$log")"
        # A finger on Dim and one on the picture at once.
        printf '%s\n' "down 6 $COLOR_X $DIM_Y" "down 7 0.3 0.6" >"$CMDS"
        sleep 0.3
        printf '%s\n' "up 6" "up 7" >"$CMDS"
        expect_in "$log" "^button 2 toggle 1$"
        expect_in "$log" "^up 7$"
        grep -q "^down 7 0.300 0.611$" "$log" || fail "$name: finger 7 missing: $(cat "$log")"
        sleep 0.3
        shot "$name-3-buttons"
        # Sliding off Color: no press.
        send "down 8 $COLOR_X $COLOR_Y"
        send "move 8 0.7 0.5"
        send "up 8"
        expect_in "$log" "^button 1 cancel$"
        [ "$(grep -c "^button 1 up$" "$log")" = 1 ] || fail "$name: slid off, still pressed: $(cat "$log")"
        grep -E -q "^(down|move|up) [568]( |$)" "$log" && fail "$name: a finger on a button reached the picture"
        echo "ok: $name: its buttons are pressed, toggled and cancelled, the picture gets the other fingers"
    fi

    printf '%s\n' "down 3 0.99 0.4" "down 4 0.99 0.6" >"$CMDS"
    sleep 0.2
    for x in 0.96 0.93 0.9 0.87; do
        printf '%s\n' "move 3 $x 0.4" "move 4 $x 0.6" >"$CMDS"
        sleep 0.1
    done
    printf '%s\n' "up 3" "up 4" >"$CMDS"
    grep -q "^hidden$" "$log" && fail "$name: the panel over the app hid it"
    sleep 0.5
    tap 0.55 0.07 # Leave app
    expect_in "$log" "^hidden$"
    for f in 3 4; do
        grep -q "^cancel $f$" "$log" || fail "$name: finger $f not cancelled: $(cat "$log")"
    done
    echo "ok: $name: the panel gesture cancels its fingers, Leave app hides it"

    kill "$pid"
    wait "$pid" 2>/dev/null || true
    for _ in $(seq 100); do
        pw-cli ls Node 2>/dev/null | grep -q "node.description = \"$name\"" || break
        sleep 0.1
    done
    pw-cli ls Node 2>/dev/null | grep -q "node.description = \"$name\"" &&
        fail "$name: its stream stayed after it quit"
    send close
    sleep 0.3
    echo "ok: $name quits, its stream goes away"
}

# The negotiated format of the stream named $1: "dmabuf" (with a modifier) or "memory".
stream_format() {
    pw-dump 2>/dev/null | python3 -I -c '
import json, sys
objs = json.load(sys.stdin)
node = next((o["id"] for o in objs if o.get("type", "").endswith(":Node")
             and o["info"]["props"].get("node.description") == sys.argv[1]), None)
for o in objs:
    if o.get("type", "").endswith(":Port") and o["info"]["props"].get("node.id") == node:
        for f in o["info"].get("params", {}).get("Format", []):
            print("dmabuf" if "modifier" in f else "memory")
' "$1"
}

run_example Rusty "$RUST_PAINT"
run_example Cpp "$CPP_PAINT"
if [ -n "$CS_PAINT" ]; then
    LD_LIBRARY_PATH="$PWD/target/debug" run_example CSharp dotnet "$CS_PAINT"
else
    echo "skipped: C# example (no dotnet)"
fi
if [ -n "$JAVA_PAINT" ]; then
    run_example Java "${JAVA_BIN}java" --enable-native-access=ALL-UNNAMED \
        -Djava.library.path="$PWD/target/debug" -cp "$JAVA_PAINT" Paint
else
    echo "skipped: Java example (no Java 22 or later)"
fi

# The OpenGL example; while it is shown, $1 is the format it must be sent in.
GL_FORMAT=
gl_check() {
    local f
    f=$(stream_format "$1" | head -n1)
    [ "$f" = "$GL_FORMAT" ] || fail "$1: sent as \"$f\", expected $GL_FORMAT"
    grep -i "falling back\|cannot\|unsupported" "$WORK/overlay.log" && fail "$1: the overlay refused its buffers"
    echo "ok: $1 is sent as $f"
}
export TOUCHVEIL_SDK_DMABUF=memfd
GL_FORMAT=memory
NO_BUTTONS=1 GL_HOOK=gl_check run_example Gl "$GL_PAINT"
kill "$OVERLAY"
wait "$OVERLAY" 2>/dev/null || true
printf '%s\n' '[streams]' 'columns = 2' 'dmabuf = true' >"$WORK/streams.toml"
sed -i '/^\[streams\]$/,/^columns = 2$/d' "$WORK/config.toml"
cat "$WORK/streams.toml" >>"$WORK/config.toml"
start_overlay
GL_FORMAT=dmabuf
NO_BUTTONS=1 GL_HOOK=gl_check run_example GlDma "$GL_PAINT"
echo "all SDK tests passed"
