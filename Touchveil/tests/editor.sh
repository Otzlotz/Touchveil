#!/usr/bin/env bash
# Layout editor test of touchveil-overlay in a headless Sway (no GPU, no input devices).
#
#   tests/editor.sh [path/to/touchveil-overlay] [screenshot dir]
#
# A small Python daemon on the socket opens the overlay and sends the touches; grim takes
# pictures. Checks that
#   1. ✎ in the header opens the editor (outlines and the size handle in accent blue),
#   2. dragging a widget moves it, onto one of the same size swaps the two, onto a
#      different one sends it back,
#   3. the corner handle resizes a widget and × deletes one,
#   4. the handle at the panel's edge changes the panel size, ▦ the grid, ↶ undoes,
#   5. "Done" writes all of it into the config (comments stay, a backup is kept),
#   6. "Cancel" (tapped twice) throws changes away and writes nothing,
#      and Done after deleting a widget that was just added changes nothing either;
#      looking at a text field is no change, typing into it is; a file changed by
#      something else is not overwritten and the editor stays open,
#   7. the sheet (types, properties) lies next to the panel and leaves the grid visible,
#      a new widget is only a draft until "Add": Discard and Back take it out again, a tap
#      on an empty cell moves it, "Add" refuses an incomplete one; its command is typed
#      with the keyboard, or pasted with Ctrl+V (lines of a command stay, a label gets one
#      line),
#   8. + Widget puts one at the first free place,
#   9. Done does not save while a widget is incomplete, and saves after undo,
#   10. a button's form sets its icon, notes a low contrast (gone with another icon
#      color), and sets the font size.
# With a screenshot dir, the pictures of every step are kept there.

# Positions ($(at …)) are split into words on purpose.
# shellcheck disable=SC2046
set -euo pipefail

cd "$(dirname "$0")/.."
BIN=$(realpath "${1:-target/debug/touchveil-overlay}")
SHOTS=${2:-}
[ -x "$BIN" ] || { echo "not found: $BIN (cargo build -p touchveil-overlay)"; exit 1; }
python3 -I -c 'import PIL, tomllib' 2>/dev/null || { echo "needs python3 (3.11+) with Pillow"; exit 1; }
command -v wtype >/dev/null || { echo "needs wtype"; exit 1; }
command -v wl-copy >/dev/null || { echo "needs wl-copy (wl-clipboard)"; exit 1; }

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
    grep -v -i -e egl -e mesa -e "^$" "$WORK/overlay.log" | tail -20 || true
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

# Pixel position -> the daemon's 0..1 coordinates.
nx() { python3 -I -c "print($1 / $W)"; }
ny() { python3 -I -c "print($1 / $H)"; }
tap() { send "down 0 $(nx "$1") $(ny "$2")"; send "up 0"; sleep 0.4; }
# Drag one finger from $1,$2 to $3,$4 (pixels) in a few steps.
drag() {
    send "down 0 $(nx "$1") $(ny "$2")"
    for k in 1 2 3 4 5 6; do
        send "move 0 $(nx "$(($1 + ($3 - $1) * k / 6))") $(ny "$(($2 + ($4 - $2) * k / 6))")"
    done
    send "up 0"
    sleep 0.4
}

