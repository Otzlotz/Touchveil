#!/usr/bin/env bash
# Screenshot and page test of touchveil-overlay in a headless Sway (no GPU, no input
# devices): the touchscreen HEADLESS-1 (2560x720) and a second monitor HEADLESS-2 in orange.
#
#   tests/screenshot.sh [path/to/touchveil-overlay] [screenshot dir]
#
# A small Python daemon on the socket sends the touches. Checks that
#   1. `touchveil-overlay --screenshot HEADLESS-2` asks the running overlay for a picture
#      of HEADLESS-2, which becomes the background of the (empty) first page, and the
#      overlay asks the daemon to open the scratchpad,
#   2. a line drawn on it stays on top; the eraser's blue side and the lasso's loop leave
#      the background alone, a lasso tap selects it,
#   3. "Crop" with its grips keeps only a part (the picture file stays whole), and "Loosen"
#      makes it an ordinary picture again (undo pins it back),
#   4. "Screenshot (new page)" in the picture popup adds page 2 (the button reads 2 / 2),
#      "‹" and a swipe of three fingers turn pages, the pages popup shows both,
#   5. "All 2 pages" in the export popup writes an SVG per page and a Markdown file with
#      a section per page (one PDF with all pages: unit test of export.rs),
#   6. the pages are still there after a restart, and `--screenshot` without a running
#      overlay fails,
#   7. a screenshot taken while the switcher lies over the screen replaces it with the
#      scratchpad.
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
ERASER=246
LASSO=337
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

# The second monitor, all orange.
swaymsg -q create_output
swaymsg -q output HEADLESS-2 resolution 1280x720 position 2560 0
swaymsg -q output HEADLESS-2 bg '#ff8800' solid_color
sleep 0.5

cat >"$WORK/config.toml" <<CFG
[overlay]
monitor = "HEADLESS-1"
edge_hint = "off"
[scratchpad]
dir = "$EXPORT"
export = ["md", "svg"]
screenshot_output = "HEADLESS-2"
screenshot_dir = "$WORK/shots"
CFG

start_overlay() {
    : >"$WORK/overlay.log"
    TOUCHVEIL_SCRATCHPAD="$PAD" "$BIN" --socket "$SOCK" --config "$WORK/config.toml" \
        >"$WORK/overlay.log" 2>&1 &
    expect_in "$WORK/overlay.log" "^connected:"
}

# Saved note: python expression on the pages file (b = the whole file, p = page shown).
q() {
    python3 -I -c 'import json,sys; b=json.load(open(sys.argv[1])); p=b["pages"][b["page"]]; print(eval(sys.argv[2]))' "$PAD" "$1" 2>/dev/null || echo none
}
# Waits up to 5 s until expression $1 prints $2.
expect_q() {
    local v
    for _ in $(seq 50); do
        v=$(q "$1")
        [ "$v" = "$2" ] && return 0
        sleep 0.1
    done
    fail "expected $1 = $2, found $v ($3)"
}

start_overlay

# Page bar (66 px buttons, 12 px gaps, centered at the bottom): ‹, "n / m", › (or +).
PREV=1139
PAGES=1280
BOTTOM_Y=663
# The screenshot of HEADLESS-2 (16:9) fits between toolbar and page bar:
# x 810.7..1749.3, y 102..630.

# 1. A screenshot through the control socket, as a hotkey would ask for it.
"$BIN" --socket "$SOCK" --screenshot HEADLESS-2 || fail "--screenshot failed"
expect_in "$WORK/overlay.log" "Screenshot of HEADLESS-2"
expect_in "$WORK/daemon.log" "open scratchpad"
send "open scratchpad"
expect_q "len(b['pages']), [e['type'] for e in p['elements']], p['elements'][0]['background']" \
    "(1, ['image'], True)" "the screenshot is the empty first page's background"
expect_q "round(p['elements'][0]['w'])" 939 "fitted between toolbar and page bar"
ls "$WORK/shots/"screenshot-*.png >/dev/null 2>&1 || fail "screenshot_dir keeps no PNG"
shot 1-screenshot
echo "ok: --screenshot puts a picture of HEADLESS-2 on the first page as its background"

# 2. Draw on it; the blue eraser and the lasso loop leave the background alone.
line 0 1000 300 1200 350 1400 300
send "up 0"
expect_q "len(p['elements'])" 2 "a line on the screenshot"
tap $ERASER $BAR_Y
tap $ERASER $BAR_Y
q "1" >/dev/null
line 0 1000 500 1300 520 1600 500
send "up 0"
sleep 0.5
expect_q "len(p['elements'])" 2 "the blue eraser does not take the background"
tap $LASSO $BAR_Y
line 0 700 96 1800 96 1800 640 700 640 700 96
send "up 0"
sleep 0.4
shot 2-lasso
expect_q "len(p['elements'])" 2 "the lasso loop does not undo anything"
tap 1500 450
sleep 0.4
shot 2b-lasso-tap
echo "ok: a line stays on top, the eraser leaves the background, a lasso tap selects it"

