#!/usr/bin/env bash
# Tray test of touchveil-overlay: the menu's entries over D-Bus, the overlay in a headless
# Sway (no GPU, no input devices) with a stand-in for the daemon.
#
#   tests/tray.sh [path/to/touchveil-overlay]
#
# Checks that
#   1. every "Open …" entry and "Edit layout" opens its view with the overlay closed, and
#      switches to the same view from every other one,
#   2. while the layout is edited, the others leave the editor open,
#   3. a request the daemon drops (a gesture is running) is forgotten: the next gesture
#      opens the panel; without the daemon a notification names the service, from the
#      icon, from a screenshot, and if the connection breaks while waiting,
#   4. "Edit config" (with a stand-in for Hyprland's command socket, and scripts as
#      programs) opens a terminal editor in a terminal, brings a window that took the file
#      to the front, does not start a second editor while one is slow, falls back to
#      $EDITOR, then to the folder in the default file manager, and last to a notification,
#   5. "Show log" opens the messages of this run, of the service (a script stands in for
#      journalctl) and of the run before, also the last ones of a crash.
# Needs busctl, dbus-daemon, sway, grim and xdg-mime.
set -euo pipefail

cd "$(dirname "$0")/.."
BIN=$(realpath "${1:-target/debug/touchveil-overlay}")
[ -x "$BIN" ] || { echo "not found: $BIN (cargo build -p touchveil-overlay)"; exit 1; }

WORK=$(mktemp -d)
trap 'rm -rf "$WORK"' EXIT
python3 -I - "$BIN" "$WORK" <<'PY'
import glob, json, os, re, signal, socket, subprocess, sys, threading, time

BIN, WORK = sys.argv[1:]
RUN = WORK + "/run"
os.mkdir(RUN, 0o700)
for k in list(os.environ):
    if k in ("WAYLAND_DISPLAY", "SWAYSOCK", "TERMINAL", "VISUAL", "EDITOR") or k.startswith("HYPRLAND"):
        del os.environ[k]
DATA = WORK + "/data"
PROGS = WORK + "/bin"
os.makedirs(DATA + "/applications")
os.makedirs(WORK + "/config")
os.mkdir(PROGS)
# Only the programs and desktop files made here count as installed.
os.environ.update(
    HOME=WORK, XDG_RUNTIME_DIR=RUN, XDG_CONFIG_HOME=WORK + "/config", XDG_DATA_HOME=DATA,
    XDG_DATA_DIRS=DATA, XDG_STATE_HOME=WORK + "/state", PATH=PROGS + ":" + os.environ["PATH"],
    XDG_CURRENT_DESKTOP="Hyprland", TERMINAL="testterm", LC_ALL="C.UTF-8",
    DBUS_SESSION_BUS_ADDRESS=f"unix:path={RUN}/bus", TOUCHVEIL_WORKSPACES_HYPRCTL=RUN + "/hypr.sock",
)
CONFIG = WORK + "/config.toml"
SOCK = RUN + "/touchveil.sock"
STARTED = WORK + "/started"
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


def script(name, text):
    with open(f"{PROGS}/{name}", "w") as f:
        f.write("#!/bin/sh\n" + text)
    os.chmod(f"{PROGS}/{name}", 0o755)


def started():
    return open(STARTED).read() if os.path.exists(STARTED) else ""


# Hyprland's command socket: windows is what j/clients lists, asked everything else.
windows, asked = [], []


def hypr():
    s = socket.socket(socket.AF_UNIX)
    s.bind(RUN + "/hypr.sock")
    s.listen(8)
    while True:
        c = s.accept()[0]
        cmd = c.makefile().read()
        if cmd == "j/clients":
            # A program opens a window by leaving a file here.
            extra = [json.load(open(f)) for f in glob.glob(WORK + "/window-*")]
            reply = json.dumps(windows + extra)
        elif cmd == "j/monitors":
            reply = "[]"
        else:
            asked.append(cmd)
            reply = "ok"
        c.sendall(reply.encode())
        c.close()


