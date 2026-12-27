#!/usr/bin/env bash
# Warning test of touchveil-overlay in a headless Sway (no GPU, no input devices).
#
#   tests/warnings.sh [path/to/touchveil-overlay] [screenshot dir]
#
# A small Python daemon on the socket sends the touches; grim takes pictures, and Python
# with Pillow looks for the yellow of the cards and badges in them. Checks that
#   1. a broken config shows a warning card,
#   2. pushing the card away leaves a badge in the bottom corner on the overlay's side
#      (right here),
#   3. a tap on the badge brings the card back,
#   4. with dismiss = "fade", the card fades out by itself into that badge,
#   5. a fixed config removes the warning.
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

# Yellow pixels of picture $1 in the box x0 y0 x1 y1 (pixels): prints their count and
# their center.
yellow() {
    python3 -I - "$SHOTS/$1.png" "$2" "$3" "$4" "$5" <<'EOF'
import sys
from PIL import Image
im = Image.open(sys.argv[1]).convert("RGB")
x0, y0, x1, y1 = (int(v) for v in sys.argv[2:6])
n = sx = sy = 0
for y in range(y0, y1):
    for x in range(x0, x1):
        r, g, b = im.getpixel((x, y))
        if r > 220 and 170 < g < 220 and b < 60:
            n += 1
            sx += x
            sy += y
print(n, sx // max(n, 1), sy // max(n, 1))
EOF
}

# Fails unless picture $1 has (yes) or lacks (no) yellow in the box.
has_yellow() {
    local n
    read -r n _ _ < <(yellow "$1" "$3" "$4" "$5" "$6")
    case $2 in
        yes) [ "$n" -gt 50 ] || fail "$1: no yellow in $3 $4 $5 $6" ;;
        no) [ "$n" -le 50 ] || fail "$1: yellow ($n pixels) in $3 $4 $5 $6" ;;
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

good_config() {
    cat >"$CFG" <<EOF
[overlay]
edge_hint = "off"
size = 0.3
[warnings]
dismiss = "$1"
fade_after = 1
EOF
    # The overlay notices a change by the modification time.
    touch -d "+$((++STAMP)) seconds" "$CFG"
}
broken_config() {
    echo "this is = not toml [" >>"$CFG"
    touch -d "+$((++STAMP)) seconds" "$CFG"
}
STAMP=0
reopen() { send close; sleep 0.4; send open; sleep 0.8; }

good_config swipe
"$BIN" --socket "$SOCK" --config "$CFG" >"$WORK/overlay.log" 2>&1 &
expect_in "$WORK/overlay.log" "^connected:"

# 1. A broken config: the card shows at the bottom center.
send open
sleep 0.8
shot 0-no-warning
has_yellow 0-no-warning no 0 0 $W $H
broken_config
reopen
shot 1-card
has_yellow 1-card yes 280 $((H - 300)) 1000 $H
echo "ok: a broken config shows a warning card"

# 2. Push it to the left: away, into the badge in the bottom right corner (the overlay
#    comes from the right).
y=0.95
send "down 0 0.5 $y"
for x in 0.45 0.4 0.35 0.3 0.25 0.2; do send "move 0 $x $y"; done
shot 2-dragging
send "up 0"
sleep 0.8
shot 3-badge
has_yellow 3-badge no 0 0 $((W - 70)) $H
has_yellow 3-badge no $((W - 70)) 0 $W $((H - 70))
has_yellow 3-badge yes $((W - 70)) $((H - 70)) $W $H
read -r _ bx by < <(yellow 3-badge $((W - 70)) $((H - 70)) $W $H)
echo "ok: pushed away, the badge waits in the bottom right corner at $bx,$by"

# 3. A tap on the badge brings it back.
tap "$(python3 -I -c "print($bx / $W)")" "$(python3 -I -c "print($by / $H)")"
sleep 0.4
shot 4-back
has_yellow 4-back yes 280 $((H - 300)) 1000 $H
has_yellow 4-back no $((W - 70)) $((H - 70)) $W $H
echo "ok: a tap on the badge brings the card back"

# 4. dismiss = "fade": the card fades out by itself into the badge.
good_config fade
reopen
has_yellow_none() { shot "$1"; has_yellow "$1" no 0 0 $W $H; }
has_yellow_none 5-fixed
echo "ok: a fixed config removes the warning"
broken_config
reopen
shot 6-fade-card
has_yellow 6-fade-card yes 280 $((H - 300)) 1000 $((H - 80))
sleep 2.5
shot 7-faded
has_yellow 7-faded no 280 $((H - 300)) 1000 $((H - 80))
has_yellow 7-faded yes $((W - 70)) $((H - 70)) $W $H
echo "ok: the card fades out into the badge"
echo "all warning tests passed"
