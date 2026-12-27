#!/usr/bin/env bash
# Test of setting up the mirror, in a headless Sway (no GPU, no input devices) with
# stand-ins for the daemon and for Hyprland's sockets.
#
#   tests/mirror-setup.sh [path/to/touchveil-overlay] [screenshot dir]
#
# Checks that
#   1. without [mirror] output, "Open mirror" in the tray menu asks for the monitor;
#      "Cancel" closes the overlay and changes nothing,
#   2. a tap on a monitor saves it in the config, tells the daemon, binds the mirror device
#      in Hyprland and opens the mirror; the next time the mirror opens at once,
#   3. a note in the mirror says when the daemon has no device for the monitor, and when
#      Hyprland does not take the binding, and goes away when it does,
#   4. without another monitor or with a config that cannot be written, the box says so,
#   5. the daemon is told when the config was changed by hand.
# Needs busctl, dbus-daemon, sway and grim.
set -euo pipefail

cd "$(dirname "$0")/.."
BIN=$(realpath "${1:-target/debug/touchveil-overlay}")
[ -x "$BIN" ] || { echo "not found: $BIN (cargo build -p touchveil-overlay)"; exit 1; }

WORK=$(mktemp -d)
trap 'rm -rf "$WORK"' EXIT
SHOTS=${2:-$WORK/shots}
mkdir -p "$SHOTS"
python3 -I - "$BIN" "$WORK" "$(realpath "$SHOTS")" config.example.toml <<'PY'
import glob, json, os, re, signal, socket, subprocess, sys, threading, time, tomllib

BIN, WORK, SHOTS, EXAMPLE = sys.argv[1:]
RUN = WORK + "/run"
os.mkdir(RUN, 0o700)
for k in list(os.environ):
    if k in ("WAYLAND_DISPLAY", "SWAYSOCK") or k.startswith("HYPRLAND"):
        del os.environ[k]
os.environ.update(HOME=WORK, XDG_RUNTIME_DIR=RUN, XDG_CONFIG_HOME=WORK + "/config",
                  XDG_DATA_HOME=WORK + "/data", DBUS_SESSION_BUS_ADDRESS=f"unix:path={RUN}/bus")
CONFIG = WORK + "/config.toml"
SOCK = RUN + "/touchveil.sock"
procs = []


def spawn(*args, log, **env):
    p = subprocess.Popen(args, stdin=subprocess.DEVNULL, stdout=open(f"{WORK}/{log}.log", "a"),
                         stderr=subprocess.STDOUT, env={**os.environ, **env}, start_new_session=True)
    procs.append(p)
    return p


def fail(text):
    print("FAIL:", text)
    print("--- overlay log")
    if os.path.exists(WORK + "/overlay.log"):
        lines = open(WORK + "/overlay.log").read().splitlines()
        print("\n".join([x for x in lines if x and not re.search("egl|mesa", x, re.I)][-25:]))
    sys.exit(1)


def wait(what, f, seconds=10):
    end = time.monotonic() + seconds
    while time.monotonic() < end:
        r = f()
        if r:
            return r
        time.sleep(0.05)
    fail(what)


# Hyprland's sockets: requests are answered, "configreloaded" makes the overlay bind again.
asked, refuse, events = [], [False], []


def hyprland():
    os.makedirs(RUN + "/hypr/test")
    cmds, ev = (socket.socket(socket.AF_UNIX) for _ in range(2))
    cmds.bind(RUN + "/hypr/test/.socket.sock")
    ev.bind(RUN + "/hypr/test/.socket2.sock")
    cmds.listen(8)
    ev.listen(1)

    def answer():
        while True:
            c = cmds.accept()[0]
            cmd = c.makefile().read()
            asked.append(cmd)
            c.sendall(b"error: refused" if refuse[0] and "mirror" in cmd else b"ok")
            c.close()

    def listen():
        while True:
            events.append(ev.accept()[0])

    for f in (answer, listen):
        threading.Thread(target=f, daemon=True).start()


class Daemon:
    def __init__(self):
        self.conn, self.lines, self.open = None, [], False
        self.sock = socket.socket(socket.AF_UNIX)
        self.sock.bind(SOCK)
        self.sock.listen(1)
        threading.Thread(target=self.listen, daemon=True).start()

    def listen(self):
        while True:
            self.conn = self.sock.accept()[0]
            for line in self.conn.makefile():
                line = line.strip()
                self.lines.append(line)
                if line.startswith("open") and not self.open or line == "close":
                    self.open = line != "close"
                    self.send(line)

    def send(self, line):
        self.conn.sendall((line + "\n").encode())

    def tap(self, x, y):
        self.send(f"down 0 {x / W:.4f} {y / H:.4f}")
        time.sleep(0.1)
        self.send("up 0")


def click(label):
    def menu():
        r = subprocess.run(["busctl", "--user", "--json=short", "call", "--", tray, "/MenuBar",
                            "com.canonical.dbusmenu", "GetLayout", "iias", "0", "-1", "0"],
                           capture_output=True, text=True)
        items = json.loads(r.stdout)["data"][1][2] if r.returncode == 0 else []
        for i in items:
            ident, props, _ = i["data"]
            if props.get("label", {}).get("data") == label and props.get("enabled", {}).get("data", True):
                return str(ident)
    subprocess.run(["busctl", "--user", "call", "--", tray, "/MenuBar", "com.canonical.dbusmenu",
                    "Event", "isvu", wait(f"{label} in the tray menu", menu), "clicked", "s", "", "0"],
                   check=True, capture_output=True)


def shot():
    return subprocess.run(["grim", "-t", "ppm", "-o", "HEADLESS-1", "-"], capture_output=True, check=True).stdout


