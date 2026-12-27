#!/usr/bin/env bash
# Graph widget test of touchveil-overlay in a headless Sway (no GPU, no input devices).
#
#   tests/graphs.sh [path/to/touchveil-overlay] [screenshot dir]
#
# A small Python daemon on the socket opens and closes the overlay; grim takes pictures,
# and Python with Pillow looks for the colors of the lines in them. Checks that
#   1. commands do not run while the overlay is closed,
#   2. built-in sources (cpu, mem) are sampled while it is closed, so their lines are
#      there at once when it opens,
#   3. a command line runs while the overlay is open and its values are drawn,
#   4. a line whose command fails becomes a warning card,
#   5. commands stop when the overlay closes.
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

# Pixels of color $2 (r,g,b, each within 40) in box $3..$6 of picture $1.
count() {
    python3 -I - "$SHOTS/$1.png" "$2" "$3" "$4" "$5" "$6" <<'EOF'
import sys
from PIL import Image
im = Image.open(sys.argv[1]).convert("RGB")
want = [int(v) for v in sys.argv[2].split(",")]
x0, y0, x1, y1 = (int(v) for v in sys.argv[3:7])
n = 0
for y in range(y0, y1):
    for x in range(x0, x1):
        p = im.getpixel((x, y))
        if all(abs(a - b) <= 40 for a, b in zip(p, want)):
            n += 1
print(n)
EOF
}

# Fails unless picture $1 has at least $3 pixels of color $2 in box $4..$7.
has() {
    local n
    n=$(count "$1" "$2" "$4" "$5" "$6" "$7")
    [ "$n" -ge "$3" ] || fail "$1: only $n pixels of $2 in $4 $5 $6 $7 (want $3)"
}

COUNTER="$WORK/counter"
cat >"$CFG" <<EOF
[overlay]
edge_hint = "off"
size = 0.5
[theme]
accent = "#4d9fff"
[grid]
columns = 2
rows = 4
[warnings]
dismiss = "swipe"

# Top half: CPU and memory, built in.
[[widget]]
type = "graph"
label = "System"
col = 1
row = 1
w = 2
h = 2
interval_ms = 300
history = 10
series = [
  { source = "cpu", label = "CPU" },
  { source = "mem", label = "RAM", color = "#ff9f43" },
]

# Bottom left: a command that counts up by 10 on every run.
[[widget]]
type = "graph"
label = "Counter"
col = 1
row = 3
h = 2
interval_ms = 300
history = 5
max = 100
series = [
  { exec = "n=\$(cat $COUNTER 2>/dev/null || echo 0); echo \$(( (n + 10) % 100 )) >$COUNTER; echo \$n", color = "#2ecc71" },
]

# Bottom right: a command that fails.
[[widget]]
type = "graph"
label = "Broken"
col = 2
row = 3
h = 2
interval_ms = 300
series = [ { exec = "exit 3", label = "nothing" } ]
EOF

"$BIN" --socket "$SOCK" --config "$CFG" >"$WORK/overlay.log" 2>&1 &
expect_in "$WORK/overlay.log" "^connected:"
# Closed for a while: built-in sources sample, commands do not.
sleep 2
[ -e "$COUNTER" ] && fail "the command ran while the overlay was closed"
echo "ok: commands do not run while the overlay is closed"

send open
sleep 0.7
shot graphs-1-opened
# The panel is the right half; the system graph is its top half.
has graphs-1-opened 77,159,255 40 640 0 1280 400
has graphs-1-opened 255,159,67 40 640 0 1280 400
echo "ok: built-in sources show their history as soon as the overlay opens"

sleep 2.5
[ -e "$COUNTER" ] || fail "the command did not run while the overlay was open"
shot graphs-2-running
has graphs-2-running 46,204,113 60 640 400 960 800
echo "ok: a command line is sampled and drawn while open"

# The failing command: a warning card after three samples.
n=$(yellow graphs-2-running 0 0 "$W" "$H" | cut -d' ' -f1)
[ "$n" -gt 50 ] || fail "no warning card for the failing command ($n yellow pixels)"
echo "ok: a failing command shows a warning card"

send close
sleep 1
n=$(cat "$COUNTER")
sleep 1.5
[ "$(cat "$COUNTER")" = "$n" ] || fail "the command kept running after the overlay closed"
echo "ok: the command stops when the overlay closes"
echo "all graph tests passed"
