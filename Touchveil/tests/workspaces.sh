#!/usr/bin/env bash
# Workspace and window overview test of touchveil-overlay in a headless Sway (no GPU, no
# input devices).
#
#   tests/workspaces.sh [path/to/touchveil-overlay] [screenshot dir]
#
# Sway has no workspace protocols, so the overlay's workspace thread talks to the fake
# compositor of the unit tests instead (TOUCHVEIL_WORKSPACES_DISPLAY), and to its fake
# Hyprland command socket (TOUCHVEIL_WORKSPACES_HYPRCTL). Its monitors carry the names of
# Sway's outputs, so the mirror after a switch shows a real output. A small Python daemon
# on the socket sends the touches. Checks that
#   1. the overview lists the workspaces and fetches their previews,
#   2. scrolling does not pick a tile, a tap on a hidden workspace opens its live view,
#   3. "Switch" and a monitor move the workspace there, show it, and mirror that monitor,
#   4. the "Windows" tab lists the windows with previews, a tap opens a window's live view,
#   5. "Switch" and the touchscreen's monitor move the window there and close the overlay,
#   6. the app gallery (its own view, opened by the "apps" widget, without tabs) lists the
#      apps of the test's desktop entries (favorites first), a tap selects one, scrolling
#      selects nothing, a double tap asks for the workspace (the open ones first) and
#      starts the app there through Hyprland, "Start" and "New" start it on an empty
#      workspace,
#   7. holding an app starts editing; carried onto another app it makes a folder (written
#      into the config), onto a folder it goes in; "Done" ends editing, a tap opens the
#      folder as a window, a tap on its name renames it (wtype, Ctrl+V), its "-" on an app and
#      carrying an app out of the window take them out, the folder's "-" deletes it
#      (without a crash); carrying an app, a second finger collects more into the stack,
#      which makes one folder; a tap on a folder while editing shows it on the stage, and
#      a stack dropped there goes in,
#   8. pinching the icons apart shows fewer rows, together more, and the config keeps them,
#   9. rows that cannot be written into the config show a warning card.
# With a screenshot dir, grim saves a picture of every step there.
set -euo pipefail

cd "$(dirname "$0")/.."
BIN=$(realpath "${1:-target/debug/touchveil-overlay}")
SHOTS=${2:-}
[ -x "$BIN" ] || { echo "not found: $BIN (cargo build -p touchveil-overlay)"; exit 1; }
command -v wtype >/dev/null || { echo "needs wtype"; exit 1; }
command -v wl-copy >/dev/null || { echo "needs wl-copy (wl-clipboard)"; exit 1; }
[ -n "$SHOTS" ] && mkdir -p "$SHOTS" && SHOTS=$(realpath "$SHOTS")

WORK=$(mktemp -d)
export XDG_RUNTIME_DIR="$WORK/run"
mkdir -m 700 "$XDG_RUNTIME_DIR"
export XDG_STATE_HOME="$WORK/state"  # the log
unset WAYLAND_DISPLAY SWAYSOCK HYPRLAND_INSTANCE_SIGNATURE DBUS_SESSION_BUS_ADDRESS
SOCK="$XDG_RUNTIME_DIR/touchveil.sock"
FAKE="$WORK/fake-compositor"
CMDS="$WORK/commands"

cleanup() {
    rm -f "$FAKE"
    jobs -p | xargs -r kill 2>/dev/null || true
    wait 2>/dev/null || true
    rm -rf "$WORK"
}
trap cleanup EXIT

