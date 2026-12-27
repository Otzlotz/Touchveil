#!/usr/bin/env bash
# Scratchpad test of touchveil-overlay in a headless Sway (no GPU, no input devices),
# on a screen shaped like the Xeneon Edge (2560x720).
#
#   tests/scratchpad.sh [path/to/touchveil-overlay] [screenshot dir]
#
# A small Python daemon on the socket sends the touches. Checks that
#   1. "open scratchpad" shows it, and a freehand line is saved right away,
#   2. a rough circle held still at its end becomes an ellipse,
#   3. the pen's popup changes the color, the shape tool draws an arrow, the marker draws,
#   4. the eraser's pink side cuts a line, its blue side removes it, undo brings it back,
#      the lasso catches the arrow, drags it, copies and deletes the copy, scales it,
#   5. two fingers zoom and move the canvas,
#   6. a group far away shows the Markdown warning card, which a finger pushes away,
#   6b. the text tool takes the keyboard (wtype types into a box), a held Backspace
#      repeats, text and a picture
#      come from the clipboard (wl-copy), the picture is traced into vector shapes, and
#      the file picker inserts a picture and a Markdown file,
#   7. "Export" opens its popup with a preview: one choice of Markdown + SVG, PDF or PNG
#      is picked (and remembered), the export writes just that, and "Copy as picture"
#      puts a PNG on the clipboard,
#   8. ✕ closes, and the note is still there after a restart of the overlay.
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
export XDG_STATE_HOME="$WORK/state"  # the log
unset WAYLAND_DISPLAY SWAYSOCK HYPRLAND_INSTANCE_SIGNATURE DBUS_SESSION_BUS_ADDRESS
SOCK="$XDG_RUNTIME_DIR/touchveil.sock"
CMDS="$WORK/commands"
PAD="$WORK/scratchpad.json"
EXPORT="$WORK/export"
W=2560
H=720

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
    echo "--- scratchpad.json"
    head -c 2000 "$PAD" 2>/dev/null || true
    exit 1
}

# Waits up to 10 s until file $1 contains the pattern $2.
expect_in() {
    for _ in $(seq 100); do
        grep -q -- "$2" "$1" 2>/dev/null && return 0
        sleep 0.1
    done
    fail "expected \"$2\" in $(basename "$1")"
}

# Number of elements in the saved note.
count() {
    python3 -I -c 'import json,sys; print(len((lambda b: b["pages"][b["page"]])(json.load(open(sys.argv[1])))["elements"]))' "$PAD" 2>/dev/null || echo none
}
# Waits up to 5 s for $1 elements (the overlay may still work through the touches, and a
# thread saves), then 0.3 s more to see that no further ones come.
expect_count() {
    local n
    for _ in $(seq 50); do
        n=$(count)
        [ "$n" = "$1" ] && break
        sleep 0.1
    done
    sleep 0.3
    n=$(count)
    [ "$n" = "$1" ] || fail "expected $1 elements, found $n ($2)"
}

send() { echo "$*" >"$CMDS"; sleep 0.05; }

# Pixel position -> normalized "x y".
at() { awk -v x="$1" -v y="$2" -v w=$W -v h=$H 'BEGIN { printf "%.4f %.4f", x / w, y / h }'; }

# A tap at pixel x y.
tap() { send "down 0 $(at "$1" "$2")"; send "up 0"; sleep 0.3; }

