#!/usr/bin/env bash
# Tray icon test of touchveil-overlay: does the icon come up and stay, whatever the bar, the
# session bus and the monitor do? The menu's entries are in tests/tray.sh.
#
#   tests/tray-icon.sh [path/to/touchveil-overlay]
#
# In a headless Sway (no GPU, no input devices), with stand-ins for the bar and the daemon.
# Checks that
#   1. the icon is there while the configured monitor is not, says so, and works once the
#      monitor is plugged in (a click made before does not open the overlay then),
#      and a second start says that Touchveil is running,
#   2. the icon comes back after the bar went away while the icon was being registered,
#   3. a bar that never answers does not hold up the overlay, and the next bar gets the icon,
#   4. the same for a bar that stops answering later,
#   5. the icon appears if the session bus starts after the overlay.
# Needs busctl, dbus-daemon, sway and python3 with dbus and gi (python3-dbus, python3-gi).
set -euo pipefail

cd "$(dirname "$0")/.."
BIN=$(realpath "${1:-target/debug/touchveil-overlay}")
[ -x "$BIN" ] || { echo "not found: $BIN (cargo build -p touchveil-overlay)"; exit 1; }
PYTHON=""
for p in /usr/bin/python3 /usr/bin/python3.[0-9][0-9]; do
    if "$p" -c 'import dbus, gi' 2>/dev/null; then PYTHON=$p; break; fi
done
[ -n "$PYTHON" ] || { echo "python3-dbus and python3-gi are missing"; exit 1; }

WORK=$(mktemp -d)
trap 'rm -rf "$WORK"' EXIT
cat >"$WORK/bar.py" <<'PY'
# A bar's side of the tray. How it answers: ok, never ("hang"), or by ending ("die").
import os, sys
import dbus, dbus.service
from dbus.mainloop.glib import DBusGMainLoop
from gi.repository import GLib

DBusGMainLoop(set_as_default=True)
mode, bus = sys.argv[1], dbus.SessionBus()
NAME = "org.kde.StatusNotifierWatcher"


class Watcher(dbus.service.Object):
    @dbus.service.method(NAME, in_signature="s", async_callbacks=("ok", "err"))
    def RegisterStatusNotifierItem(self, item, ok, err):
        print("icon", item, flush=True)
        if mode == "ok":
            ok()
        elif mode == "die":
            os._exit(0)


watcher = Watcher(bus, "/StatusNotifierWatcher")
name = dbus.service.BusName(NAME, bus)
print("up", flush=True)
GLib.MainLoop().run()
PY
"$PYTHON" -I - "$BIN" "$WORK" <<'PY'
import glob, json, os, re, signal, socket, subprocess, sys, threading, time

BIN, WORK = sys.argv[1:]
for k in list(os.environ):
    if k in ("WAYLAND_DISPLAY", "SWAYSOCK") or k.startswith("HYPRLAND"):
        del os.environ[k]
RUN = WORK + "/run"
os.mkdir(RUN, 0o700)
os.environ.update(HOME=WORK, XDG_RUNTIME_DIR=RUN, XDG_CONFIG_HOME=WORK, XDG_STATE_HOME=WORK + "/state", LC_ALL="C.UTF-8",
                  DBUS_SESSION_BUS_ADDRESS=f"unix:path={RUN}/bus")
CONFIG, SOCK = WORK + "/config.toml", RUN + "/touchveil.sock"
procs, count = [], 0


def spawn(*args, **env):
    global count
    count += 1
    p = subprocess.Popen(args, stdin=subprocess.DEVNULL, stdout=open(f"{WORK}/{count}.log", "w"),
                         stderr=subprocess.STDOUT, env={**os.environ, **env}, start_new_session=True)
    p.log = f"{WORK}/{count}.log"
    procs.append(p)
    return p


def log(p):
    return open(p.log).read()


def fail(text):
    print("FAIL:", text)
    print("--- overlay log")
    print("\n".join([x for x in log(overlay).splitlines() if not re.search("egl|mesa|pw.conf", x, re.I)][-25:]))
    sys.exit(1)


def wait(what, f, seconds=10):
    end = time.monotonic() + seconds
    while time.monotonic() < end:
        r = f()
        if r:
            return r
        time.sleep(0.05)
    fail(what)


def stop(p):
    p.kill()
    p.wait()


def bus():
    if os.path.exists(RUN + "/bus"):
        os.remove(RUN + "/bus")
    p = spawn("dbus-daemon", "--session", f"--address=unix:path={RUN}/bus", "--nofork", "--nopidfile")
    wait("the session bus", lambda: os.path.exists(RUN + "/bus"))
    return p


def bar(mode="ok"):
    p = spawn(sys.executable, WORK + "/bar.py", mode)
    wait("the bar", lambda: "up" in log(p))
    return p


def icon(p, what):
    """The icon's bus name, once bar `p` was asked to show it."""
    return wait(what, lambda: re.findall("^icon (.+)", log(p), re.M))[-1]


def busctl(name, *args):
    r = subprocess.run(["busctl", "--user", "--json=short", "--timeout=5", args[0], "--", name, *args[1:]],
                       capture_output=True, text=True)
    return json.loads(r.stdout or "null") if r.returncode == 0 else None


def labels(name):
    r = busctl(name, "call", "/MenuBar", "com.canonical.dbusmenu", "GetLayout", "iias", "0", "-1", "0")
    items = [i["data"][1] for i in r["data"][1][2]] if r else []
    return {i["label"]["data"]: i.get("enabled", {}).get("data", True) for i in items if "label" in i}