def settled(name):
    last, same = shot(), 0
    for _ in range(60):
        time.sleep(0.1)
        now = shot()
        same = same + 1 if now == last else 0
        last = now
        if same >= 4:
            subprocess.run(["grim", "-o", "HEADLESS-1", f"{SHOTS}/{name}.png"], check=True)
            return now
    fail("the picture does not settle")


def closed():
    if daemon.open:
        daemon.open = False
        daemon.send("close")
    wait("the overlay to close", lambda: shot() == desktop)


def bottom(picture):
    """The strip where the note is."""
    return picture[-W * 3 * 70:]


def overlay():
    global tray
    daemon.conn, daemon.open = None, False
    p = spawn(BIN, "--socket", SOCK, "--config", CONFIG, "--monitor", "HEADLESS-1", log="overlay",
              HYPRLAND_INSTANCE_SIGNATURE="test")
    wait("the overlay to connect", lambda: daemon.conn)
    tray = f"org.kde.StatusNotifierItem-{p.pid}-1"
    return p


def stop(p):
    p.terminate()
    p.wait()


W, H = 1280, 800
# Buttons of the box: one row of monitors, "Cancel" below.
PICK, SECOND, CANCEL = (420, 426), (820, 426), (640, 504)
try:
    spawn("dbus-daemon", "--session", f"--address=unix:path={RUN}/bus", "--nofork", "--nopidfile", log="dbus")
    wait("the session bus", lambda: os.path.exists(RUN + "/bus"))
    spawn("sway", "-c", "/dev/null", log="sway",
          WLR_BACKENDS="headless", WLR_RENDERER="pixman", WLR_LIBINPUT_NO_DEVICES="1")
    os.environ["SWAYSOCK"] = wait("sway", lambda: glob.glob(RUN + "/sway-ipc.*"))[0]
    os.environ["WAYLAND_DISPLAY"] = os.path.basename(
        wait("sway's display", lambda: [x for x in glob.glob(RUN + "/wayland-*") if not x.endswith(".lock")])[0])
    sway = lambda c: subprocess.run(["swaymsg", "-q", c], stderr=subprocess.DEVNULL).returncode == 0
    wait("sway to answer", lambda: sway(f"output HEADLESS-1 resolution {W}x{H}"))
    sway("create_output")
    sway("create_output")
    hyprland()
    daemon = Daemon()

    example = open(EXAMPLE).read()
    with open(CONFIG, "w") as f:
        f.write(example)
    p = overlay()
    desktop = settled("0-closed")

    # 1. The box, and "Cancel".
    click("Open mirror")
    wait("the box", lambda: shot() != desktop)
    settled("1-box")
    daemon.tap(5, 5)
    time.sleep(0.3)
    if not daemon.open:
        fail("a tap next to the box closed it")
    daemon.tap(*CANCEL)
    wait("\"Cancel\" to close the overlay", lambda: not daemon.open)
    if open(CONFIG).read() != example:
        fail("\"Cancel\" changed the config")
    closed()
    print("ok: \"Open mirror\" asks for the monitor")

    # 2. The second monitor of the list.
    daemon.lines.clear()
    click("Open mirror")
    wait("the box again", lambda: shot() != desktop)
    settled("2-box")
    daemon.tap(*SECOND)
    wait("the map of the mirror", lambda: any(x.startswith("mirror-map HEADLESS-3 touch") for x in daemon.lines))
    if tomllib.load(open(CONFIG, "rb"))["mirror"].get("output") != "HEADLESS-3":
        fail("the monitor was not saved")
    if "reload" not in daemon.lines:
        fail("the daemon was not told")
    wait("the binding", lambda: any('touchveil-mirror-headless-3", output = "HEADLESS-3"' in a for a in asked))
    fine = settled("3-mirror")
    closed()
    click("Open mirror")
    wait("the mirror at once", lambda: shot() == fine)
    print("ok: a tap saves the monitor and opens the mirror")

    # 3. The notes.
    daemon.send("mirror-touch off")
    wait("the note about the device", lambda: bottom(shot()) != bottom(fine))
    settled("4-no-device")
    closed()
    click("Open mirror")
    wait("the mirror without the note", lambda: shot() == fine)
    refuse[0] = True
    events[-1].sendall(b"configreloaded>>\n")
    wait("the note about the binding", lambda: bottom(shot()) != bottom(fine))
    settled("5-not-bound")
    refuse[0] = False
    events[-1].sendall(b"configreloaded>>\n")
    wait("the note to go away", lambda: shot() == fine)
    closed()
    print("ok: notes say why touches do not arrive")

    # 5. Changed by hand while closed.
    daemon.lines.clear()
    with open(CONFIG, "a") as f:
        f.write("# changed\n")
    wait("the daemon to be told", lambda: "reload" in daemon.lines)
    print("ok: the daemon hears of changes by hand")

    # 4. What can go wrong: the same edge for the scratchpad, then no other monitor.
    stop(p)
    with open(CONFIG, "w") as f:
        f.write('[scratchpad]\nedge = "left"\n')
    before = open(CONFIG).read()
    p = overlay()
    click("Open mirror")
    wait("the box", lambda: shot() != desktop)
    box = settled("6-box")
    daemon.tap(*PICK)
    wait("the reason", lambda: shot() != box)
    settled("7-refused")
    if open(CONFIG).read() != before:
        fail("a config with a conflict was written")
    closed()
    sway("output HEADLESS-2 unplug")
    sway("output HEADLESS-3 unplug")
    click("Open mirror")
    wait("the box without monitors", lambda: shot() != desktop)
    settled("8-none")
    print("ok: the box says what is wrong")
    print("all mirror setup tests passed")
finally:
    for p in reversed(procs):
        try:
            os.killpg(p.pid, signal.SIGKILL)
        except ProcessLookupError:
            pass
PY