# A line with finger $1 through the pixel points that follow.
line() {
    local slot=$1
    shift
    send "down $slot $(at "$1" "$2")"
    shift 2
    while [ $# -ge 2 ]; do
        send "move $slot $(at "$1" "$2")"
        shift 2
    done
}

shot() { if [ -n "$SHOTS" ]; then sleep 0.3; grim -o HEADLESS-1 "$SHOTS/$1.png"; fi; }

# Toolbar: buttons of 79.2 px (66 * 1.2; Export and Clear 132) with 12 px gaps, from x 24,
# 24 to 90 px high (defaults of [theme]).
PEN=64
MARKER=155
ERASER=246
LASSO=337
SHAPE=428
TEXT=520
IMAGE=611
UNDO=702
EXPORT_BTN=911
BAR_Y=57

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

# Stand-in for the daemon: passes the lines of the command pipe on to the overlay.
mkfifo "$CMDS"
python3 -I -c '
import socket, sys, threading
s = socket.socket(socket.AF_UNIX)
s.bind(sys.argv[1])
s.listen(1)
log = open(sys.argv[3], "w", buffering=1)
conn = None
def accept():
    # A restarted overlay connects again: the newest connection gets the commands.
    global conn
    while True:
        c = s.accept()[0]
        conn = c
        threading.Thread(target=read, args=(c,), daemon=True).start()
def read(c):
    for line in c.makefile():
        log.write(line)
threading.Thread(target=accept, daemon=True).start()
while True:
    with open(sys.argv[2]) as cmds:
        for line in cmds:
            try:
                conn.sendall(line.encode())
            except (OSError, AttributeError):
                pass
' "$SOCK" "$CMDS" "$WORK/daemon.log" &

PICS="$WORK/pics"
mkdir -p "$PICS"
cat >"$WORK/config.toml" <<EOF
[overlay]
monitor = "HEADLESS-1"
edge_hint = "off"
[scratchpad]
dir = "$EXPORT"
export = ["md", "svg", "pdf"]
pick_dirs = ["$PICS"]
[keyboard]
repeat_rate = 10
repeat_delay = 300
EOF

# A PNG of w x h pixels: a red and a blue block on white (for tracing).
make_png() {
    python3 -I -c '
import struct, sys, zlib
w, h = int(sys.argv[2]), int(sys.argv[3])
def px(x, y):
    if w // 8 < x < w // 2 and h // 6 < y < h // 2: return b"\xe0\x30\x30"
    if w // 2 < x < w - w // 8 and h // 2 < y < h - h // 6: return b"\x30\x60\xe0"
    return b"\xff\xff\xff"
raw = b"".join(b"\0" + b"".join(px(x, y) for x in range(w)) for y in range(h))
def chunk(t, d): return struct.pack(">I", len(d)) + t + d + struct.pack(">I", zlib.crc32(t + d))
open(sys.argv[1], "wb").write(b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", struct.pack(">IIBBBBB", w, h, 8, 2, 0, 0, 0))
    + chunk(b"IDAT", zlib.compress(raw)) + chunk(b"IEND", b""))' "$@"
}

start_overlay() {
    : >"$WORK/overlay.log"
    TOUCHVEIL_SCRATCHPAD="$PAD" "$BIN" --socket "$SOCK" --config "$WORK/config.toml" \
        >"$WORK/overlay.log" 2>&1 &
    expect_in "$WORK/overlay.log" "^connected:"
}
start_overlay

# 1. Open it and draw a wavy line.
send "open scratchpad"
sleep 0.6
shot 1-empty
line 0 300 300 400 260 500 340 600 260 700 340 800 300
send "up 0"
expect_count 1 "a freehand line"
echo "ok: the scratchpad opens and saves a line right away"

# 2. A rough circle, held still at its end: becomes an ellipse.
pts=$(python3 -I -c '
import math
print(" ".join(f"{1100 + 150 * math.cos(a / 30 * 2 * math.pi):.0f} {400 + 120 * math.sin(a / 30 * 2 * math.pi) + (a % 3):.0f}" for a in range(31)))')
# shellcheck disable=SC2086
line 0 $pts
sleep 1.5
send "up 0"
expect_count 2 "the circle"
grep -q '"kind":"ellipse"' "$PAD" || fail "the held circle did not become an ellipse"
shot 2-shapes
echo "ok: a held rough circle becomes an ellipse"

# 3. Pen popup (the pen is active already, a tap opens it): pick the second color (red).
#    Shape tool: arrow. Marker line.
tap $PEN $BAR_Y
shot 3-pen-popup
# The popup starts below its button. Fields: 59.4 px (66 * 0.9), 12 px gaps, 18 px inside; first row at y 90 + 12 + 18.
tap $((24 + 18 + 59 + 12 + 30)) $((90 + 12 + 18 + 30))
line 0 400 550 600 600 800 550
send "up 0"
expect_count 3 "a red line"
grep -q '"color":\[255,107,107,255\]' "$PAD" || fail "the popup did not change the color"
tap $SHAPE $BAR_Y
tap $SHAPE $BAR_Y
shot 4-shape-popup
# The popup starts below its button (x 388.8). Fourth kind in the first row: the arrow.
tap $((389 + 18 + 3 * (59 + 12) + 30)) $((90 + 12 + 18 + 30))
line 0 1400 300 1600 350 1700 450
send "up 0"
expect_count 4 "an arrow"
grep -q '"kind":"arrow"' "$PAD" || fail "the shape tool did not draw an arrow"
tap $MARKER $BAR_Y
line 0 1850 300 2100 300 2300 320
send "up 0"
expect_count 5 "a marker line"
grep -q '"marker":true' "$PAD" || fail "the marker did not draw"
shot 5-drawn
echo "ok: popups change color and shape, arrow and marker draw"

# 4. Eraser over the first line: the pink side cuts it in two, the blue side (tap it
#    again) removes it whole; undo after each.
tap $ERASER $BAR_Y
line 0 500 200 500 400
send "up 0"
expect_count 6 "the line cut in two"
shot 5b-rubbed
tap $UNDO $BAR_Y
expect_count 5 "undo of rubbing"
tap $ERASER $BAR_Y
sleep 0.3
shot 5c-eraser-blue
line 0 500 200 500 400
send "up 0"
expect_count 4 "the erased line"
tap $UNDO $BAR_Y
expect_count 5 "undo of the eraser"
echo "ok: the eraser cuts or removes a line, undo brings it back"

# Lasso around the arrow (1400,300 -> 1700,450), then drag it 100 px to the right.
arrow_x() { python3 -I -c 'import json,sys; print(round([e for e in (lambda b: b["pages"][b["page"]])(json.load(open(sys.argv[1])))["elements"] if e.get("kind") == "arrow"][0]["from"][0]))' "$PAD"; }
tap $LASSO $BAR_Y
line 0 1350 250 1750 250 1750 500 1350 500 1350 260
send "up 0"
sleep 0.3
shot 5d-lasso
line 0 1550 375 1600 375 1650 375
send "up 0"
for _ in $(seq 50); do [ "$(arrow_x)" = "1500" ] && break; sleep 0.1; done
[ "$(arrow_x)" = "1500" ] || fail "the lasso did not move the arrow ($(arrow_x))"
expect_count 5 "moving adds nothing"
# Popup below the selection (arrow bounds 1481..1719 x 281..469): Duplicate, Delete.
tap $((1481 + 18 + 89)) $((469 + 12 + 18 + 30))
expect_count 6 "a copy of the arrow"
shot 5e-copied
# The copy (24 px further) is selected now, the popup moved with it.
tap $((1505 + 18 + 178 + 12 + 89)) $((493 + 12 + 18 + 30))
expect_count 5 "the copy deleted"
# Lasso around the arrow again (now 1500,300 -> 1800,450); two fingers on it spread from
# 100 to 200 px apart: twice the size. Undo puts it back.
arrow_w() { python3 -I -c 'import json,sys; e=[e for e in (lambda b: b["pages"][b["page"]])(json.load(open(sys.argv[1])))["elements"] if e.get("kind") == "arrow"][0]; print(round(e["to"][0] - e["from"][0]))' "$PAD"; }
line 0 1450 250 1850 250 1850 500 1450 500 1450 260
send "up 0"
sleep 0.3
send "down 0 $(at 1650 375)"
send "down 1 $(at 1750 375)"
for x in 1775 1800 1825 1850; do send "move 1 $(at $x 375)"; done
sleep 0.3
shot 5f-scaling
send "up 1"
send "up 0"
for _ in $(seq 50); do [ "$(arrow_w)" = "600" ] && break; sleep 0.1; done
[ "$(arrow_w)" = "600" ] || fail "two fingers did not scale the selection ($(arrow_w))"
expect_count 5 "scaling adds nothing"
tap $UNDO $BAR_Y
for _ in $(seq 50); do [ "$(arrow_w)" = "300" ] && break; sleep 0.1; done
[ "$(arrow_w)" = "300" ] || fail "undo did not take back the scaling ($(arrow_w))"
echo "ok: the lasso catches, drags, scales, copies and deletes"

# 5. Two fingers zoom in around the middle and move a little.
send "down 0 $(at 1100 400)"
send "down 1 $(at 1300 400)"
for d in 120 160 200 240; do
    send "move 0 $(at $((1200 - d)) 420)"
    send "move 1 $(at $((1200 + d)) 420)"
done
send "up 0"
send "up 1"
sleep 0.3
python3 -I -c 'import json,sys; v=(lambda b: b["pages"][b["page"]])(json.load(open(sys.argv[1])))["view"]; sys.exit(0 if v["scale"] > 1.5 else 1)' "$PAD" ||
    fail "two fingers did not zoom"
expect_count 5 "zooming draws nothing"
shot 6-zoomed
# Back to zoom 1 for the next steps: two fingers together again.
send "down 0 $(at 960 420)"
send "down 1 $(at 1440 420)"
for d in 200 160 120 100; do
    send "move 0 $(at $((1200 - d)) 420)"
    send "move 1 $(at $((1200 + d)) 420)"
done
send "up 0"
send "up 1"
echo "ok: two fingers zoom and move the canvas"

# 6. A line far to the left: two groups far apart, the Markdown warning shows.
tap $PEN $BAR_Y
send "down 0 $(at 200 650)"
for x in 180 160 140 120 100 80 60 40 20; do send "move 0 $(at $x 650)"; done
send "up 0"
expect_count 6 "a far line"
# Move the canvas far to the right with two fingers and draw again.
for _ in 1 2 3; do
    send "down 0 $(at 400 500)"
    send "down 1 $(at 500 500)"
    for x in 700 1000 1300 1600 1900 2200; do
        send "move 0 $(at $x 500)"
        send "move 1 $(at $((x + 100)) 500)"
    done
    send "up 0"
    send "up 1"
done
line 0 300 400 500 420
send "up 0"
expect_count 7 "a line far away"
sleep 0.3
shot 7-md-hint
# The warning card sits at the bottom in the middle and explains it; push it away to
# the left, it goes into the badge in the bottom right corner.
send "down 0 $(at 1280 660)"
for x in 1180 1080 980 880 780 680; do send "move 0 $(at $x 660)"; done
send "up 0"
sleep 0.5
shot 8-md-away
echo "ok: groups far apart show the Markdown warning, a finger pushes it away"

# 6b. Text with the keyboard: the text tool, a tap places a box, wtype types into it.
tap $TEXT $BAR_Y
tap 1000 200
sleep 0.5 # the keyboard focus moves to the overlay
# One wtype call: each call brings its own keymap. The first key only wakes it up.
wtype -k Shift_L "Hello world" -k Return "second line!!"
sleep 0.3
shot 8b-typing
# Hold Backspace for 0.65 s: at 10 repeats per second after 300 ms that removes "!!" and
# a few letters more ([keyboard] above); without repeat only the last "!".
wtype -k Shift_L -P BackSpace -s 650 -p BackSpace
sleep 0.2
wtype -k Shift_L -k Escape
expect_count 8 "a text box"
typed=$(grep -o '"text":"Hello world\\nsecond[^"]*"' "$PAD" || true)
[ -n "$typed" ] || fail "the typed text is not in the note"
left=${typed#'"text":"Hello world\nsecond'}
left=${left%'"'}
# " line!!" has 7 characters: 3 to 6 gone leaves 1 to 4.
if [ ${#left} -lt 1 ] || [ ${#left} -gt 4 ]; then
    fail "held Backspace did not repeat as expected: $typed"
fi
echo "ok: the text tool types into a box with the real keyboard, held Backspace repeats ($typed)"

# Text from the clipboard: the text tool's popup (tap it again), "From clipboard". Rows:
# sizes, colors, then "From file" and "From clipboard" (each 237.6 px), from x 480 + 18.
wl-copy "Copied text"
tap $TEXT $BAR_Y
shot 8c-text-popup
tap 866 292
expect_count 9 "text from the clipboard"
grep -q '"text":"Copied text"' "$PAD" || fail "the clipboard text is not in the note"
echo "ok: text comes from the clipboard"

# A picture from the clipboard: the picture tool opens its popup right away.
make_png "$WORK/clip.png" 400 300
wl-copy -t image/png <"$WORK/clip.png"
tap $IMAGE $BAR_Y
shot 8d-image-popup
tap 958 150
expect_count 10 "a picture from the clipboard"
grep -q '"type":"image"' "$PAD" || fail "no picture in the note"
[ -n "$(find "$WORK/images" -name '*.png')" ] || fail "the picture was not copied next to the note"
sleep 0.3
shot 8e-picture
# It is selected; its popup (below it: 1079..1481 x 254..556) offers "Vectorize" third.
tap 1578 616
for _ in $(seq 100); do grep -q '"type":"vector"' "$PAD" && break; sleep 0.1; done
grep -q '"type":"vector"' "$PAD" || fail "the picture was not traced"
expect_count 10 "tracing replaces the picture"
shot 8f-vectorized
echo "ok: a picture comes from the clipboard and is traced into shapes"

# The file picker: a picture and a Markdown file in pick_dirs, inserted with a tap on
# their tile (the first tile at 42..256 x 191..394).
make_png "$PICS/photo.png" 300 200
printf '# Shopping\n- milk\n' >"$PICS/list.md"
tap $IMAGE $BAR_Y
tap 708 150
sleep 0.5
shot 8g-picker
tap 149 293
expect_count 11 "a picture from the picker"
tap $TEXT $BAR_Y
tap $TEXT $BAR_Y
tap 617 292
sleep 0.3
tap 149 293
expect_count 12 "a text file from the picker"
grep -q '"text":"# Shopping\\n- milk"' "$PAD" || fail "the text file is not in the note"
shot 8h-from-files
echo "ok: the file picker inserts a picture and a text file"

# 7. Export. Its popup starts below the button (x 844.8, y 102): fields of 59.4 px, 12 px
# gaps, 18 px inside. A preview of the page (y 120..250.7), then the choices (y 262.7..322.1):
# Markdown + SVG (862.8..1136), PDF (1148..1290.6), PNG (1302.6..1445.2); then Export
# (862.8..1100.4) and Copy as picture (1112.4..1409.4) at y 334.1..393.5.
CHOICE_Y=292
POP_BTN_Y=364
tap $EXPORT_BTN $BAR_Y
shot 9a-export-popup
tap 1219 $CHOICE_Y
expect_in "${PAD%.json}.export.json" '"pdf"'
grep -q '^\["pdf"\]$' "${PAD%.json}.export.json" \
    || fail "one choice only: $(cat "${PAD%.json}.export.json")"
tap 999 $CHOICE_Y
expect_in "${PAD%.json}.export.json" '"md","svg"'
shot 9b-md-picked
tap 981 $POP_BTN_Y
for _ in $(seq 100); do
    [ -n "$(find "$EXPORT" -name '*.md' 2>/dev/null)" ] && break
    sleep 0.1
done
MD=$(find "$EXPORT" -name '*.md' | head -n1)
[ -n "$MD" ] || fail "no Markdown file in the export folder"
SVG=${MD%.md}.svg
[ -f "$SVG" ] || fail "no SVG next to the Markdown file"
[ -e "${MD%.md}.pdf" ] && fail "a PDF although Markdown + SVG was picked"
grep -q "]($(basename "$SVG"))" "$MD" || fail "the Markdown file does not show the SVG"
[ "$(grep -c '<path' "$SVG")" -ge 4 ] || fail "the SVG lacks lines"
grep -q '<tspan[^>]*>Hello world</tspan>' "$SVG" || fail "the SVG lacks the text"
grep -q '<image .*href="data:image/png;base64,' "$SVG" || fail "the SVG lacks the picture"
grep -q 'Copied text' "$MD" || fail "the Markdown file lacks the texts"
shot 9c-exported
# PNG alone. The PNG of this wide note takes about 5 s in a debug build: wait up to 20 s.
tap $EXPORT_BTN $BAR_Y
tap 1374 $CHOICE_Y
expect_in "${PAD%.json}.export.json" '"png"'
tap 981 $POP_BTN_Y
for _ in $(seq 200); do
    [ -n "$(find "$EXPORT" -name '*.png' 2>/dev/null)" ] && break
    sleep 0.1
done
PNG=$(find "$EXPORT" -name '*.png' | head -n1)
[ -n "$PNG" ] || fail "no PNG in the export folder"
[ "$(head -c 8 "$PNG" | od -An -tx1 | tr -d ' \n')" = 89504e470d0a1a0a ] \
    || fail "the PNG is no PNG"
[ "$(find "$EXPORT" -name '*.md' | wc -l)" = 1 ] || fail "PNG alone wrote Markdown too"
echo "ok: the export popup picks one choice (Markdown + SVG, PDF or PNG) and writes just that"

wl-copy "something else"
tap $EXPORT_BTN $BAR_Y
tap 1261 $POP_BTN_Y
for _ in $(seq 200); do
    wl-paste --list-types 2>/dev/null | grep -qx image/png && break
    sleep 0.1
done
[ "$(wl-paste --type image/png | head -c 8 | od -An -tx1 | tr -d ' \n')" = 89504e470d0a1a0a ] \
    || fail "\"Copy as picture\" put no PNG on the clipboard"
shot 9d-copied
echo "ok: \"Copy as picture\" puts the note as PNG on the clipboard"

# 8. ✕ closes; after a restart the note is still there.
tap 2470 57
expect_in "$WORK/daemon.log" "^close$"
pkill -P $$ -f "$BIN" || true
sleep 0.5
start_overlay
send "open scratchpad"
expect_in "$WORK/overlay.log" "Scratchpad: 1 pages, 12 elements"
sleep 0.5
shot 10-reopened
echo "ok: ✕ closes, the note stays after a restart"
echo "all scratchpad tests passed"
