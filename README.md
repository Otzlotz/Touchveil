# Touchveil

**A touch manager for Hyprland.** Swipe in from the edge of your touchscreen and a panel
slides out of a wall of fog: your own buttons, toggles, sliders, displays and graphs, a live
mirror of your other monitors, an overview of all workspaces and windows, a
gallery of your apps, a scratchpad to draw on, and live video that other programs send. While the panel is open, touches only reach Touchveil. When it is
closed, the touchscreen works as usual.

![The control panel slides in from the right edge of a 2560×720 touchscreen](docs/screenshots/panel.png)

## Features

- **Control panel:** buttons, toggles, multi-state switches, sliders and displays that run
  shell commands, with icons if you like, and
  graphs of CPU, memory, temperatures, GPU, network or any command, in a
  grid you lay out yourself, by hand in the config or with the finger in the layout
  editor (✎). Ready-made widgets for volume, brightness, microphone, media keys, time and
  battery.
- **Layout editor:** ✎ next to ✕ turns the panel into an editor. Drag widgets to move
  them (onto one of the same size swaps the two), drag the corner handle to resize, × to
  delete, the handle at the panel's edge to make it wider or narrower, ▦ for more or fewer
  columns and rows, ↶ to undo. *+ Widget* (or a tap on an empty cell) adds a widget of any
  type or a ready-made one (clock, volume, power profile, CPU graph …): it is shown in the
  grid at once, but stays only after *Add* below its settings; a tap on a widget
  opens its settings: commands and labels typed with your keyboard, numbers, colors, the
  lines of a graph and the cases of a switch, and ▶ *Test* to try a command. *Done* writes
  it into your config (comments stay, the old file is kept as `config.toml.bak`), *Cancel*
  throws it away.
- **Mirror:** shows another monitor fullscreen on the touchscreen. Tap and drag on it as
  if you were there, pinch to zoom, drag two fingers to move. For apps that ignore touch,
  it can drive the mouse pointer instead.
- **Workspace overview:** every workspace as a tile with a live preview. Tap one to look
  at it, or move it to another monitor.
- **Window overview:** every window as a tile, most recently used first, like Alt+Tab.
  Tap to look, *Switch* to focus it or move it to another monitor.
- **Scratchpad:** a note of pages that always stays. Pen, marker, eraser, shapes, lasso,
  undo, text boxes typed with your keyboard, pictures from the clipboard or a file (traced
  into vector shapes on request, or cropped); exports to Markdown, SVG, PDF and PNG (one
  page or all), or copies the note as a picture. Turn pages with three fingers.
- **Screenshots to mark up:** a hotkey (`touchveil-overlay --screenshot`, e.g.
  `bind = SUPER, Print, exec, touchveil-overlay --screenshot` in Hyprland) puts a picture
  of the focused monitor on a new scratchpad page as its background, ready to draw on.
- **App gallery:** a view of its own (opened by the `apps` widget): the installed apps as
  large icons that scroll sideways, the selected one big on the left. Tap to select,
  double-tap to start, on a workspace you pick (Hyprland). Pinch for fewer or more rows.
  Folders work like on a phone: hold an icon to edit, drag an app onto
  another to make a folder, onto a folder to put it in, or out of an open folder; tap a
  folder's name to rename it. While editing, a tap on a folder puts it large on the left
  as a drop target, and a second finger collects more apps into the one you carry.