fail() {
    echo "FAIL: $*"
    echo "--- overlay log"
    grep -v -i -e egl -e mesa -e '^$' "$WORK/overlay.log" || true
    echo "--- fake compositor"
    cat "$WORK/fake.log" || true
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

send() { echo "$*" >"$CMDS"; sleep 0.15; }

# A tap at normalized x y.
tap() { send "down 0 $1 $2"; send "up 0"; sleep 0.5; }

shot() { if [ -n "$SHOTS" ]; then grim -o HEADLESS-1 "$SHOTS/$1.png"; fi; }

# The fake compositor (built as a test of the overlay).
cargo test -q --locked -p touchveil-overlay --no-run 2>/dev/null
TOUCHVEIL_FAKE_COMPOSITOR="$FAKE" TOUCHVEIL_FAKE_OUTPUTS="HEADLESS-1,HEADLESS-2" \
    cargo test -q --locked -p touchveil-overlay serve_fake_compositor -- --ignored --nocapture \
    >"$WORK/fake.log" 2>&1 &
expect_in "$WORK/fake.log" "listening on"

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
swaymsg -q create_output
swaymsg -q output HEADLESS-2 resolution 1280x720 position 1280 0
# Something to see on the second monitor once it is mirrored.
swaymsg -q output HEADLESS-2 background "#305080" solid_color

# Stand-in for the daemon: passes the lines of the command pipe on to the overlay.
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

# Desktop entries for the app gallery: the fake windows' apps (firefox, foot,
# org.example.Editor) and some more, a few with an icon.
APPS="$WORK/data/applications"
ICONS="$WORK/data/icons/hicolor/scalable/apps"
mkdir -p "$APPS" "$ICONS"
entry() { # file name exec categories [icon] [extra line]
    printf '[Desktop Entry]\nType=Application\nName=%s\nExec=%s\nCategories=%s;\nIcon=%s\n%s\n' \
        "$2" "$3" "$4" "${5:-}" "${6:-}" >"$APPS/$1.desktop"
}
icon() { # name color [natural size in px, like the large icons of real themes]
    printf '<svg xmlns="http://www.w3.org/2000/svg" width="%s" height="%s" viewBox="0 0 48 48"><rect x="4" y="4" width="40" height="40" rx="10" fill="%s"/><circle cx="24" cy="24" r="10" fill="white"/></svg>' \
        "${3:-48}" "${3:-48}" "$2" >"$ICONS/$1.svg"
}
icon test-browser "#e8590c"
icon test-files "#1c7ed6"
icon test-music "#d6336c"
# Large, so a folder's small icons show that they are fitted to their cells.
icon test-calendar "#2f9e44" 256
entry firefox Browser "firefox %u" Network test-browser
entry org.example.Editor Editor "editor %F" Development
entry foot Terminal foot System
entry files Files "files %U" Utility test-files
entry music Music music AudioVideo test-music
entry hidden Hidden hidden Utility "" "NoDisplay=true"
entry calendar Calendar calendar Utility test-calendar
for n in Calculator Camera Chess Clock Contacts Disks Maps Notes Photos Videos Weather; do
    entry "$(echo "$n" | tr '[:upper:]' '[:lower:]')" "$n" "$(echo "$n" | tr '[:upper:]' '[:lower:]')" Utility
done

cat >"$WORK/config.toml" <<'EOF'
[overlay]
monitor = "HEADLESS-1"
edge_hint = "off"
[grid]
columns = 1
rows = 2
[workspaces]
columns = 2
[windows]
columns = 2
[apps]
favorites = ["org.example.Editor"]
[[widget]]
type = "workspaces"
label = "Workspaces"
col = 1
row = 1
[[widget]]
type = "apps"
label = "Apps"
col = 1
row = 2
EOF

XDG_DATA_HOME="$WORK/data" XDG_DATA_DIRS="$WORK/none" \
    TOUCHVEIL_WORKSPACES_DISPLAY="$FAKE" TOUCHVEIL_WORKSPACES_HYPRCTL="$FAKE.hyprctl" "$BIN" --socket "$SOCK" --config "$WORK/config.toml" \
    >"$WORK/overlay.log" 2>&1 &
OVERLAY=$!
expect_in "$WORK/overlay.log" "^connected:"

# 1. Open the panel, tap the widget: the overview fetches previews.
send open
sleep 0.5
tap 0.8 0.33
expect_in "$WORK/fake.log" "source 1 Everything"
expect_in "$WORK/fake.log" "capture 3"
sleep 0.5
shot 1-overview
echo "ok: the overview lists the workspaces and fetches previews"

# 2. Scroll down and back (no tile is picked), then tap workspace 2 (top right tile).
send "down 0 0.3 0.8"
for y in 0.7 0.6 0.5 0.4 0.3; do send "move 0 0.3 $y"; done
shot 2-scrolled
for y in 0.4 0.5 0.6 0.7 0.8 0.9; do send "move 0 0.3 $y"; done
send "up 0"
sleep 0.3
grep -q "mirror-map [^o]" "$WORK/daemon.log" && fail "scrolling opened something"
tap 0.75 0.3
expect_in "$WORK/fake.log" "source 2 Everything"
sleep 0.5
shot 3-live
grep -q "mirror-map [^o]" "$WORK/daemon.log" && fail "the live view sent a mirror map (touches would reach a monitor)"
echo "ok: scrolling picks nothing, a tap opens the live view"

# 3. "Switch", then the second entry (HEADLESS-2): workspace 2 moves there.
tap 0.766 0.071
shot 4-menu
tap 0.766 0.266
expect_in "$WORK/fake.log" "assign 2 HEADLESS-2"
expect_in "$WORK/fake.log" "activate 2"
expect_in "$WORK/daemon.log" "mirror-map HEADLESS-2 touch"
sleep 0.8
shot 5-mirror
echo "ok: switching moves the workspace and mirrors its monitor"

# 4. Back to the overview (close, open, widget), then the "Windows" tab. Most recently
#    used first: Editor, Terminal (top row), Browser (second row, left).
send close
sleep 0.5
send open
sleep 0.5
tap 0.8 0.33
tap 0.3375 0.071
expect_in "$WORK/fake.log" "window source Editor"
expect_in "$WORK/fake.log" "capture Terminal"
sleep 0.5
shot 6-windows
CLOSES=$(grep -c '^close$' "$WORK/daemon.log" || true)
tap 0.257 0.785
expect_in "$WORK/fake.log" "window source Browser"
sleep 0.5
shot 7-window-live
echo "ok: the windows tab lists the windows, a tap opens the live view"

# 5. "Switch": the Browser's own monitor (HEADLESS-2) comes first, the touchscreen's
#    second. Picking the touchscreen moves the window there and closes the overlay.
tap 0.766 0.071
shot 8-window-menu
tap 0.766 0.266
expect_in "$WORK/fake.log" "move Browser HEADLESS-1"
for _ in $(seq 50); do
    [ "$(grep -c '^close$' "$WORK/daemon.log" || true)" -gt "$CLOSES" ] && break
    sleep 0.1
done
[ "$(grep -c '^close$' "$WORK/daemon.log" || true)" -gt "$CLOSES" ] ||
    fail "the overlay did not close after moving the window to the touchscreen"
echo "ok: switching moves the window to the touchscreen and closes the overlay"

# 6. The gallery, opened by its own widget (below the workspaces widget); it shows no
#    tabs, and the overview has only two. Editor (a favorite) comes first, then by name:
#    Browser below it, Calculator below that, then the next column.
#    (The stand-in daemon does not close the overlay by itself.)
CLOSES=$(grep -c '^close$' "$WORK/daemon.log" || true)
send close
sleep 0.5
send open
sleep 0.5
tap 0.8 0.76
sleep 0.5
shot 9-apps
tap 0.412 0.537
sleep 0.3
shot 10-app-selected
# Scroll sideways and back: nothing is started or asked.
send "down 0 0.8 0.5"
for x in 0.7 0.6 0.5 0.4; do send "move 0 $x 0.5"; done
send "up 0"
sleep 0.6
shot 11-apps-scrolled
send "down 0 0.4 0.5"
for x in 0.5 0.6 0.7 0.8 0.9; do send "move 0 $x 0.5"; done
send "up 0"
sleep 0.6
grep -q "exec " "$WORK/fake.log" && fail "scrolling started an app"
# Double tap on Browser: the question lists workspace 1 and 2 (shown), 3, then "New".
send "down 0 0.412 0.537"; send "up 0"; send "down 0 0.412 0.537"; send "up 0"
sleep 0.5
shot 12-apps-ask
tap 0.2075 0.5
expect_in "$WORK/fake.log" 'exec "firefox", { workspace = "1" }'
for _ in $(seq 50); do
    [ "$(grep -c '^close$' "$WORK/daemon.log" || true)" -gt "$CLOSES" ] && break
    sleep 0.1
done
[ "$(grep -c '^close$' "$WORK/daemon.log" || true)" -gt "$CLOSES" ] ||
    fail "the overlay did not close after starting the app"
echo "ok: the gallery selects with a tap, starts with a double tap on the chosen workspace"

# 7. Again: Browser is still selected; "Start", then "New" (the last choice).
send close
sleep 0.5
send open
sleep 0.5
tap 0.8 0.76
tap 0.163 0.859
sleep 0.3
tap 0.7925 0.5
expect_in "$WORK/fake.log" 'exec "firefox", { workspace = "empty" }'
echo "ok: \"Start\" and \"New\" start the app on an empty workspace"

# 8. Folders. The stand-in daemon does not close the overlay: close and open again.
send close
sleep 0.5
send open
sleep 0.5
tap 0.8 0.76
# Hold Calculator (third tile): editing starts and it follows the finger. Carry it onto
# Calendar (next column, top) and wait there: dropping makes a folder of the two, named
# after their category.
send "down 0 0.412 0.811"; sleep 0.9
for p in 0.44:0.7 0.48:0.56 0.53:0.42 0.57:0.3 0.583:0.264; do send "move 0 ${p%:*} ${p#*:}"; done
sleep 0.8
shot 13-folder-drag
send "up 0"
expect_in "$WORK/config.toml" '^\[\[apps.folder\]\]'
expect_in "$WORK/config.toml" 'name = "Utilities"'
expect_in "$WORK/config.toml" 'apps = \["calendar", "calculator"\]'
grep -q '^favorites = \["org.example.Editor"\]' "$WORK/config.toml" || fail "the config lost its other settings"
sleep 0.3
shot 14-folder-editing
# Still editing: the folder is the second tile (Editor, Utilities, Browser; then Camera).
# Carry Camera onto it right away (no hold needed while editing).
send "down 0 0.583 0.264"
for p in 0.56:0.33 0.52:0.42 0.46:0.5 0.42:0.53 0.412:0.537; do send "move 0 ${p%:*} ${p#*:}"; done
sleep 0.8
send "up 0"
expect_in "$WORK/config.toml" 'apps = \["calendar", "calculator", "camera"\]'
# "Done" (top of the right column) ends editing; a tap on the folder opens its window.
tap 0.93 0.169
tap 0.412 0.537
sleep 0.3
shot 15-folder-open
# A tap on its name renames it with the keyboard.
tap 0.6 0.071
sleep 0.5 # the keyboard focus moves to the overlay
wtype -k Shift_L -k BackSpace -k BackSpace -k BackSpace -k BackSpace -k BackSpace \
    -k BackSpace -k BackSpace -k BackSpace -k BackSpace "Too"
printf "ls\n" | wl-copy
sleep 0.3
wtype -k Shift_L -s 300 -M ctrl v -m ctrl
sleep 0.7
shot 16-folder-rename
wtype -k Shift_L -k Return
expect_in "$WORK/config.toml" 'name = "Tools"'
# Hold Calculator in the folder (editing, nothing dropped), then the "-" of Calendar
# (top tile) takes it out.
send "down 0 0.412 0.537"; sleep 0.9; send "up 0"
sleep 0.3
shot 17-folder-open-editing
tap 0.3656 0.155
expect_in "$WORK/config.toml" 'apps = \["calculator", "camera"\]'
# Carry Camera (now second) out of the window: the folder closes, dropping takes it out.
send "down 0 0.412 0.537"
for p in 0.38:0.53 0.3:0.52 0.22:0.5 0.15:0.5; do send "move 0 ${p%:*} ${p#*:}"; done
sleep 0.3
send "up 0"
expect_in "$WORK/config.toml" 'apps = \["calculator"\]'
# The "-" of the folder (second tile) removes it; its app stays in the list.
tap 0.3656 0.4288
for _ in $(seq 100); do
    grep -q '^\[\[apps.folder\]\]' "$WORK/config.toml" || break
    sleep 0.1
done
grep -q '^\[\[apps.folder\]\]' "$WORK/config.toml" && fail "the folder was not deleted"
sleep 0.5
kill -0 "$OVERLAY" 2>/dev/null || fail "the overlay crashed deleting a folder"
grep -q panicked "$WORK/overlay.log" && fail "the overlay panicked deleting a folder"
shot 18-folder-deleted
# Still editing. Carry Chess (middle column, bottom) and tap Contacts and Disks (right
# column) with a second finger: they join the stack. Dropped onto Clock (right column,
# top), all of them make one folder.
send "down 0 0.583 0.811"
for p in 0.6:0.78 0.62:0.74; do send "move 0 ${p%:*} ${p#*:}"; done
tap1() { send "down 1 $1 $2"; send "up 1"; sleep 0.3; }
tap1 0.754 0.537
tap1 0.754 0.811
for p in 0.66:0.6 0.7:0.45 0.74:0.3 0.754:0.264; do send "move 0 ${p%:*} ${p#*:}"; done
sleep 0.8
shot 22-folder-stack
send "up 0"
expect_in "$WORK/config.toml" 'apps = \["clock", "chess", "contacts", "disks"\]'
# A tap on the folder (Editor, Utilities, Browser; then Calculator) while editing shows it
# on the stage instead of opening it.
sleep 0.3
tap 0.412 0.537
sleep 0.3
shot 23-folder-on-stage
# Carry Calculator, collect Camera with a second finger, drop both onto the stage.
send "down 0 0.583 0.264"
for p in 0.56:0.3 0.54:0.33; do send "move 0 ${p%:*} ${p#*:}"; done
tap1 0.583 0.811
for p in 0.45:0.4 0.35:0.45 0.25:0.5 0.16:0.5; do send "move 0 ${p%:*} ${p#*:}"; done
sleep 0.3
shot 24-stack-over-stage
send "up 0"
expect_in "$WORK/config.toml" 'apps = \["clock", "chess", "contacts", "disks", "calculator", "camera"\]'
sleep 0.3
shot 25-stage-dropped
# The second finger did not end editing: the folder's "-" (second tile) removes it.
tap 0.3656 0.4288
for _ in $(seq 100); do
    grep -q '^\[\[apps.folder\]\]' "$WORK/config.toml" || break
    sleep 0.1
done
grep -q '^\[\[apps.folder\]\]' "$WORK/config.toml" && fail "the stacked folder was not deleted"
tap 0.93 0.169
grep -q 'exec "calculator"\|exec "calendar"\|exec "camera"\|exec "chess"\|exec "clock"' "$WORK/fake.log" && fail "a folder action started an app"
echo "ok: dragging apps makes and fills folders, a folder opens as a window, is renamed, apps come out, the folder is deleted, a second finger collects apps, the stage takes them"

# 9. Pinch the icons apart (3 rows -> 2), then together (-> 5, the most). Each pinch is
#    written into the config; no app is selected, held or started on the way.
send "down 0 0.6 0.5"; send "down 1 0.7 0.5"
for x in 0.58:0.72 0.56:0.74 0.54:0.76 0.52:0.78; do
    send "move 0 ${x%:*} 0.5"; send "move 1 ${x#*:} 0.5"
done
sleep 0.9
send "up 1"; send "up 0"
expect_in "$WORK/config.toml" '^rows = 2$'
sleep 0.3
shot 19-apps-two-rows
send "down 0 0.5 0.5"; send "down 1 0.8 0.5"
for x in 0.54:0.76 0.58:0.72 0.62:0.68 0.64:0.66; do
    send "move 0 ${x%:*} 0.5"; send "move 1 ${x#*:} 0.5"
done
send "up 0"; send "up 1"
expect_in "$WORK/config.toml" '^rows = 5$'
sleep 0.3
shot 20-apps-five-rows
grep -q '^favorites = \["org.example.Editor"\]' "$WORK/config.toml" || fail "the config lost its other settings"
grep -q '^\[\[apps.folder\]\]' "$WORK/config.toml" && fail "the deleted folder came back"
grep -q 'exec "calculator"\|exec "calendar"' "$WORK/fake.log" && fail "pinching started an app"
echo "ok: pinching changes the rows of the gallery, the config keeps them"

# 10. The config cannot be written (its temporary file is in the way): pinching apart
#     (5 rows -> 4) keeps the rows for now and shows a "Rows not saved" warning card.
mkdir "$WORK/config.toml.tmp"
send "down 0 0.6 0.5"; send "down 1 0.7 0.5"
for x in 0.59:0.71 0.58:0.72 0.57:0.73; do
    send "move 0 ${x%:*} 0.5"; send "move 1 ${x#*:} 0.5"
done
sleep 0.9
send "up 1"; send "up 0"
expect_in "$WORK/overlay.log" "Saving the rows:"
grep -q '^rows = 5$' "$WORK/config.toml" || fail "the config changed although it could not be written"
sleep 0.5
shot 21-apps-rows-not-saved
rmdir "$WORK/config.toml.tmp"
echo "ok: rows that cannot be saved show a warning card"
echo "all workspace, window and app tests passed"
