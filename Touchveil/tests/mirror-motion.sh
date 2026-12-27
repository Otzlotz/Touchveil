#!/usr/bin/env bash
# Double tap, rubber band and fling of the mirror's picture, tested in a headless Sway
# (no GPU, no input devices).
#
#   tests/mirror-motion.sh [path/to/touchveil-overlay] [screenshot dir]
#
# The overlay mirrors a second monitor; a stand-in for the daemon sends it two-finger
# touches and reads the mirror maps it sends back (they say which part of the monitor
# is shown where). Checks that
#   1. a two-finger double tap zooms in to double_tap_zoom and a second one back out,
#      and that no map reaches the daemon while the picture moves on its own,
#   2. dragging past the edge stretches the picture (it moves less than the fingers)
#      and it springs back when they lift,
#   3. a fast drag glides on after the fingers lift, and a finger stops the glide.
# With a screenshot dir, grim saves the zoomed and the stretched picture there.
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

cleanup() {
    jobs -p | xargs -r kill 2>/dev/null || true
    wait 2>/dev/null || true
    [ -n "${KEEP:-}" ] || rm -rf "$WORK"
}
trap cleanup EXIT

# A wallpaper with a grid of colored squares, so that zoom and position are visible.
python3 -I - "$WORK/grid.png" <<'EOF'
import struct, sys, zlib
w, h = 128, 72
def color(x, y):
    i = (x // 16) + (y // 18)
    return [(220, 60, 60), (60, 180, 90), (60, 110, 220), (240, 240, 240)][i % 4]
rows = b"".join(b"\0" + b"".join(bytes(color(x, y)) for x in range(w)) for y in range(h))
def chunk(kind, data):
    return struct.pack(">I", len(data)) + kind + data + struct.pack(">I", zlib.crc32(kind + data))
png = b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", struct.pack(">IIBBBBB", w, h, 8, 2, 0, 0, 0))
png += chunk(b"IDAT", zlib.compress(rows)) + chunk(b"IEND", b"")
open(sys.argv[1], "wb").write(png)
EOF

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
swaymsg -q output HEADLESS-1 resolution 1280x720
swaymsg -q create_output
swaymsg -q output HEADLESS-2 resolution 1280x720 position 1280 0
swaymsg -q output HEADLESS-2 background "$WORK/grid.png" stretch

cat >"$WORK/config.toml" <<'EOF'
[overlay]
monitor = "HEADLESS-1"
edge_hint = "off"
[mirror]
output = "HEADLESS-2"
max_zoom = 8.0
double_tap_zoom = 2.5
EOF

# The stand-in daemon drives the whole test; it exits non-zero on a failed check.
python3 -I - "$SOCK" "$BIN" "$WORK" "$SHOTS" <<'EOF'
import os, socket, subprocess, sys, threading, time

sock_path, binary, work, shots = sys.argv[1:5]
srv = socket.socket(socket.AF_UNIX)
srv.bind(sock_path)
srv.listen(1)
log = open(os.path.join(work, "overlay.log"), "w")
overlay = subprocess.Popen(
    [binary, "--socket", sock_path, "--config", os.path.join(work, "config.toml")],
    stdout=log, stderr=subprocess.STDOUT)
srv.settimeout(10)
conn = srv.accept()[0]

maps = []  # (time, None or (screen, target))
lock = threading.Lock()

def reader():
    for line in conn.makefile():
        w = line.split()
        if w[:1] != ["mirror-map"]:
            continue
        m = None
        if w[1] != "off":
            v = [float(x) for x in w[3:]]
            m = (v[0:4], v[4:8])
        with lock:
            maps.append((time.monotonic(), m))

threading.Thread(target=reader, daemon=True).start()

def send(line):
    conn.sendall((line + "\n").encode())

def last():
    with lock:
        return maps[-1][1] if maps else None

def fail(msg):
    print("FAIL:", msg)
    print("--- maps (last 8):", maps[-8:])
    overlay.kill()
    log.flush()
    print(open(os.path.join(work, "overlay.log")).read()[-3000:])
    sys.exit(1)

def wait_map(pred, timeout=3.0, what=""):
    end = time.monotonic() + timeout
    while time.monotonic() < end:
        m = last()
        if m and pred(m):
            return m
        time.sleep(0.05)
    fail(f"timed out waiting for {what}: last map {last()}")

def shot(name):
    if shots:
        subprocess.run(["grim", "-o", "HEADLESS-1", os.path.join(shots, name + ".png")])

W, H = 1280.0, 720.0
def n(x, y):
    return f"{x / W:.4f} {y / H:.4f}"

def two_down(a, b):
    send(f"down 0 {n(*a)}")
    send(f"down 1 {n(*b)}")

def two_move(a, b):
    send(f"move 0 {n(*a)}")
    send(f"move 1 {n(*b)}")

def prime(a, b, dx):
    # Small even steps until the pinch goes live (8 px), so that it starts with the
    # fingers' real distance; later steps move one finger at a time, which would
    # otherwise count as a zoom.
    for i in (1, 2):
        two_move((a[0] + dx * i, a[1]), (b[0] + dx * i, b[1]))

def two_up():
    send("up 0")
    send("up 1")

def close(a, b, eps=0.01):
    return abs(a - b) <= eps

send("open mirror")
wait_map(lambda m: close(m[1][2], 1.0), 10, "the first map")
time.sleep(0.5)

# 1. Double tap: zoom 2.5 at the middle shows 1/2.5 of the monitor, centered.
def double_tap(at):
    for _ in range(2):
        two_down((at[0] - 60, at[1]), (at[0] + 60, at[1]))
        time.sleep(0.08)
        two_up()
        time.sleep(0.1)

mark = len(maps)
double_tap((640, 360))
m = wait_map(lambda m: close(m[1][2], 0.4), 2, "zoom 2.5")
if not close(m[1][0], 0.3) or not close(m[1][1], 0.3):
    fail(f"double tap did not zoom at the middle: {m}")
if not any(mm is None for _, mm in maps[mark:]):
    fail("the map was not withdrawn while the picture zoomed")
print("ok: a two-finger double tap zooms in at the tapped point")
time.sleep(0.4)
shot("motion-1-double-tap")

# 2. Rubber band: drag slowly to the right, to the left edge of the monitor and on.
def slow_drag(x0, dx, steps=40):
    two_down((x0, 300), (x0 + 200, 300))
    prime((x0, 300), (x0 + 200, 300), 4 if dx > 0 else -4)
    for i in range(3, steps + 1):
        two_move((x0 + dx * i / steps, 300), (x0 + 200 + dx * i / steps, 300))
        time.sleep(0.016)
    time.sleep(0.3)  # rest, so that lifting does not fling

slow_drag(100, 960)  # the shown part starts 0.3 * 3200 = 960 px from the left edge
two_up()
time.sleep(0.2)
m = last()
if not close(m[1][0], 0.0, 0.003):
    fail(f"the first drag should end at the left edge: {m}")
slow_drag(300, 600)
m = last()
x = m[0][0] * W
# 600 px past the edge; the picture follows with resistance, at most a quarter of the
# window.
if not (50 < x < W * 0.25):
    fail(f"the picture did not stretch past the edge: left at {x:.0f} px ({m})")
print(f"ok: dragged 600 px past the edge, the picture follows {x:.0f} px")
shot("motion-2-stretched")
two_up()
m = wait_map(lambda m: close(m[0][0], 0.0, 0.002) and close(m[1][0], 0.0, 0.002), 2,
             "springing back")
print("ok: the picture springs back to the edge after lifting")
time.sleep(0.3)

# 3. Fling: a quick drag to the left of 200 px.
before = last()[1][0]
two_down((900, 400), (1100, 400))
time.sleep(0.05)
prime((900, 400), (1100, 400), -4)
for i in range(1, 9):
    two_move((900 - i * 25, 400), (1100 - i * 25, 400))
    time.sleep(0.012)
mark = len(maps)
two_up()
time.sleep(1.5)
after = last()[1][0]
drag = 200 / (W * 2.5)  # what the fingers moved, in parts of the monitor
if not after - before > drag * 1.5:
    fail(f"no glide: shown part moved {after - before:.3f}, the drag alone {drag:.3f}")
if not any(mm is None for _, mm in maps[mark:]):
    fail("the map was not withdrawn while the picture glided")
print(f"ok: a fast drag glides on ({after - before:.3f} instead of {drag:.3f})")

# A finger stops a glide.
two_down((900, 400), (1100, 400))
prime((900, 400), (1100, 400), -4)
for i in range(1, 9):
    two_move((900 - i * 25, 400), (1100 - i * 25, 400))
    time.sleep(0.012)
two_up()
time.sleep(0.08)
send(f"down 2 {n(640, 360)}")
caught = wait_map(lambda m: True, 1, "the map after the catch")
time.sleep(0.6)
send("up 2")
time.sleep(0.3)
if last() != caught:
    fail(f"the picture went on after the catch: {caught} -> {last()}")
print("ok: a finger stops the glide")

# 4. Double tap while zoomed goes back to the whole picture.
time.sleep(0.4)
double_tap((640, 360))
wait_map(lambda m: close(m[1][2], 1.0) and close(m[0][0], 0.0), 2, "zoom 1")
print("ok: a double tap while zoomed shows the whole picture again")
overlay.kill()
EOF
echo "all mirror motion tests passed"
