#!/usr/bin/env bash
# Test of the box that offers to update the explanations in config.toml, in a headless
# Sway (no GPU, no input devices).
#
#   tests/config-update.sh [path/to/touchveil-overlay] [screenshot dir]
#
# A small Python daemon on the socket sends the touches and answers "open" and "close".
# Checks that
#   1. a config with old explanations opens the overlay with the box after the start,
#   2. "Leave it" changes nothing and closes the overlay, and the next start does not ask,
#   3. "Update" adds the explanations, keeps the settings and the old file,
#   4. a current config and one written by hand are not asked about,
#   5. closing the overlay instead of answering counts as asked too,
#   6. without a place to remember it, the box does not appear,
#   7. --update-config does the same from the command line.
# With a screenshot dir, the pictures are kept there.
set -euo pipefail

cd "$(dirname "$0")/.."
BIN=$(realpath "${1:-target/debug/touchveil-overlay}")
SHOTS=${2:-}
[ -x "$BIN" ] || { echo "not found: $BIN (cargo build -p touchveil-overlay)"; exit 1; }

WORK=$(mktemp -d)
[ -z "$SHOTS" ] && SHOTS="$WORK/shots"
mkdir -p "$SHOTS" && SHOTS=$(realpath "$SHOTS")
export XDG_RUNTIME_DIR="$WORK/run"
mkdir -m 700 "$XDG_RUNTIME_DIR"
export XDG_STATE_HOME="$WORK/state"  # the log
unset WAYLAND_DISPLAY SWAYSOCK HYPRLAND_INSTANCE_SIGNATURE DBUS_SESSION_BUS_ADDRESS
SOCK="$XDG_RUNTIME_DIR/touchveil.sock"
CMDS="$WORK/commands"
CFG="$WORK/config.toml"
W=1280
H=800
# The buttons of the box.
LEAVE_X=0.35
UPDATE_X=0.65
BUTTON_Y=0.6

cleanup() {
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

expect_in() {
    for _ in $(seq 100); do
        grep -q -- "$2" "$1" 2>/dev/null && return 0
        sleep 0.1
    done
    fail "expected \"$2\" in $(basename "$1")"
}

send() { echo "$*" >"$CMDS"; sleep 0.1; }
tap() { send "down 0 $1 $2"; send "up 0"; sleep 0.6; }

shot() { grim -o HEADLESS-1 "$SHOTS/$1.png"; }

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
swaymsg -q output HEADLESS-1 resolution ${W}x${H}

mkfifo "$CMDS"
# Like the daemon, it opens and closes the overlay when asked. Every overlay started gets a
# connection of its own.
python3 -I -c '
import socket, sys, threading
s = socket.socket(socket.AF_UNIX)
s.bind(sys.argv[1])
s.listen(1)
log = open(sys.argv[3], "w", buffering=1)
conn = None
def serve():
    global conn
    while True:
        conn = s.accept()[0]
        for line in conn.makefile():
            log.write(line)
            if line.strip() in ("open", "close"):
                conn.sendall(line.encode())
threading.Thread(target=serve, daemon=True).start()
while True:
    with open(sys.argv[2]) as cmds:
        for line in cmds:
            conn.sendall(line.encode())
' "$SOCK" "$CMDS" "$WORK/daemon.log" &

export XDG_DATA_HOME="$WORK/data"
MARKER="$XDG_DATA_HOME/touchveil/config-update-offered"

# A config as an earlier version created it: without the newer sections.
old_config() {
    sed -e '/^# Scratchpad: /,/^# Custom gestures: /d' -e 's/^size = 0.45 /size = 0.3 /' \
        config.example.toml >"$CFG"
    rm -f "$CFG.old"
    cp "$CFG" "$WORK/before.toml"
}
start() {
    : >"$WORK/overlay.log"
    : >"$WORK/daemon.log"
    "$BIN" --socket "$SOCK" --config "$CFG" >"$WORK/overlay.log" 2>&1 &
    OVERLAY=$!
    expect_in "$WORK/overlay.log" "^connected:"
    sleep 1.5
}
stop() {
    kill "$OVERLAY"
    wait "$OVERLAY" 2>/dev/null || true
}
asked() { grep -qx open "$WORK/daemon.log"; }
unchanged() { cmp -s "$CFG" "$WORK/before.toml" && [ ! -e "$CFG.old" ]; }

# 1. and 2. "Leave it" is the left button.
old_config
start
asked || fail "the overlay did not open for the box"
[ -e "$MARKER" ] || fail "not remembered while the box is shown"
shot 1-ask
echo "ok: old explanations bring up the box after the start"
# A tap next to the box does nothing.
tap 0.05 0.05
! grep -qx close "$WORK/daemon.log" || fail "a tap next to the box closed it"
tap "$LEAVE_X" "$BUTTON_Y"
expect_in "$WORK/daemon.log" "^close$"
unchanged || fail "\"Leave it\" changed the config"
stop
start
! asked || fail "asked a second time"
stop
echo "ok: \"Leave it\" changes nothing, and the next start does not ask"

# 3. "Update" is the right button.
rm "$MARKER"
start
tap "$UPDATE_X" "$BUTTON_Y"
shot 2-updated
cmp -s "$CFG.old" "$WORK/before.toml" || fail "the old file was not kept"
grep -q '^# Scratchpad: ' "$CFG" || fail "the explanations are missing"
grep -q '^size = 0.3 ' "$CFG" || fail "a setting was lost"
python3 -I -c '
import sys, tomllib
old, new = (tomllib.load(open(p, "rb")) for p in sys.argv[1:])
filled = lambda t: {k: v for k, v in t.items() if v}
assert filled(old) == filled(new), "settings differ"
' "$WORK/before.toml" "$CFG" || fail "the settings are not the same"
tap 0.5 "$BUTTON_Y"
expect_in "$WORK/daemon.log" "^close$"
stop
start
! asked || fail "asked after the update"
stop
echo "ok: \"Update\" adds the explanations and keeps settings and old file"

# 4. Nothing to offer.
rm "$MARKER"
cp config.example.toml "$CFG"
start
! asked || fail "asked about a current config"
stop
printf '[overlay]\nsize = 0.3\n' >"$CFG"
start
! asked || fail "asked about a config written by hand"
stop
[ ! -e "$MARKER" ] || fail "remembered without asking"
echo "ok: current and handwritten configs are not asked about"

# 5. Closed without an answer.
old_config
start
asked || fail "the overlay did not open for the box"
send close
stop
start
! asked || fail "asked again after the overlay was closed"
stop
unchanged || fail "closing the overlay changed the config"
echo "ok: closing the overlay counts as asked"

# 6. A file where the folder should be.
rm -r "$XDG_DATA_HOME"
touch "$XDG_DATA_HOME"
start
! asked || fail "asked though it cannot be remembered"
expect_in "$WORK/overlay.log" "^Config update not offered: "
stop
echo "ok: no box if it cannot be remembered"

# 7. From the command line.
"$BIN" --config "$CFG" --update-config | grep -q "updated" || fail "--update-config"
cmp -s "$CFG.old" "$WORK/before.toml" || fail "--update-config did not keep the old file"
"$BIN" --config "$CFG" --update-config | grep -q "is up to date" || fail "--update-config twice"
echo "ok: --update-config"
echo "all config update tests passed"