class Daemon:
    """Answers like the real one: opens only while idle."""

    def __init__(self):
        self.mode = "idle"
        self.conn = None
        if os.path.exists(SOCK):
            os.remove(SOCK)
        self.sock = socket.socket(socket.AF_UNIX)
        self.sock.bind(SOCK)
        self.sock.listen(1)
        threading.Thread(target=self.listen, daemon=True).start()

    def listen(self):
        self.conn = self.sock.accept()[0]
        for line in self.conn.makefile():
            line = line.strip()
            if line.startswith("open") and self.mode == "idle":
                self.open(line)
            elif line == "close":
                self.close()

    def open(self, line="open"):
        self.mode = "open"
        self.conn.sendall((line + "\n").encode())

    def stop(self):
        os.remove(SOCK)
        self.sock.close()
        self.conn.shutdown(socket.SHUT_RDWR)

    def close(self):
        self.mode = "idle"
        self.conn.sendall(b"close\n")


def busctl(*args):
    return subprocess.run(["busctl", "--user", "--json=short", "call", "--", tray, "/MenuBar",
                           "com.canonical.dbusmenu", *args], capture_output=True, text=True)


def click_icon():
    subprocess.run(["busctl", "--user", "call", "--", tray, "/StatusNotifierItem",
                    "org.kde.StatusNotifierItem", "Activate", "ii", "0", "0"], check=True, capture_output=True)


def told(text):
    """A notification with this text was shown."""
    return any(a.startswith("notify") and text in a for a in asked)


def click(label):
    r = wait("the tray's menu", lambda: (r := busctl("GetLayout", "iias", "0", "-1", "0")).returncode == 0 and r)
    for item in json.loads(r.stdout)["data"][1][2]:
        ident, props, _ = item["data"]
        if props.get("label", {}).get("data") == label:
            r = busctl("Event", "isvu", str(ident), "clicked", "s", "", "0")
            if r.returncode:
                fail(f"{label}: {r.stderr}")
            return
    fail(f"no entry {label}")


def shot():
    return subprocess.run(["grim", "-t", "ppm", "-o", "HEADLESS-1", "-"], capture_output=True, check=True).stdout


def settled():
    """The picture once it stopped changing."""
    last, same = shot(), 0
    for _ in range(60):
        time.sleep(0.1)
        now = shot()
        same = same + 1 if now == last else 0
        last = now
        if same >= 4:
            return now
    fail("the picture does not settle")


def closed():
    if daemon.mode != "idle":
        daemon.close()
    wait("the overlay to close", lambda: shot() == desktop)


