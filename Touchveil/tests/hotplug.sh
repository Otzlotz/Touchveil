#!/usr/bin/env bash
# Monitor hotplug test of touchveil-overlay in a headless Sway (no GPU, no input devices).
#
#   tests/hotplug.sh [path/to/touchveil-overlay]   (default: target/debug/touchveil-overlay)
#
# Needs sway (1.9 or later: `create_output`, `output … unplug`) and python3. A small
# listener on the socket stands in for the daemon. Checks that the overlay
#   1. waits for a monitor that is plugged in later,
#   2. starts over after its monitor was unplugged and waits for it again,
#   3. stays with its monitor after a restart instead of moving to the only one left,
#   4. takes one of several monitors when none is configured.
set -euo pipefail

cd "$(dirname "$0")/.."
BIN=$(realpath "${1:-target/debug/touchveil-overlay}")
[ -x "$BIN" ] || { echo "not found: $BIN (cargo build -p touchveil-overlay)"; exit 1; }

WORK=$(mktemp -d)
export XDG_RUNTIME_DIR="$WORK/run"
mkdir -m 700 "$XDG_RUNTIME_DIR"
export XDG_STATE_HOME="$WORK/state"  # the log
unset WAYLAND_DISPLAY SWAYSOCK HYPRLAND_INSTANCE_SIGNATURE DBUS_SESSION_BUS_ADDRESS
SOCK="$XDG_RUNTIME_DIR/touchveil.sock"
OVERLAY_PID=""

cleanup() {
    if [ -n "$OVERLAY_PID" ]; then kill "$OVERLAY_PID" 2>/dev/null || true; fi
    jobs -p | xargs -r kill 2>/dev/null || true
    wait 2>/dev/null || true
    rm -rf "$WORK"
}
trap cleanup EXIT

fail() {
    echo "FAIL: $*"
    echo "--- overlay log"
    grep -v -i -e egl -e mesa -e '^$' "$WORK/overlay.log" || true
    exit 1
}

# Waits up to 10 s until the overlay log contains the line pattern $1.
expect() {
    for _ in $(seq 100); do
        grep -q -- "$1" "$WORK/overlay.log" 2>/dev/null && return 0
        sleep 0.1
    done
    fail "expected \"$1\" in the overlay log"
}

outputs() { swaymsg -t get_outputs | grep -o '"name": "[^"]*"' | cut -d'"' -f4 | sort; }

# Plugs in a new output and prints its name (Sway counts HEADLESS-N up, never reuses one).
plug() {
    local before
    before=$(outputs)
    swaymsg -q create_output
    comm -13 <(echo "$before") <(outputs)
}

start_overlay() {
    : >"$WORK/overlay.log"
    "$BIN" --socket "$SOCK" "$@" >"$WORK/overlay.log" 2>&1 &
    OVERLAY_PID=$!
}

stop_overlay() {
    kill "$OVERLAY_PID" 2>/dev/null || true
    wait "$OVERLAY_PID" 2>/dev/null || true
    OVERLAY_PID=""
}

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

python3 -I -c '
import socket, sys
s = socket.socket(socket.AF_UNIX)
s.bind(sys.argv[1])
s.listen(8)
conns = []
while True:
    conns.append(s.accept()[0])
' "$SOCK" &

# 1. Waits for a monitor that is not there yet.
LATER="HEADLESS-$(($(outputs | wc -l) + 1))"
start_overlay --monitor "$LATER"
expect "Waiting until it is plugged in"
[ "$(plug)" = "$LATER" ] || fail "Sway did not name the new output $LATER"
expect "^Monitor: $LATER"
expect "^connected:"
echo "ok: waits for a monitor plugged in later"

# 2. Unplugged: starts over and waits again.
swaymsg -q output "$LATER" unplug
expect "Monitor $LATER is gone, starting over."
expect "\"$LATER\" does not exist.*Waiting until it is plugged in"
kill -0 "$OVERLAY_PID" || fail "overlay exited instead of waiting"
echo "ok: starts over after unplug and waits"
stop_overlay

# 3. Without --monitor: the only monitor is taken; after it is unplugged the overlay must
# not move to another monitor that is the only one left.
for o in $(outputs); do swaymsg -q output "$o" unplug; done
TOUCH=$(plug)
start_overlay
expect "^Monitor: $TOUCH"
expect "^connected:"
OTHER=$(plug)
swaymsg -q output "$TOUCH" unplug
expect "Monitor $TOUCH is gone, starting over."
expect "\"$TOUCH\" does not exist.*Waiting until it is plugged in"
grep -q "^Monitor: $OTHER" "$WORK/overlay.log" && fail "overlay moved to $OTHER"
echo "ok: stays with its monitor after a restart"

stop_overlay

# 4. Several monitors and none configured: one is taken (Sway's have no size and are not
# built in, so as a guess), and it stays a guess after a restart.
plug >/dev/null
start_overlay
expect "Cannot tell which one is the touchscreen, using the first"
expect "^connected:"
FIRST=$(sed -n 's/^Monitor: //p' "$WORK/overlay.log")
swaymsg -q output "$FIRST" unplug
expect "Monitor $FIRST is gone, starting over."
expect "\"$FIRST\" does not exist.*Waiting until it is plugged in"
tr '\0' ' ' < "/proc/$OVERLAY_PID/cmdline" | grep -q -- "--guessed-monitor $FIRST" \
    || fail "the guess was not kept as one"
echo "ok: several monitors without a choice"

# The restart goes on in the same log.
LOG="$XDG_STATE_HOME/touchveil/overlay.log"
for text in "Monitor: $FIRST" "\"$FIRST\" does not exist"; do
    grep -q "$text" "$LOG" || fail "the log does not go on after a restart"
done
echo "ok: one log across the restart"

echo "hotplug: all passed"