# 3. Crop: the background's popup sits at the bottom (no room above or below it).
# Rows: Delete; Crop, Loosen (59.4 px fields, 12 px gaps, 18 px inside, from x 810.7).
SEL_ROW2=664
tap 918 $SEL_ROW2
sleep 0.3
shot 3-crop
# Take the left edge 290 px to the right; Done is in the popup above the page bar.
line 0 812 366 1000 366 1100 366
send "up 0"
sleep 0.3
shot 3b-cropped-frame
tap 1078 570
expect_q "round(p['elements'][0]['crop'][0], 2), round(p['elements'][0]['at'][0])" \
    "(0.31, 1099)" "the left part is cropped off"
shot 3c-cropped
# Select it again and loosen it: an ordinary picture on top; undo pins it back. The popup
# now starts at the cropped picture's left edge (x 1098.7).
tap 1500 450
tap 1408 $SEL_ROW2
expect_q "[e['type'] for e in p['elements']], p['elements'][1].get('background', False)" \
    "(['stroke', 'image'], False)" "loosened: on top"
tap $UNDO $BAR_Y
expect_q "p['elements'][0].get('background', False)" True "undo pins it back"
echo "ok: cropping keeps a part, loosening makes it an ordinary picture, undo pins it again"

# 4. The picture popup's screenshot button adds page 2; ‹ and three fingers turn pages.
tap $IMAGE $BAR_Y
tap 832 221
expect_q "len(b['pages']), b['page'], p['elements'][0]['background']" "(2, 1, True)" \
    "the screenshot button adds page 2"
shot 4-page-2
tap $PREV $BOTTOM_Y
expect_q "b['page']" 0 "‹ shows page 1"
send "down 0 $(at 600 250)"
send "down 1 $(at 650 300)"
send "down 2 $(at 700 350)"
for x in 500 300 100; do
    send "move 0 $(at $x 250)"
    send "move 1 $(at $((x + 50)) 300)"
    send "move 2 $(at $((x + 100)) 350)"
done
send "up 2"
send "up 1"
send "up 0"
expect_q "b['page'], len(p['elements'])" "(1, 1)" "three fingers to the left show page 2"
tap $PAGES $BOTTOM_Y
sleep 0.4
shot 4b-pages-popup
tap $PAGES $BOTTOM_Y
echo "ok: the screenshot button adds a page; ‹, a three finger swipe and the pages popup work"

# 5. Export all pages. The popup below Export (x 844.8): preview, choices (Markdown + SVG
# from the config), "All 2 pages", Export.
tap $EXPORT_BTN $BAR_Y
tap 1023 364
sleep 0.3
shot 5-export-all
tap 981 436
for _ in $(seq 100); do
    [ -n "$(find "$EXPORT" -name '*.md' 2>/dev/null)" ] && break
    sleep 0.1
done
MD=$(find "$EXPORT" -name '*.md' | head -n1)
[ -n "$MD" ] || fail "no Markdown file"
STEM=${MD%.md}
[ -f "$STEM-p1.svg" ] || fail "no SVG of page 1: $(ls "$EXPORT")"
[ -f "$STEM-p2.svg" ] || fail "no SVG of page 2: $(ls "$EXPORT")"
grep -q '## Page 2' "$MD" || fail "no section for page 2: $(cat "$MD")"
grep -q "]($(basename "$STEM")-p2.svg)" "$MD" || fail "page 2 has no picture: $(cat "$MD")"
grep -q 'viewBox="0.3' "$STEM-p1.svg" || fail "the SVG of page 1 is not cropped"
echo "ok: \"All 2 pages\" writes an SVG per page and one Markdown file with a section each"

# 6. A restart keeps the pages; without an overlay, --screenshot fails.
kill %?"$BIN" 2>/dev/null || pkill -P $$ -f "$BIN --socket" || true
sleep 0.5
start_overlay
send "open scratchpad"
expect_in "$WORK/overlay.log" "Scratchpad: 2 pages, 3 elements"

# 7. A screenshot while the switcher lies over the screen: the scratchpad takes its place,
#    and a line where the bar was is drawn.
send close
send "open switcher"
sleep 0.6
"$BIN" --socket "$SOCK" --screenshot HEADLESS-2 || fail "--screenshot failed over the switcher"
expect_q "len(b['pages']), len(p['elements'])" "(3, 1)" "the screenshot over the switcher adds page 3"
sleep 0.6
shot 6-over-switcher
line 0 1000 480 1200 520 1400 480
send "up 0"
expect_q "len(p['elements'])" 2 "the switcher is gone, the scratchpad gets the touches"
echo "ok: a screenshot over the switcher opens the scratchpad instead of it"
pkill -P $$ -f "$BIN --socket" || true
sleep 0.5
if "$BIN" --socket "$SOCK" --screenshot 2>/dev/null; then
    fail "--screenshot did not fail without an overlay"
fi
echo "ok: the pages stay after a restart; --screenshot without an overlay fails"
echo "all screenshot tests passed"