# Geometry of the panel (see layout.rs; padding 24, gap 12, font 22, header 66), for a
# panel size of $SIZE coming from the right.
SIZE=0.45
geo() {
    python3 -I - "$SIZE" "$1" "${2:-0}" "${3:-0}" <<'EOF'
import sys
W, H, pad, gap, header = 1280, 800, 24, 12, 66
size, what = float(sys.argv[1]), sys.argv[2]
a, b = int(sys.argv[3]), int(sys.argv[4])
pw = W * size
px = W - pw
cols, rows = 4, 6
top = pad + header + gap
cw = (pw - 2 * pad - gap * (cols - 1)) / cols
ch = (H - top - pad - gap * (rows - 1)) / rows
cell = lambda c, r: (px + pad + (c - 1) * (cw + gap), top + (r - 1) * (ch + gap))
knob = 22 * 1.3
# The toolbar: Cancel, undo, grid, + Widget, Done (widths in header heights).
want = [2.0, 1.0, 1.9, 2.3, 1.8]
k = min((pw - 2 * pad - 4 * gap) / (sum(want) * header), 1)
bw = [f * header * k for f in want]
bx = [pad]
for w in bw[:3]:
    bx.append(bx[-1] + w + gap)
bx.append(pw - pad - bw[4])
bar = lambda i: (px + bx[i] + bw[i] / 2, pad + header / 2)
menu_w = min(header * 6.5, pw - 2 * gap)
menu_x = max(gap, min(bx[2], pw - gap - menu_w))
x, y = {
    "edit": (px + pw - pad - 132 - gap - 33, pad + 33),
    "center": (cell(a, b)[0] + cw / 2, cell(a, b)[1] + ch / 2),
    "delete": (cell(a, b)[0] + 6 + knob / 2, cell(a, b)[1] + 6 + knob / 2),
    "resize": (cell(a, b)[0] + cw - 6 - knob / 2, cell(a, b)[1] + ch - 6 - knob / 2),
    "handle": (px, H / 2),
    "cancel": bar(0),
    "undo": bar(1),
    "grid": bar(2),
    "add": bar(3),
    "finish": bar(4),
    # The sheet left of the panel (editor_sheet.rs), for size 0.6: Close or Back, a type
    # tile (a = number), Discard and Add of a new widget.
    "close": (456, 48),
    "tile": (100 + (a % 3) * 156, 163 + (a // 3) * 74),
    "discard": (100, 752),
    "keep": (412, 752),
    # The command's box of a fresh button or display (below the note and the error).
    "command": (256, 302),
    # The label's and the command's box in the form of a complete widget.
    "label": (256, 128),
    "command2": (256, 219),
    # The grid popup below ▦: "+" of the columns.
    "cols+": (px + menu_x + menu_w - gap - 33, pad + header + gap + gap + 33),
}[what]
print(int(x), int(y))
EOF
}
at() { set -- $(geo "$@"); echo "$1 $2"; }

# Count of accent blue pixels (#4d9fff and the 55 % outline on dark) in the box.
blue() {
    python3 -I - "$SHOTS/$1.png" "$2" "$3" "$4" "$5" <<'EOF'
import sys
from PIL import Image
im = Image.open(sys.argv[1]).convert("RGB")
x0, y0, x1, y1 = (int(v) for v in sys.argv[2:6])
n = 0
for y in range(y0, y1):
    for x in range(x0, x1):
        r, g, b = im.getpixel((x, y))
        if b > 150 and b - r > 90 and g > 90:
            n += 1
print(n)
EOF
}

# Count of red pixels (a blocked drop, the × buttons) in the box.
red() {
    python3 -I - "$SHOTS/$1.png" "$2" "$3" "$4" "$5" <<'EOF'
import sys
from PIL import Image
im = Image.open(sys.argv[1]).convert("RGB")
x0, y0, x1, y1 = (int(v) for v in sys.argv[2:6])
n = 0
for y in range(y0, y1):
    for x in range(x0, x1):
        r, g, b = im.getpixel((x, y))
        if r > 150 and r - g > 70 and r - b > 70:
            n += 1
print(n)
EOF
}

# A key of the config file, as Python sees it.
cfg() { python3 -I -c "import tomllib,sys; c=tomllib.load(open(sys.argv[1],'rb')); print($1)" "$CFG"; }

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

cat >"$CFG" <<'EOF'
# my settings
[overlay]
edge_hint = "off"
size = 0.45                 # panel width

# Widgets
[[widget]]
type = "button"
label = "Alpha"
exec = "true"
col = 1
row = 1
w = 2

[[widget]]
type = "button"
label = "Beta"
exec = "true"
col = 3
row = 1
w = 2

# the clock
[[widget]]
type = "display"
label = "Clock"
exec = "echo 12:00"
col = 1
row = 2

[[widget]]
type = "button"
label = "Delta"
exec = "true"
col = 1
row = 3
EOF
cp "$CFG" "$WORK/original.toml"

# A dark icon for the contrast note.
THEME="$WORK/data/icons/hicolor/scalable/apps"
mkdir -p "$THEME"
echo '<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24"><rect width="24" height="24" fill="#444"/></svg>' \
    >"$THEME/test-dark.svg"

XDG_DATA_HOME="$WORK/data" "$BIN" --socket "$SOCK" --config "$CFG" >"$WORK/overlay.log" 2>&1 &
expect_in "$WORK/overlay.log" "^connected:"
send open
sleep 0.8
shot 0-panel
[ "$(blue 0-panel 0 0 $W $H)" -lt 200 ] || fail "accent color before the editor is open"

# 1. ✎ opens the editor.
tap $(at edit)
sleep 0.3
shot 1-editing
read -r hx hy < <(at handle)
[ "$(blue 1-editing $((hx - 8)) $((hy - 40)) $((hx + 8)) $((hy + 40)))" -gt 300 ] ||
    fail "no size handle at the panel's edge"
[ "$(blue 1-editing $((hx + 20)) 100 $W $H)" -gt 2000 ] || fail "no outlines around the widgets"
echo "ok: ✎ opens the editor"

# 2. Move the clock (1,2) to (4,4); swap Alpha and Beta; Delta onto the wide Beta
#    goes back.
drag $(at center 1 2) $(at center 4 4)
drag $(at center 1 1) $(at center 3 1)
send "down 0 $(nx "$(at center 1 3 | cut -d' ' -f1)") $(ny "$(at center 1 3 | cut -d' ' -f2)")"
read -r x1 y1 < <(at center 1 1)
send "move 0 $(nx $((x1 + 30))) $(ny $((y1 + 60)))"
send "move 0 $(nx "$x1") $(ny "$y1")"
sleep 0.3
shot 2-blocked
read -r ax ay < <(at center 1 1)
[ "$(red 2-blocked $((ax - 40)) $((ay + 46)) $((ax + 40)) $((ay + 53)))" -gt 100 ] ||
    fail "no red mark where the drop is blocked"
send "up 0"
sleep 0.4
shot 3-moved
echo "ok: moved, swapped, blocked (see the file at the end)"

# 3. Delta one cell larger to the right and down; delete Beta (now at 1,1).
drag $(at resize 1 3) $(at resize 2 4)
tap $(at delete 1 1)
shot 4-resized-deleted
echo "ok: resized and deleted"

# 4. Panel size 0.45 -> 0.6, then ▦ and columns +, then ↶ takes the column back.
send "down 0 $(nx "$hx") $(ny "$hy")"
for x in 660 600 540 512; do send "move 0 $(nx $x) $(ny "$hy")"; done
sleep 0.2
shot 5-sizing
send "up 0"
sleep 0.4
SIZE=0.6
shot 5-wider
tap $(at grid)
shot 6-grid-menu
tap $(at cols+)
shot 7-five-columns
tap $(at undo)
echo "ok: panel size, grid and undo"

# 5. Done writes it.
tap $(at finish)
sleep 0.5
shot 8-done
cmp -s "$WORK/original.toml" "$CFG.bak" || fail "no backup of the old config"
[ "$(cfg "c['overlay']['size']")" = "0.6" ] || fail "size: $(cfg "c['overlay']['size']")"
[ "$(cfg "c.get('grid')")" = "None" ] || fail "the grid was written: $(cfg "c.get('grid')")"
[ "$(cfg "[w['label'] for w in c['widget']]")" = "['Alpha', 'Clock', 'Delta']" ] ||
    fail "widgets: $(cfg "[w['label'] for w in c['widget']]")"
[ "$(cfg "[(w['col'], w['row'], w.get('w', 1), w.get('h', 1)) for w in c['widget']]")" = \
    "[(3, 1, 2, 1), (4, 4, 1, 1), (1, 3, 2, 2)]" ] ||
    fail "places: $(cfg "[(w['col'], w['row'], w.get('w', 1), w.get('h', 1)) for w in c['widget']]")"
for c in "^# my settings" "# panel width" "^# the clock"; do
    grep -q "$c" "$CFG" || fail "comment \"$c\" got lost: $(cat "$CFG")"
done
echo "ok: Done writes the layout, comments stay, a backup is kept"

# 6. Cancel throws changes away (the first tap only asks).
cp "$CFG" "$WORK/saved.toml"
tap $(at edit)
tap $(at delete 1 3)
tap $(at cancel)
shot 9-discard
[ "$(blue 9-discard $((W * 4 / 10 + 20)) 100 $W $H)" -gt 2000 ] || fail "the editor did not open again"
tap $(at cancel)
sleep 0.4
shot 10-cancelled
cmp -s "$WORK/saved.toml" "$CFG" || fail "Cancel changed the config"
[ "$(blue 10-cancelled $((W * 4 / 10 + 20)) 100 $W $H)" -lt 200 ] || fail "still editing after Cancel"
echo "ok: Cancel writes nothing"

# 6b. A new widget deleted again before Done leaves the file as it was; the overlay goes
#     on (it used to crash: the file had not changed, so nothing reset the widgets).
tap $(at edit)
tap $(at center 1 1)
tap $(at tile 7)
tap $(at keep)
shot 10b-new-widget
[ "$(blue 10b-new-widget $((W * 4 / 10 + 20)) 100 $W $H)" -gt 2000 ] || fail "not editing"
tap $(at delete 1 1)
shot 10c-new-deleted
tap $(at finish)
sleep 0.5
shot 10d-done
if grep -q "panicked" "$WORK/overlay.log"; then fail "crashed on Done after deleting a new widget"; fi
cmp -s "$WORK/saved.toml" "$CFG" || fail "a new widget deleted again changed the config"
[ "$(blue 10d-done $((W * 4 / 10 + 20)) 100 $W $H)" -lt 200 ] || fail "still editing after Done"
echo "ok: a new widget deleted again, then Done"

# The toolbar with its blue "Done" is there only while editing.
editing() {
    shot "$1"
    [ "$(blue "$1" $((W * 4 / 10)) 24 $W 90)" -gt 2000 ]
}

# 6c. A text field that was only looked at is no change: Cancel leaves at once. Text typed
#     into it is one, also while the field is still open: Cancel asks first.
tap $(at edit)
tap $(at center 1 3)
tap $(at label)
tap $(at close)
editing 10e-looked || fail "not editing"
tap $(at cancel)
sleep 0.4
if editing 10f-left; then fail "Cancel asks although nothing changed"; fi
tap $(at edit)
tap $(at center 1 3)
tap $(at label)
sleep 0.3
wtype -k Shift_L -s 300 "typed"
sleep 0.5
tap $(at cancel)
editing 10g-asks || fail "Cancel threw typed text away without asking"
tap $(at cancel)
sleep 0.4
if editing 10h-left; then fail "still editing after the second Cancel"; fi
cmp -s "$WORK/saved.toml" "$CFG" || fail "Cancel after typing changed the config"
echo "ok: only real changes make Cancel ask"

# 6d. Something else changed the file: Done writes nothing and keeps the changes open.
tap $(at edit)
tap $(at delete 1 3)
echo "# from elsewhere" >>"$CFG"
cp "$CFG" "$WORK/elsewhere.toml"
tap $(at finish)
sleep 0.5
editing 10i-not-saved || fail "the editor threw the changes away when saving failed"
cmp -s "$WORK/elsewhere.toml" "$CFG" || fail "overwrote a file changed by something else"
tap $(at cancel)
tap $(at cancel)
sleep 0.4
if editing 10j-left; then fail "still editing after a failed Done and Cancel"; fi
cp "$WORK/saved.toml" "$CFG"
echo "ok: a failed Done keeps the editor open"

# 7. A tap on an empty cell offers the types next to the panel, the grid stays visible.
#    A display goes there as a draft, incomplete (red) until its command is typed.
# Not the sheet's color but a tile of the grid: the place of the widget at 3,1 (Alpha).
grid_visible() {
    read -r gx gy < <(at resize 4 1)
    [ "$(blue "$1" $((gx - 14)) $((gy - 14)) $((gx + 14)) $((gy + 14)))" -gt 300 ]
}
# Blue pixels in the cell $2,$3 of picture $1: the mark of what the sheet is about.
marked() {
    read -r mx my < <(at center "$2" "$3")
    [ "$(blue "$1" $((mx - 90)) $((my - 55)) $((mx + 90)) $((my + 55)))" -gt 500 ]
}
tap $(at edit)
tap $(at center 1 1)
shot 11-add
grid_visible 11-add || fail "the sheet covers the grid"
marked 11-add 1 1 || fail "the tapped cell is not marked"
tap $(at tile 4)
sleep 0.3
shot 12-new-display
[ "$(red 12-new-display 0 100 500 400)" -gt 100 ] || fail "no error shown for an empty command"
marked 12-new-display 1 1 || fail "the new widget is not shown in the grid"
# Done does nothing yet, Add refuses, a tap on an empty cell moves the draft.
tap $(at finish)
tap $(at keep)
tap $(at center 1 6)
shot 12b-draft-moved
marked 12b-draft-moved 1 6 || fail "a tap on an empty cell does not move the new widget"
if marked 12b-draft-moved 1 1; then fail "the new widget is still at its old place"; fi
# Back offers the types again for that cell; Close adds nothing.
tap $(at close)
shot 12c-back
marked 12c-back 1 6 || fail "Back forgot the cell"
tap $(at close)
shot 12d-closed
if marked 12d-closed 1 6; then fail "a widget was added without Add"; fi
# Discard neither, and it leaves no change behind: Cancel does not ask.
tap $(at center 1 1)
tap $(at tile 4)
tap $(at discard)
tap $(at cancel)
sleep 0.4
if editing 12e-left; then fail "a discarded widget counts as a change"; fi
cmp -s "$WORK/saved.toml" "$CFG" || fail "a widget without Add changed the config"
echo "ok: a new widget is only a draft until Add"

tap $(at edit)
tap $(at center 1 1)
tap $(at tile 4)
tap $(at command)
sleep 0.3
# One wtype call: each call brings its own keymap. The first key only wakes it up;
# without the pause the next ones can get lost.
wtype -k Shift_L -s 300 "echo hi" -k Return
sleep 0.5
shot 13-typed
tap $(at keep)
echo "ok: a new display, its command typed"

# 7b. Ctrl+V: into the command after "echo hi", and into the label.
paste() {
    printf "%s" "$1" | wl-copy
    sleep 0.3
    wtype -k Shift_L -s 300 -M ctrl v -m ctrl -s 700 -k Return
    sleep 0.5
}
tap $(at center 1 1)
tap $(at label)
sleep 0.3
paste $' pasted\nname\n'
tap $(at command2)
sleep 0.3
paste $'; echo a\necho b\n'
shot 13b-pasted
tap $(at close)
echo "ok: Ctrl+V pastes into a label and a command (see the file at the end)"

# 8. + Widget puts a switch at the first free place; its cases are in the form.
tap $(at add)
tap $(at tile 2)
sleep 0.3
shot 14-switch
drag 250 600 250 250
shot 15-switch-cases
tap $(at keep)

# 9. An incomplete widget keeps Done from saving: its form opens instead.
tap $(at center 3 1)
tap $(at command2)
sleep 0.3
wtype -k Shift_L -s 300 -k BackSpace -k BackSpace -k BackSpace -k BackSpace -k Return
sleep 0.5
tap $(at close)
cp "$CFG" "$WORK/before-done.toml"
tap $(at finish)
sleep 0.3
shot 16-refused
cmp -s "$WORK/before-done.toml" "$CFG" || fail "saved with an incomplete widget"
tap $(at undo)
tap $(at finish)
sleep 0.5
shot 17-saved
[ "$(cfg "[(w['label'], w.get('exec'), w['col'], w['row'], w.get('w', 1)) for w in c['widget'] if w['type'] == 'display' and w['label'] != 'Clock']")" = \
    "[('Displaypasted name', 'echo hi; echo a\\necho b', 1, 1, 2)]" ] || fail "new display: $(cat "$CFG")"
[ "$(cfg "[(len(w['cases']), w['row'], w['w']) for w in c['widget'] if w['type'] == 'switch']")" = "[(2, 2, 4)]" ] ||
    fail "new switch: $(cat "$CFG")"
[ "$(cfg "[w['exec'] for w in c['widget'] if w['label'] == 'Alpha']")" = "['true']" ] ||
    fail "the undone command was saved"
grep -q '^cases = \[$' "$CFG" || fail "cases not one per line: $(cat "$CFG")"
echo "ok: Done refuses incomplete widgets, then saves the new ones"

# 10. A button's icon and font size: typed, and + for the size.
tap $(at edit)
tap $(at add)
tap $(at tile 0)
sleep 0.3
shot 18-button
tap $(at command)
sleep 0.3
wtype -k Shift_L -s 300 "true" -k Return
sleep 0.5
# The icon's box, a note about its contrast, its color, and the + of the font size (first + takes the default, 22).
tap 256 455
sleep 0.3
wtype -k Shift_L -s 300 "test-dark" -k Return
sleep 0.5
shot 19-low-contrast
# Pixels of the note's color below the icon's box.
note() {
    python3 -I - "$SHOTS/$1.png" <<'EOF'
import sys
from PIL import Image
im = Image.open(sys.argv[1]).convert("RGB").crop((20, 495, 490, 530))
print(sum(r > 230 and 180 < g < 225 and b < 130 for r, g, b in im.getdata()))
EOF
}
[ "$(note 19-low-contrast)" -gt 100 ] || fail "no note about the dark icon's contrast"
# The first color (the text's) makes it readable: the note goes, the fields move up.
tap 84 605
shot 20-icon-color
[ "$(note 20-icon-color)" -lt 20 ] || fail "the note stays with a light icon"
tap 463 601
tap 463 601
shot 21-font-size
tap $(at keep)
tap $(at finish)
sleep 0.5
[ "$(cfg "[(w['exec'], w['icon'], w['icon_color'], w['font_size']) for w in c['widget'] if w['type'] == 'button' and w['label'] == 'Button']")" = \
    "[('true', 'test-dark', '#f2f2f7', 24)]" ] || fail "icon and font size of the button: $(cat "$CFG")"
echo "ok: icon, its color after the contrast note, and font size of a button"
echo "all editor tests passed"
