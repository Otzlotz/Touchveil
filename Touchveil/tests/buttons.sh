#!/usr/bin/env bash
# Button look and switch widget test of touchveil-overlay in a headless Sway (no GPU, no
# input devices).
#
#   tests/buttons.sh [path/to/touchveil-overlay] [screenshot dir]
#
# A small Python daemon on the socket opens the overlay and sends taps; grim takes
# pictures, and Python with Pillow looks at the colors of the tiles. Checks that
#   1. a toggle that is on takes the accent color, one that is off does not,
#   2. a switch marks the case that its `state` command prints, and the default case
#      when nothing matches,
#   3. tapping a segment runs its command and moves the mark there,
#   4. a switch without `state` starts at `initial` and remembers the tapped case,
#   5. icons (a path, a name in the icon theme) are drawn above or left of the label, a
#      missing one leaves the label, and `font_size` changes the size of one label.
# With a screenshot dir, the pictures of every step are kept there.

# Box coordinates ($(seg …)) are split into words on purpose.
# shellcheck disable=SC2046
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

# Average color of box $2..$5 in picture $1, as "r g b".
avg() {
    python3 -I - "$SHOTS/$1.png" "$2" "$3" "$4" "$5" <<'EOF'
import sys
from PIL import Image
im = Image.open(sys.argv[1]).convert("RGB")
x0, y0, x1, y1 = (int(v) for v in sys.argv[2:6])
px = [im.getpixel((x, y)) for y in range(y0, y1) for x in range(x0, x1)]
print(*(sum(p[i] for p in px) // len(px) for i in range(3)))
EOF
}

# Fails unless the average color of a box is blue-ish (the accent, #4d9fff, mixed in).
bluish() {
    local r g b
    read -r r g b < <(avg "$1" "$2" "$3" "$4" "$5")
    [ $((b - r)) -gt 40 ] || fail "$1: box $2 $3 $4 $5 is not blue ($r $g $b)"
}
grey() {
    local r g b
    read -r r g b < <(avg "$1" "$2" "$3" "$4" "$5")
    [ $((b - r)) -lt 25 ] || fail "$1: box $2 $3 $4 $5 is not grey ($r $g $b)"
}

STATE="$WORK/profile"
PICKED="$WORK/picked"
echo balanced >"$STATE"
cat >"$CFG" <<EOF
[overlay]
edge_hint = "off"
size = 0.5
[theme]
accent = "#4d9fff"
[grid]
columns = 2
rows = 5

[[widget]]
type = "button"
label = "Plain"
exec = "true"
col = 1
row = 1

[[widget]]
type = "toggle"
label = "On"
on = "true"
off = "true"
state = "echo on"
col = 2
row = 1

[[widget]]
type = "toggle"
label = "Off"
on = "true"
off = "true"
state = "echo off"
col = 1
row = 2

[[widget]]
type = "toggle"
label = "On, no indicator"
on = "true"
off = "true"
state = "echo on"
indicator = false
col = 2
row = 2

[[widget]]
type = "switch"
label = "Profile"
state = "cat $STATE"
col = 1
row = 3
w = 2
cases = [
  { value = "power-saver", label = "Saver",    exec = "echo power-saver >$STATE" },
  { value = "balanced",    label = "Balanced", exec = "echo balanced >$STATE" },
  { value = "perf*",       label = "Max",      exec = "echo performance >$STATE", accent = "#ff6b6b" },
  { default = true,        label = "?" },
]

[[widget]]
type = "switch"
label = "Without state"
initial = "B"
col = 1
row = 4
w = 2
h = 2
cases = [
  { label = "A", exec = "echo A >$PICKED" },
  { label = "B", exec = "echo B >$PICKED" },
  { label = "C", exec = "echo C >$PICKED" },
  { label = "D", exec = "echo D >$PICKED" },
  { label = "E", exec = "echo E >$PICKED" },
]
EOF

# Icons: a red picture in the home directory, a green one in an icon theme.
THEME="$WORK/data/icons/hicolor/scalable/actions"
mkdir -p "$WORK/home" "$THEME"
python3 -I -c 'import sys
from PIL import Image
Image.new("RGB", (64, 64), (255, 0, 0)).save(sys.argv[1])' "$WORK/home/red.png"
echo '<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24"><rect width="24" height="24" fill="#00ff00"/></svg>' \
    >"$THEME/test-green.svg"

HOME="$WORK/home" XDG_DATA_HOME="$WORK/data" \
    "$BIN" --socket "$SOCK" --config "$CFG" >"$WORK/overlay.log" 2>&1 &
expect_in "$WORK/overlay.log" "^connected:"
send open
sleep 1
shot buttons-1-open
# The tiles: two columns of 290 px from x 664 and 966; rows of 125 px from y 102.
bluish buttons-1-open 1000 190 1150 220
grey buttons-1-open 700 330 850 355
bluish buttons-1-open 1000 330 1200 355
echo "ok: toggles that are on take the accent color, off ones stay grey"

# The profile switch: four segments of 98 px from x 856, at y 415..462.
seg() { echo $((856 + 98 * $1 + 20)) 450 $((856 + 98 * $1 + 78)) 458; }
bluish buttons-1-open $(seg 1)
grey buttons-1-open $(seg 0)
echo "ok: the switch marks the case its state command prints"

reopen() { send close; sleep 0.5; send open; sleep 1; }
echo performance >"$STATE"
reopen
shot buttons-2-max
read -r r _ b < <(avg buttons-2-max $(seg 2))
[ $((r - b)) -gt 40 ] || fail "the case with its own accent is not red ($r $b)"
echo "ok: a pattern matches (perf*) and the case shows its own accent"

echo "something else" >"$STATE"
reopen
shot buttons-3-default
bluish buttons-3-default $(seg 3)
echo "ok: the default case is marked when nothing matches"

# Tap "Saver": its command runs and the state is read again.
tap 0.7070 0.5488
shot buttons-4-tapped
[ "$(cat "$STATE")" = "power-saver" ] || fail "tapping Saver did not run its command"
bluish buttons-4-tapped $(seg 0)
grey buttons-4-tapped $(seg 3)
echo "ok: tapping a segment runs its command and marks it"

# The switch without state: B at first, then the tapped D stays after reopening.
# Five segments of 115 px from x 672, at y 638..686.
seg5() { echo $((672 + 115 * $1 + 20)) 672 $((672 + 115 * $1 + 95)) 680; }
bluish buttons-1-open $(seg5 1)
tap 0.8398 0.8275
[ "$(cat "$PICKED")" = "D" ] || fail "tapping D did not run its command"
reopen
shot buttons-5-remembered
bluish buttons-5-remembered $(seg5 3)
grey buttons-5-remembered $(seg5 1)
echo "ok: a switch without state starts at initial and remembers the tapped case"

# Tile $1 (column) $2 (row) of the grid below as a box: 290 x 125 px.
tile() { echo $((664 + 302 * ($1 - 1))) $((102 + 137 * ($2 - 1))) $((954 + 302 * ($1 - 1))) $((227 + 137 * ($2 - 1))); }
# Pixels of a kind (red, green, text) in tile $3 $4 of picture $1: "count left top right
# bottom", relative to the tile.
find_px() {
    python3 -I - "$SHOTS/$1.png" "$2" $(tile "$3" "$4") <<'EOF'
import sys
from PIL import Image
kinds = {
    "red": lambda r, g, b: r > 200 and g < 40 and b < 40,
    "green": lambda r, g, b: g > 200 and r < 40 and b < 40,
    "text": lambda r, g, b: min(r, g, b) > 190,
}
im = Image.open(sys.argv[1]).convert("RGB").crop([int(v) for v in sys.argv[3:7]])
hit = kinds[sys.argv[2]]
px = [(x, y) for y in range(im.height) for x in range(im.width) if hit(*im.getpixel((x, y)))]
xs, ys = [p[0] for p in px] or [0], [p[1] for p in px] or [0]
print(len(px), min(xs), min(ys), max(xs), max(ys))
EOF
}

cat >"$CFG" <<EOF
[overlay]
edge_hint = "off"
size = 0.5
[grid]
columns = 2
rows = 5
$(
    n=0
    while IFS='|' read -r type label more; do
        printf '[[widget]]\ntype = "%s"\nlabel = "%s"\ncol = %d\nrow = %d\n' \
            "$type" "$label" $((n % 2 + 1)) $((n / 2 + 1))
        if [ "$type" = toggle ]; then printf 'on = "true"\noff = "true"\n'; else echo 'exec = "true"'; fi
        printf '%b\n' "$more"
        n=$((n + 1))
    done <<'WIDGETS'
button|Red|icon = "~/red.png"
button||icon = "test-green"
toggle|Toggle|icon = "test-green"
button|Fallback|icon = "no-such-icon"
button|Size|font_size = 44
button|Size|
button||icon = "~/red.png"\nconfirm = true
button||icon = "no-such-icon"
button||icon = "~/red.png"\nicon_color = "#00ff00"
toggle|Tint|icon = "test-green"\nicon_color = "#ff0000"
WIDGETS
)
EOF
reopen
shot buttons-6-icons
read -r n left top right bottom < <(find_px buttons-6-icons red 1 1)
[ "$n" -gt 1000 ] || fail "the icon from a path is not drawn ($n)"
[[ $(((left + right) / 2)) -gt 135 && $(((left + right) / 2)) -lt 155 ]] || fail "the icon is not centered"
[[ $((right - left - bottom + top)) -ge -2 && $((right - left - bottom + top)) -le 2 ]] || fail "the icon is stretched"
read -r n _ text_top _ _ < <(find_px buttons-6-icons text 1 1)
[[ "$n" -gt 20 && "$text_top" -gt "$bottom" ]] || fail "the label is not below the icon"
with_label=$((bottom - top))
read -r n _ top _ bottom < <(find_px buttons-6-icons green 2 1)
[ "$n" -gt 1000 ] || fail "the icon from the theme is not drawn ($n)"
[ $((bottom - top)) -gt $((with_label + 10)) ] || fail "an icon without a label does not use the room"
[[ $(((top + bottom) / 2)) -gt 57 && $(((top + bottom) / 2)) -lt 67 ]] || fail "an icon without a label is not centered"
read -r n _ _ right _ < <(find_px buttons-6-icons green 1 2)
read -r t left _ _ _ < <(find_px buttons-6-icons text 1 2)
[[ "$n" -gt 200 && "$t" -gt 20 && "$left" -gt "$right" ]] || fail "the toggle's icon is not left of its label"
for want in "green 1 5" "red 2 5"; do
    # shellcheck disable=SC2086
    read -r n _ < <(find_px buttons-6-icons $want)
    [ "$n" -gt 200 ] || fail "icon_color does not color the icon ($want)"
done
echo "ok: icons from a path and the icon theme, above the label or left of it"

read -r n _ < <(find_px buttons-6-icons text 2 2)
[ "$n" -gt 50 ] || fail "a missing icon hides the label"
read -r n _ < <(find_px buttons-6-icons text 2 4)
[ "$n" -gt 50 ] || fail "a missing icon without a label leaves an empty tile"
expect_in "$WORK/overlay.log" 'icon = "no-such-icon": not found'
[ "$(grep -c 'no-such-icon' "$WORK/overlay.log")" = 1 ] || fail "a missing icon is logged more than once"
echo "ok: a missing icon is logged once and the label stays"

read -r _ left _ right _ < <(find_px buttons-6-icons text 1 3)
big=$((right - left))
read -r _ left _ right _ < <(find_px buttons-6-icons text 2 3)
[ "$big" -gt $(((right - left) * 17 / 10)) ] || fail "font_size does not enlarge the label"
read -r n _ < <(find_px buttons-6-icons text 1 4)
[ "$n" = 0 ] || fail "an icon without a label shows text"
tap 0.632 0.7187
shot buttons-7-confirm
read -r n _ < <(find_px buttons-7-confirm text 1 4)
[ "$n" -gt 50 ] || fail "an icon that waits for the second tap does not say so"
echo "ok: font_size of one label, an icon says when it waits for the second tap"
echo "all button tests passed"
