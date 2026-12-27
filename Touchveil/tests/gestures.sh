#!/usr/bin/env bash
# Custom gesture test of touchveil-overlay in a headless Sway (no GPU, no input devices).
#
#   tests/gestures.sh [path/to/touchveil-overlay] [screenshot dir]
#
# A small Python daemon on the socket stands in for touchveil-daemon: it logs what the
# overlay sends and passes on "gesture <index> <step>" lines. Checks that
#   1. the overlay sends the shapes of the usable [[gestures]] on connect, leaves out a
#      bad one and says why,
#   2. "gesture 0 0" runs that gesture's exec and shows the hint in the middle,
#   3. the hint goes away by itself,
#   4. repeats run the command again and count in the hint,
#   5. feedback = false runs without a hint,
#   6. a config change sends the new shapes.
# With a screenshot dir, the pictures of every step are kept there.
set -euo pipefail

cd "$(dirname "$0")/.."
BIN=$(realpath "${1:-target/debug/touchveil-overlay}")
SHOTS=${2:-}
[ -x "$BIN" ] || { echo "not found: $BIN (cargo build -p touchveil-overlay)"; exit 1; }
python3 -I -c 'import PIL' 2>/dev/null || { echo "needs python3 with Pillow"; exit 1; }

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
FIRED="$WORK/fired"
W=1280
H=800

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
    echo "--- daemon log"
    cat "$WORK/daemon.log" || true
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
shot() { grim -o HEADLESS-1 "$SHOTS/$1.png"; }

# Pixels of the accent color (#4d9fff) in the middle of picture $1.
accent() {
    python3 -I - "$SHOTS/$1.png" <<'EOF'
import sys
from PIL import Image
im = Image.open(sys.argv[1]).convert("RGB")
w, h = im.size
n = 0
for y in range(int(h * 0.3), int(h * 0.55)):
    for x in range(int(w * 0.2), int(w * 0.8)):
        r, g, b = im.getpixel((x, y))
        if abs(r - 0x4d) < 40 and abs(g - 0x9f) < 40 and b > 200:
            n += 1
print(n)
EOF
}
hint() {
    local n
    n=$(accent "$1")
    case $2 in
        yes) [ "$n" -gt 30 ] || fail "$1: no hint in the middle" ;;
        no) [ "$n" -le 30 ] || fail "$1: a hint ($n accent pixels) in the middle" ;;
    esac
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
swaymsg -q output HEADLESS-1 resolution ${W}x${H}
# Something behind the overlay, so the hint can be seen against it.
swaymsg -q output HEADLESS-1 background '#303030' solid_color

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

cat >"$CFG" <<EOF
[overlay]
edge_hint = "off"

[[gestures]]
direction = "left"
exec = "echo left >>$FIRED"
label = "Next workspace"

[[gestures]]
kind = "edge"
edge = "left"
fingers = 1
direction = "up"
repeat = 0.05
exec = "echo up >>$FIRED"
label = "Brighter"

[[gestures]]
kind = "swipe"
fingers = 2
direction = "down"
exec = "echo never"

[[gestures]]
kind = "tap"
fingers = 4
exec = "echo tap >>$FIRED"
feedback = false
EOF
"$BIN" --socket "$SOCK" --config "$CFG" >"$WORK/overlay.log" 2>&1 &
expect_in "$WORK/overlay.log" "^connected:"

# 1. The shapes of the three usable gestures, the bad one named in the log.
expect_in "$WORK/daemon.log" "^gestures 60 swipe,3,left,"
line=$(grep "^gestures" "$WORK/daemon.log" | tail -n1)
[ "$(wc -w <<<"$line")" -eq 5 ] || fail "expected three shapes: $line"
grep -q "edge,1,up,left,0.1500,500,0.0500" <<<"$line" || fail "edge shape: $line"
grep -q "tap,4," <<<"$line" || fail "tap shape: $line"
expect_in "$WORK/overlay.log" "\[\[gestures\]\] #3: fingers: 3 to 10"
echo "ok: the usable gestures go to the daemon, the bad one is off with a reason"

# 2. The daemon recognized the first one: its command runs, the hint shows.
sleep 0.5
shot 0-before
hint 0-before no
send "gesture 0 0"
sleep 0.25
shot 1-hint
expect_in "$FIRED" "^left$"
hint 1-hint yes
echo "ok: a recognized gesture runs its command and shows the hint"

# 3. It goes by itself.
sleep 1.5
shot 2-gone
hint 2-gone no
echo "ok: the hint goes away by itself"

# 4. Repeats of the edge gesture: the command runs every step, the hint counts.
send "gesture 1 0"
send "gesture 1 1"
send "gesture 1 2"
sleep 0.25
shot 3-repeat
hint 3-repeat yes
expect_in "$FIRED" "^up$"
for _ in $(seq 30); do [ "$(grep -c '^up$' "$FIRED")" -eq 3 ] && break; sleep 0.1; done
[ "$(grep -c '^up$' "$FIRED")" -eq 3 ] || fail "expected three runs: $(cat "$FIRED")"
echo "ok: repeats run the command every step"
sleep 1.5

# 5. Without feedback: runs, no hint.
send "gesture 2 0"
sleep 0.25
shot 4-no-feedback
expect_in "$FIRED" "^tap$"
hint 4-no-feedback no
echo "ok: feedback = false runs without a hint"

# 6. A config change sends the new shapes (here: none left).
cat >"$CFG" <<EOF
[overlay]
edge_hint = "off"
EOF
touch -d "+5 seconds" "$CFG"
expect_in "$WORK/daemon.log" "^gestures 60$"
echo "ok: a config change sends the new gestures"
echo "all gesture tests passed"