class Daemon:
    """Counts the connections and answers `open`."""

    def __init__(self):
        self.conns, self.asked = [], []
        s = socket.socket(socket.AF_UNIX)
        s.bind(SOCK)
        s.listen(8)
        threading.Thread(target=self.run, args=(s,), daemon=True).start()

    def run(self, s):
        while True:
            c = s.accept()[0]
            self.conns.append(c)
            threading.Thread(target=self.read, args=(c,), daemon=True).start()

    def read(self, c):
        for line in c.makefile():
            self.asked.append(line.strip())


def start(config=""):
    global overlay
    with open(CONFIG, "w") as f:
        f.write(config)
    daemon.conns.clear()
    overlay = spawn(BIN, "--socket", SOCK, "--config", CONFIG)


def connected(what):
    wait(what, lambda: daemon.conns)


def shows(name, connected):
    wait(f"the menu (Open overlay {'on' if connected else 'off'})",
         lambda: labels(name).get("Open overlay") is connected)


try:
    session = bus()
    spawn("sway", "-c", "/dev/null",
          WLR_BACKENDS="headless", WLR_RENDERER="pixman", WLR_LIBINPUT_NO_DEVICES="1")
    overlay = procs[-1]
    os.environ["SWAYSOCK"] = wait("sway", lambda: glob.glob(RUN + "/sway-ipc.*"))[0]
    os.environ["WAYLAND_DISPLAY"] = os.path.basename(
        wait("sway's display", lambda: [x for x in glob.glob(RUN + "/wayland-*") if not x.endswith(".lock")])[0])
    sway = lambda c: subprocess.run(["swaymsg", "-q", c], stderr=subprocess.DEVNULL).returncode == 0
    wait("sway to answer", lambda: sway("output HEADLESS-1 resolution 1280x800"))
    daemon = Daemon()

    # 1. The monitor is not there yet.
    b = bar()
    start('[overlay]\nmonitor = "HEADLESS-2"\n')
    name = icon(b, "the icon without the monitor")
    menu = wait("the reason in the menu", lambda: (m := labels(name)) and any("HEADLESS-2" in x for x in m) and m)
    for entry, on in {"Open overlay": False, "Screenshot to scratchpad": False, "Edit config": True, "Show log": True, "Quit": True}.items():
        if menu.get(entry) is not on:
            fail(f"{entry} should be {'on' if on else 'off'} while waiting: {menu}")
    busctl(name, "call", "/StatusNotifierItem", "org.kde.StatusNotifierItem", "Activate", "ii", "0", "0")
    wait("the click to be answered", lambda: "Touchveil could not open." in log(overlay))
    sway("create_output")
    connected("the overlay after plugging in")
    shows(name, True)
    if any("HEADLESS-2" in x for x in labels(name)):
        fail("still says that it waits")
    time.sleep(0.5)
    if "open" in daemon.asked:
        fail("the click made while waiting opened the overlay")
    busctl(name, "call", "/StatusNotifierItem", "org.kde.StatusNotifierItem", "Activate", "ii", "0", "0")
    wait("the click to open", lambda: "open" in daemon.asked)
    print("ok: the icon is there without the monitor")

    # Started again, e.g. from the app menu because no icon was found.
    again = spawn(BIN, "--socket", SOCK, "--config", CONFIG)
    wait("the second start to say why it ends", lambda: "is already running" in log(again) and again.poll() == 0)
    if overlay.poll() is not None:
        fail("the second start ended the first")
    print("ok: a second start says that it is running")
    stop(overlay)
    stop(b)
    one = '[overlay]\nmonitor = "HEADLESS-1"\n'

    # 2. The bar ends while it is asked.
    b = bar("die")
    start(one)
    icon(b, "the first registration")
    b.wait()
    connected("the overlay")
    b = bar()
    shows(icon(b, "the icon after the bar restarted"), True)
    print("ok: the icon survives a bar that ends while registering")
    stop(overlay)
    stop(b)

    # 3. A bar that never answers.
    b = bar("hang")
    start(one)
    icon(b, "the first registration")
    connected("the overlay with a hanging bar")
    stop(b)
    b = bar()
    shows(icon(b, "the icon in the next bar"), True)
    print("ok: a hanging bar does not hold up the overlay")

    # 4. The next bar hangs, with the overlay running.
    stop(b)
    b = bar("hang")
    icon(b, "the registration with the hanging bar")
    # Losing the daemon changes the icon; the overlay must still connect again and answer.
    daemon.conns.pop().shutdown(socket.SHUT_RDWR)
    connected("the overlay to connect again with a hanging bar")
    daemon.conns[-1].sendall(b"open\n")
    config_error = "Config: "
    before = log(overlay).count(config_error)
    with open(CONFIG, "a") as f:
        f.write("mistake = 1\n")
    os.utime(CONFIG, (1, 1))
    daemon.conns[-1].sendall(b"close\nopen\n")
    wait("the event loop to go on", lambda: log(overlay).count(config_error) > before)
    stop(b)
    b = bar()
    shows(icon(b, "the icon after the hanging bar"), True)
    print("ok: a bar that stops answering does not hold up the overlay")
    stop(overlay)
    stop(b)

    # 5. The session bus comes later.
    stop(session)
    start(one)
    connected("the overlay without a session bus")
    session = bus()
    b = bar()
    shows(icon(b, "the icon after the bus started"), True)
    print("ok: the icon appears once there is a session bus")
finally:
    for p in reversed(procs):
        try:
            os.killpg(p.pid, signal.SIGKILL)
        except ProcessLookupError:
            pass
PY
echo "All tray icon checks passed."