- **Streams:** live video that other programs send through PipeWire (a GStreamer
  pipeline, OBS's virtual camera, your own program) as tiles with live previews; tap one
  to see it fullscreen and zoom. Programs can take touches on their stream as well.
- **Touch apps:** your own programs, games and mods that show a picture on the
  touchscreen (a stream with `touchveil.mode=app`) get a list of their own and, shown
  fullscreen, every finger right away, multitouch included. One that asks to be shown
  gets a box: *Show*, *Always show* or *Not now*. The panel gesture lays the panel over the
  app while it keeps running (*Leave app* in the panel leaves it), and a finger
  up from the bottom edge opens a bar with the screen and all touch apps to switch. With
  Touchveil closed, two fingers from there open the same bar (`[switcher]`). An
  app you leave is told to pause, and *Touch apps* opens it again.
  The [SDK](Touchveil/crates/sdk/README.md) (`libtouchveil`, for Rust, C, C++, C# and Java) makes
  one in a few lines: frames in (from the CPU or straight from the GPU), touches out.
  An app can put buttons over its picture that Touchveil draws, and you can lay your own
  widgets over any touch app (`[[streams.overlay]]`), e.g. a button that sends a key to
  the game. `touchveil-check` tests the connection step by step and says what to fix.
- **Volume panel:** every app that plays sound as a large slider, like a mixing desk,
  with the default output on top; drag from anywhere on a slider, double-tap for 100 %,
  mute below. Through PipeWire, no commands to set up. A `volume` widget opens it or is
  a live slider of the default output.
- **Your own gestures:** swipes, taps, holds and pinches with three or more fingers
  anywhere, or swipes from any edge or corner, each running a Hyprland dispatcher or a
  command (`[[gestures]]`). Swipes can repeat while you drag, e.g. for brightness. A short
  hint shows what fired.
- **Tray icon** with *Open overlay*, *Open streams*, *Open touch apps*, *Volume*, *Open scratchpad*, *Screenshot to
  scratchpad*, *Edit layout*, *Edit config*, *Show log* and *Quit*.

## Screenshots

Taken in a headless Sway at the size of a Corsair Xeneon Edge (2560×720) or 1280×800.

| | |
|---|---|
| ![Mirror](docs/screenshots/mirror.png) **Mirror** of another monitor, here a region of it | ![Scratchpad](docs/screenshots/scratchpad.png) **Scratchpad** with pen, marker, shapes and an arrow |
| ![Workspace overview](docs/screenshots/workspaces.png) **Workspace overview** with live previews | ![Window overview](docs/screenshots/windows.png) **Window overview**, like Alt+Tab |
| ![Streams](docs/screenshots/streams.png) **Streams** from other programs (GStreamer test pictures) | ![Warning](docs/screenshots/warning.png) **Warnings** as yellow cards, pushed away into a badge |
| ![Scratchpad text](docs/screenshots/scratchpad-picture.png) **Scratchpad** text box and its options | ![App gallery](docs/screenshots/apps.png) **App gallery**, double tap starts an app |

## Install

You need Hyprland, Rust 1.92 or newer and a few libraries:

```sh
# Arch
sudo pacman -S --needed rust libxkbcommon fontconfig wayland mesa pipewire clang
# Debian/Ubuntu (their cargo is often too old, so Rust comes from rustup)
sudo apt install rustup build-essential libxkbcommon-dev libfontconfig-dev libwayland-dev libegl-dev pkg-config \
    libpipewire-0.3-dev libclang-dev
rustup default stable
# Fedora
sudo dnf install cargo libxkbcommon-devel fontconfig-devel wayland-devel mesa-libEGL-devel \
    pipewire-devel clang-devel
```

PipeWire and clang are only needed for streams; without them, `install.sh` builds
Touchveil without streams.

```sh
cd Touchveil
./install.sh
```

This builds Touchveil, installs it to `~/.local/bin`, creates your config, sets up access
to the touchscreen (asks for `sudo` once) and starts the background service. To start the
overlay with Hyprland (0.57 and later), add to `~/.config/hypr/hyprland.lua`:

```lua
hl.on("hyprland.start", function()
    hl.exec_cmd("~/.local/bin/touchveil-overlay")
end)
```

Older versions read `~/.config/hypr/hyprland.conf` instead:

```ini
exec-once = ~/.local/bin/touchveil-overlay
```

**Update:** `git pull && ./install.sh` (your config is kept).
**Uninstall:** `./install.sh --uninstall`.

## Use

| Gesture | What happens |
|---------|--------------|
| Two fingers in from the right edge | Opens the panel. Let go after about halfway, or flick. |
| Two fingers in from the opposite edge | Opens the mirror (once it is [set up](#set-up-the-mirror)). |
| Two fingers down from the top edge | Opens the scratchpad. |
| Push the panel back, tap next to it, or ✕ | Closes it. |
| In the mirror: pinch / two-finger drag | Zoom / move the picture; a quick drag glides on, a touch stops it. |
| In the mirror: double tap with two fingers | Zoom in there, or back out to the whole picture. |
| In the mirror: three fingers sideways | Switch to the next mirrored monitor. |
| In the mirror: one finger | Touches the mirrored monitor. |
| In a stream: one finger / two fingers | Goes to the sending program, if it takes touches / zoom. |

### Set up the mirror

1. Pick *Open mirror* in the tray menu and tap the monitor to show. Without a tray, set it in
   the config instead (`hyprctl monitors` lists the names):

   ```toml
   [mirror]
   output = "DP-1"
   ```

2. From then on, two fingers in from the edge across from the panel open the mirror too.
3. One finger on the picture touches that monitor. For apps that ignore touch, set
   `input = "pointer"` under `[mirror]`: the finger then moves the mouse pointer and clicks.

Nothing has to be added to Hyprland's config, and no restart is needed: Touchveil creates a
virtual touchscreen for the monitor and binds it there itself.

## Configure

Everything lives in `~/.config/touchveil/config.toml`. It starts as a copy of
[`config.example.toml`](Touchveil/config.example.toml), which documents every option and
contains the ready-made widgets. Changes apply within two seconds, or when you open the
overlay next; only `device`, `rotate` and `socket` need
`systemctl --user restart touchveil-daemon`. If the file has a mistake, the old settings stay
and the overlay shows the error.

After an update, your config may not explain the newest options yet. A box offers once, after
the start, to add the missing explanations; later `touchveil-overlay --update-config` does
the same. Your settings, widgets and own comments stay, and the old file is kept as
`config.toml.old`.

The settings you are most likely to need:

```toml
[overlay]
monitor = "DP-3"      # the touchscreen, if Touchveil picks the wrong monitor (hyprctl monitors)

[gesture]
edge = "right"        # or left, top, bottom, or a corner
fingers = 2           # 1 makes it easier to open
strip_width = 0.04    # wider edge zone = easier to hit

[mirror]
output = "DP-1"       # the monitor to show in the mirror
```

A widget looks like this (`type` is `button`, `toggle`, `switch`, `slider`, `display`, `graph`, `mirror`,
`workspaces`, `windows`, `apps`, `scratchpad`, `streams`, `touchapps` or `stream`):

```toml
[[widget]]
type = "slider"
label = "Volume"
exec = "wpctl set-volume @DEFAULT_AUDIO_SINK@ {value}%"
value = "wpctl get-volume @DEFAULT_AUDIO_SINK@ | awk '{print $2 * 100}'"
unit = "%"
col = 1
row = 2
w = 4
```

The app gallery (`[apps]`) lists every app with a desktop entry. Rows, favorites and
folders are kept there; the overlay writes rows and folders back when you change them by
touch, and leaves the rest of the file as it is:

```toml
[apps]
rows = 3                          # 2 to 5; pinch or + / - change and save it
favorites = ["firefox", "kitty"]  # desktop file ids (file name without .desktop)
terminal = "kitty"                # for apps that run in a terminal
folder_preview = 9                # small icons on a folder: 9 or 4
edit_tint = 0.12                  # accent tint of the background while editing folders

[[apps.folder]]
name = "Games"
apps = ["steam", "org.prismlauncher.PrismLauncher"]
```

Your own gestures run a Hyprland dispatcher (the text after `hyprctl dispatch`) or a
command:

```toml
[[gestures]]
kind = "swipe"        # swipe, tap, hold or pinch (3+ fingers anywhere), or edge
fingers = 3
direction = "left"
dispatch = "workspace e+1"

[[gestures]]
kind = "edge"
edge = "left"
fingers = 1
direction = "up"
exec = "brightnessctl -q set 5%+"
repeat = 0.05         # again every 5 % of the screen while dragging
```

## Troubleshooting

- **No tray icon:** your bar needs a tray (Waybar: the module `"tray"`); Hyprland alone has
  none. `busctl --user status org.kde.StatusNotifierWatcher` fails if no bar offers one.
  Touchveil works without it, through its gestures.
- **"Touchveil could not start":** the desktop has to support layer-shell, as Hyprland and
  Sway do; GNOME does not.
- **"No permission" for the touchscreen:** run `./install.sh` again. It relies on logind
  handing out devices (`uaccess`); without systemd-logind or elogind, give your user access
  to `/dev/uinput` and the touchscreen's `/dev/input/event*` yourself.
- **Tray says "Service not reachable":** `systemctl --user enable --now touchveil-daemon`
- **"Edit config" opens the wrong editor:** it takes the default app for text files, e.g.
  `xdg-mime default micro.desktop text/plain application/toml`. An editor like micro runs in
  `[apps] terminal`. Without an editor, the file manager shows the folder.
- **No read access to /dev/input:** run `./install.sh` again.
- **Wrong touch device:** set `device = "..."` at the top of the config (`libinput list-devices`)
  and run `systemctl --user restart touchveil-daemon`.
- **The overlay is on the wrong monitor:** set `monitor = "..."` under `[overlay]`
  (`hyprctl monitors`) and restart the overlay.
- **Touches are rotated:** set `rotate = 90` (or `180`, `270`) at the top of the config and run
  `systemctl --user restart touchveil-daemon`.
- **The mirror does not open:** set the monitor, see [Set up the mirror](#set-up-the-mirror).
- **Touches in the mirror do nothing or land on another monitor:** a note at the bottom of the
  mirror says what is wrong.
  - *no virtual touchscreen*: `journalctl --user -u touchveil-daemon` has the reason; run
    `./install.sh` again if access to `/dev/uinput` is missing.
  - *Hyprland did not bind them*: run `touchveil-overlay` in a terminal to see Hyprland's
    answer, or bind the device yourself in `hyprland.lua` and set `bind = false` under
    `[mirror]`: `hl.device({ name = "touchveil-mirror-dp-1", output = "DP-1", transform = 0 })`.
  - No note: the app may ignore touch; try `input = "pointer"` under `[mirror]`.
- **An app is missing in the gallery:** its desktop entry has `NoDisplay=true`, is
  limited to other desktops (`OnlyShowIn`), or its `TryExec` program is not installed.
- **"Layout not saved":** the config changed on disk while the editor was open (edit it
  again), or the file cannot be written. *Done* keeps the old file as `config.toml.bak`.
- **"Folders not saved":** the overlay could not write the config file (missing,
  read-only, or `[apps]` written as an inline table).
- **"Touchveil was built without streams":** install PipeWire's headers and clang (see
  Install) and run `./install.sh` again.
- **A stream is missing:** `pw-cli ls Node` shows what PipeWire has; it needs `media.class`
  `Video/Source` or `Stream/Output/Video`. Webcams need `[streams] cameras = true`.

To try streams, send a test picture:

```sh
gst-launch-1.0 videotestsrc ! pipewiresink mode=provide \
    stream-properties="p,media.class=Video/Source,node.description=Test"
```

How a program of your own takes touches on its stream (`touchveil.input`), and how it
becomes a touch app, is in [DEV.md](Touchveil/DEV.md#streams).

Logs: *Show log* in the tray opens the overlay's messages since its start, the service's
last ones and those of the overlay's run before (e.g. after a crash) in your text editor.
The overlay's are in `~/.local/state/touchveil/`; the service's:
`journalctl --user -u touchveil-daemon -f`.

## Development

How it works, building from source and testing: [DEV.md](Touchveil/DEV.md).

## License

Touchveil is licensed under [AGPL-3.0-or-later](LICENSE). The SDK in
[`Touchveil/crates/sdk`](Touchveil/crates/sdk) is licensed under
[MIT](Touchveil/crates/sdk/LICENSE-MIT) or
[Apache-2.0](Touchveil/crates/sdk/LICENSE-APACHE), at your option, so that programs of any
license can use it.