try:
    spawn("dbus-daemon", "--session", f"--address=unix:path={RUN}/bus", "--nofork", "--nopidfile", log="dbus")
    wait("the session bus", lambda: os.path.exists(RUN + "/bus"))
    spawn("sway", "-c", "/dev/null", log="sway",
          WLR_BACKENDS="headless", WLR_RENDERER="pixman", WLR_LIBINPUT_NO_DEVICES="1")
    os.environ["SWAYSOCK"] = wait("sway", lambda: glob.glob(RUN + "/sway-ipc.*"))[0]
    os.environ["WAYLAND_DISPLAY"] = os.path.basename(
        wait("sway's display", lambda: [x for x in glob.glob(RUN + "/wayland-*") if not x.endswith(".lock")])[0])
    sway = lambda c: subprocess.run(["swaymsg", "-q", c], stderr=subprocess.DEVNULL).returncode == 0
    wait("sway to answer", lambda: sway("output HEADLESS-1 resolution 1280x800"))
    sway("create_output")

    with open(CONFIG, "w") as f:
        f.write('''[overlay]
monitor = "HEADLESS-1"
edge_hint = "off"
title = "Panel"
[mirror]
output = "HEADLESS-2"
[[widget]]
type = "button"
label = "Hello"
exec = "true"
col = 1
row = 1
''')
    threading.Thread(target=hypr, daemon=True).start()
    daemon = Daemon()

    def overlay(**env):
        global tray
        daemon.conn = None
        p = spawn(BIN, "--socket", SOCK, "--config", CONFIG, log="overlay", **env)
        wait("the overlay to connect", lambda: daemon.conn)
        tray = f"org.kde.StatusNotifierItem-{p.pid}-1"
        return p

    overlay()
    desktop = settled()

    # 1. Every view from the closed overlay, then from every other view.
    labels = ["Open overlay", "Open mirror", "Open streams", "Open touch apps", "Volume",
              "Open scratchpad", "Edit layout"]
    views = {}
    for label in labels:
        click(label)
        wait(f"{label} to open", lambda: shot() != desktop)
        views[label] = settled()
        closed()
    if len(set(views.values())) != len(labels):
        fail("two entries show the same picture")
    print("ok: every entry opens its view")
    for a in labels[:-1]:
        for b in labels:
            if a == b:
                continue
            click(a)
            wait(f"{a} to open", lambda: shot() == views[a])
            click(b)
            wait(f"{b} to open from {a}", lambda: shot() == views[b])
            closed()
    print("ok: every entry switches from every other view")

    # 2. The layout editor stays (a warning comes over it).
    click("Edit layout")
    wait("the layout editor", lambda: shot() == views["Edit layout"])
    click("Open scratchpad")
    wait("the warning", lambda: shot() != views["Edit layout"])
    if settled() == views["Open scratchpad"]:
        fail("the scratchpad took the layout editor's place")
    closed()
    print("ok: the layout editor stays open")

    # 3. Dropped by the daemon, then a gesture.
    daemon.mode = "gesture"
    click("Volume")
    wait("the notification", lambda: any("could not open" in a for a in asked))
    daemon.open()
    wait("the panel after a dropped request", lambda: shot() == views["Open overlay"])
    closed()
    print("ok: a dropped request is forgotten")

    # The connection breaks while the tray waits for an answer, then there is none.
    def no_service(what, act):
        asked.clear()
        act()
        wait(f"the notification about the service ({what})", lambda: told("service is not reachable"))

    daemon.mode = "gesture"
    click("Volume")
    no_service("connection lost", daemon.stop)
    no_service("icon", click_icon)
    no_service("screenshot", lambda: click("Screenshot to scratchpad"))
    time.sleep(2.2)
    if told("busy with a gesture"):
        fail("the touchscreen is blamed for the missing service")
    daemon = Daemon()
    wait("the overlay to reconnect", lambda: daemon.conn)
    daemon.open()
    wait("the panel after the service is back", lambda: shot() == views["Open overlay"])
    closed()
    print("ok: a missing service is named")

    # 4. Edit config.
    window = '{"address": "0x%s", "class": "%s", "title": "%s", "focusHistoryID": %d}'
    script("testterm", f'echo "terminal: $*" >>{STARTED}\necho \'{window % ("f1", "testterm", "ed", 0)}\' '
                       f'>{WORK}/window-1\nsleep 5\n')
    script("ed1", "exit 0\n")
    script("ed2", f'echo "editor: $*" >>{STARTED}\n')

    def desktop_file(name, text):
        with open(f"{DATA}/applications/{name}.desktop", "w") as f:
            f.write(f"[Desktop Entry]\nType=Application\nName={name}\n{text}")

    def default(app):
        with open(WORK + "/config/mimeapps.list", "w") as f:
            f.write(f"[Default Applications]\ntext/plain={app}.desktop\n" if app else "")

    def edit_config():
        for f in glob.glob(WORK + "/window-*") + glob.glob(STARTED):
            os.remove(f)
        asked.clear()
        click("Edit config")

    desktop_file("ed1", "Exec=ed1 %F\nTerminal=true\n")
    desktop_file("ed2", "Exec=ed2 %U\n")
    default("ed1")
    edit_config()
    wait("the terminal", lambda: started() == f"terminal: -e ed1 {CONFIG}\n")
    time.sleep(0.5)
    print("ok: a terminal editor opens in a terminal")

    # Runs already, on another workspace: takes the file, no new window.
    windows[:] = [json.loads(window % ("a1", "firefox", "Docs", 0)),
                  json.loads(window % ("a2", "ed2", "config.toml - Editor", 1))]
    default("ed2")
    edit_config()
    wait("the window to be focused", lambda: any("focus" in a and "0xa2" in a for a in asked))
    if started() != f"editor: {CONFIG}\n":
        fail(f"started: {started()}")
    print("ok: a window that took the file comes to the front")
    windows.clear()
    time.sleep(0.5)

    procs[-1].terminate()
    procs[-1].wait()
    daemon = Daemon()
    default(None)
    p = overlay(EDITOR="ed1 --flag")
    edit_config()
    wait("$EDITOR", lambda: started() == f"terminal: -e ed1 --flag {CONFIG}\n")
    print("ok: $EDITOR without a default app")

    # Runs, but its window takes longer than anyone waits.
    script("ed3", f'echo "slow: $*" >>{STARTED}\nsleep 25\n')
    desktop_file("ed3", "Exec=ed3 %F\n")
    default("ed3")
    time.sleep(0.5)
    edit_config()
    wait("the slow editor", started)
    time.sleep(1)
    click("Edit config")
    wait("the answer to a second click", lambda: told("still starting"))
    wait("the notification about the slow editor", lambda: told("ed3 has not shown a window yet"))
    log = lambda: open(WORK + "/overlay.log").read().count("no window showed up")
    wait("the end of the wait", log, 25)
    time.sleep(0.5)
    if started() != f"slow: {CONFIG}\n":
        fail(f"a second program was started: {started()}")
    click("Edit config")
    wait("Edit config to work again", lambda: started().count("slow:") == 2)
    print("ok: a slow editor stays the only one")

    p.terminate()
    p.wait()
    daemon = Daemon()
    overlay()
    # A file manager without the D-Bus interface that selects files.
    script("files", f'echo "folder: $*" >>{STARTED}\necho \'{window % ("f2", "files", "x", 0)}\' >{WORK}/window-2\n')
    desktop_file("files", "Exec=files %U\n")
    with open(WORK + "/config/mimeapps.list", "w") as f:
        f.write("[Default Applications]\ninode/directory=files.desktop\n")
    edit_config()
    wait("the folder", lambda: started() == f"folder: {WORK}\n")
    wait("the notification", lambda: any(a.startswith("notify") and "folder" in a for a in asked))
    time.sleep(0.5)
    print("ok: the folder without an editor")

    os.remove(f"{DATA}/applications/files.desktop")
    edit_config()
    wait("the notification", lambda: any(a.startswith("notify") and CONFIG in a for a in asked))
    print("ok: a notification if nothing opens")

    # 5. Show log.
    LOGS = WORK + "/state/touchveil"
    script("journalctl", 'echo "service says hello: $*"\n')
    default("ed2")
    mode = os.stat(LOGS + "/overlay.log").st_mode & 0o777
    if mode != 0o600:
        fail(f"the log's mode is {mode:o}")
    p = procs[-1]
    # A crash: the last lines must still get into the log.
    os.kill(p.pid, signal.SIGABRT)
    p.wait()
    daemon = Daemon()
    p = overlay()
    # A second start must not take the running one's log away.
    subprocess.run([BIN, "--socket", SOCK, "--config", CONFIG], capture_output=True, timeout=10)
    for f in glob.glob(WORK + "/window-*") + glob.glob(STARTED):
        os.remove(f)
    click("Show log")
    wait("the log in the editor", lambda: started() == f"editor: {LOGS}/touchveil-log.txt\n")
    text = open(LOGS + "/touchveil-log.txt").read()
    this, service, before = re.split("^=====.*=====$", text, flags=re.M)[1:]
    for what, part, want in [("this run", this, "Monitor: HEADLESS-1"), ("this run", this, f"config: {CONFIG}"),
                             ("the service", service, "service says hello: --user -u touchveil-daemon"),
                             ("the run before", before, "Edit config: No editor opened")]:
        if want not in part:
            fail(f"{what}: no \"{want}\" in the log:\n{text}")
    if "Edit config" in this:
        fail(f"the run before is mixed into this one:\n{text}")
    if "Monitor: HEADLESS-1" not in open(WORK + "/overlay.log").read().split("No editor opened")[-1]:
        fail("the messages no longer reach stderr")
    print("ok: the log of this run, the service and the run before")
finally:
    for p in reversed(procs):
        try:
            os.killpg(p.pid, signal.SIGTERM)
        except ProcessLookupError:
            pass
PY
echo "All tray checks passed."
