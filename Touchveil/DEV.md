# Touchveil: developer notes

Everything a user doesn't need to know: how Touchveil works, all the knobs, building,
testing and the patched layer-shika. For installing and using it, see [README.md](../README.md).

## How it works

- **touchveil-daemon** (systemd user service) grabs the touchscreen exclusively
  (`EVIOCGRAB`) and forwards normal touches through a virtual device (`Touchveil virtual
  touchscreen`). When an overlay is connected, the edge gesture and all touches while the
  overlay is open go to the overlay instead, over a Unix socket
  (`$XDG_RUNTIME_DIR/touchveil.sock`). If the touchscreen is missing or unplugged, the
  service waits and takes it over again when it is back.
- **touchveil-overlay** (app with tray icon) draws the panel with Slint on a Wayland
  layer-shell surface. Its input region is empty: it gets all touches from the daemon, so
  touches and clicks pass through the invisible surface. While the overlay is closed
  nothing runs: no polling, no redrawing. Only one instance runs at a time (lock file next
  to the socket). If its monitor is not there at start, it waits for it (blocking on
  `wl_registry` events of its own Wayland connection, no polling). A thread watches the
  monitor's `wl_output` global; when it goes away (unplugged, turned off), the overlay
  starts itself over with the same arguments (`exec`, same process) after 0.5 s and waits
  again. If the event loop does not get to it within 3 s (a frame that was being drawn
  when the monitor went away can block it in the swap for good), the watching thread
  starts over itself. The monitor it was on is passed as `--monitor`, so it does not move to another
  monitor that happens to be the only one left. That also drops and reconnects the daemon connection and the tray icon.
  Without `[overlay] monitor` and with several monitors (`crates/overlay/src/outputs.rs`)
  it takes the one whose physical size matches the touchscreen's (range / resolution of
  its axes, read from the daemon's virtual device, else from the only touchscreen; many
  report no resolution), else the only built-in one, else the first. The first is just a
  guess: the overlay shows a note, does not bind the virtual touchscreen to it, and
  restarts with `--guessed-monitor` instead of `--monitor`.
- **touchveil-common** holds what both share: edges and rotation, the socket protocol,
  paths and the instance lock.

`install.sh` copies `packaging/70-touchveil.rules` to `/etc/udev/rules.d/`, which gives the
logged-in user access to touchscreens and `/dev/uinput` via `uaccess` (no group, no
re-login), loads the `uinput` module at boot, installs the binaries to `$PREFIX/bin`
(default `~/.local`), the app entry with its icon and the `touchveil-daemon` user service.

### The gesture

The daemon sorts every finger into a role:

- A finger that lands in the **edge strip** (`strip_width`, corners are twice as big)
  while an overlay is connected and closed becomes a *candidate*. Its events are buffered.
- When `fingers` candidates are down, the **gesture** starts: their events are swallowed
  and the daemon sends the progress (inward distance / `travel`, 0..1) to the overlay,
  which moves the panel with the fingers.
- On release, the overlay opens if the progress is at least `open_threshold`, or if the
  fingers were **flicked** inward (`fling`: speed over the last 100 ms of at least 1.5
  progress/s, and progress of at least 0.1). A fast flick back to the edge cancels even
  above the threshold.
- A candidate that leaves the strip (with some slack) or is lifted before the gesture
  starts becomes a normal touch; its buffered events are replayed, so apps see the whole
  movement. With `arm_window_ms > 0`, a candidate is also released after that time
  (default `0` = no time limit). The trade-off: without a time limit, holding or dragging
  right at the edge only reaches apps once the finger leaves the edge or is lifted.
- While the overlay is open, all new touches go to it; the overlay does its own hit
  testing.
- **Mirror gesture:** with `[mirror] output` set and `trigger = "edge"`, a second gesture
  with its own `edge` (default: across from `[gesture] edge`) and `fingers` opens the mirror
  instead of the panel. Strip width, `travel`, `open_threshold` and `fling` are shared.
  Each edge finger remembers which gesture it belongs to; where a corner overlaps the
  other gesture's edge, the corner wins. The mirror edge must differ from the panel edge,
  otherwise the daemon logs it and turns the mirror gesture off. The edge hint is only shown
  for the panel gesture.
- **Scratchpad gesture:** with `[scratchpad] gesture = true` (default) a third gesture
  opens the scratchpad. Its `edge` is the configured one or else the first of top, bottom,
  left and right that the panel and the mirror gesture do not use (top with the defaults);
  `fingers` defaults to `[gesture] fingers`. A configured edge that another gesture uses
  turns it off (logged; the overlay shows the error). Where several start zones overlap,
  corners win, then panel, mirror, scratchpad.
- **Switcher gesture:** with `[switcher] gesture = true` (default) a fourth gesture opens the
  bar with the screen and the touch apps. Its `edge` is the configured one or else the
  bottom, or the first free one if another gesture has the bottom; `fingers` defaults to
  `[gesture] fingers`. Off with `[streams] app_mode = false`. A custom gesture at the same
  edge wins.
- **Custom edge gestures** (`[[gestures]]` with `kind = "edge"`) are further targets
  after these, with the same strip, buffering and hint. Instead of a progress they
  fire `gesture <index> <step>` once the fingers went `distance` along `direction`
  (default: into the screen), and again every `repeat` further; nothing opens, and on
  release the fingers end without reaching the apps.
- **Custom gestures anywhere** (`swipe`, `tap`, `hold`, `pinch`, 3 or more fingers) only
  exist while the overlay sent some. Then every new finger outside the start zones
  becomes *gathered* (`Gather`): its events are held back, and fingers that land while
  the group is undecided join it. Every frame and every 20 ms `gestures::decide` looks
  at the group: it waits while more fingers may still come (`[gesture] gather_ms`, 60 by
  default) or the movement is still small; it **fires** when a swipe went `distance`
  along its direction (at least twice as far as across), a pinch shrank to 0.6 or grew to
  1.6 of its spread, a hold rested `hold_ms`, or all fingers lifted within 300 ms without
  moving (tap); it **rejects** when the finger count fits nothing, the movement fits no
  gesture, or after 2 s. A fired group is swallowed (`Taken`, the held back events are
  dropped, fingers that come later too; a swipe with `repeat` fires again as it goes on).
  A rejected group goes to the apps with everything it did, only later; a single finger
  on its own waits `gather_ms` at most. Without such gestures nothing is held back.
- Without a connected overlay, the daemon forwards everything, edge swipes included.

### Socket protocol

Line-based text, see `crates/common/src/protocol.rs`.

| Daemon → overlay | Meaning |
|------------------|---------|
| `progress <0..1>` | Gesture progress (`0` also means the gesture was cancelled). |
| `mirror-progress <0..1>` | Progress of the mirror gesture (`0`: cancelled). |
| `open` / `close` | Open or close the overlay. |
| `open mirror` | Open straight into the mirror. |
| `scratchpad-progress <0..1>` | Progress of the scratchpad gesture (`0`: cancelled). |
| `open scratchpad` | Open straight into the scratchpad. |
| `switcher-progress <0..1>` | Progress of the switcher's gesture (`0`: cancelled). |
| `open switcher` | Open straight into the switcher. |
| `down <slot> <x> <y>`, `move …`, `up <slot>` | Touches while open, normalized 0..1 and already rotated. |
| `hint <x> <y>` / `hint off` | A finger is in the edge strip (edge hint). |
| `pointer down <x> <y>`, `pointer move …`, `pointer up` | Pointer mode of the mirror: a finger on the picture, as a position on the mirrored monitor. |
| `mirror-touch off` | Single touches on the shown mirror cannot reach its monitor (no mirror device). |
| `gesture <index> <step>` | Custom gesture `index` (in the order of the last `gestures` line) fired; `step` counts repeats from 0. |

| Overlay → daemon | Meaning |
|------------------|---------|
| `open` | Open without the gesture (tray). |
| `open mirror` | Open the mirror without the gesture (tray). |
| `open scratchpad` | Open the scratchpad without the gesture (tray). |
| `close` | Close and give the touchscreen back. |
| `reload` | The config file may have changed: read it again (sent on connect and after every change). |
| `gestures <gather_ms> <shape>…` | The custom gestures (at most 32), sent on connect and whenever they change; a shape is `kind,fingers,direction,edge,distance,hold_ms,repeat`. |
| `mirror-map <monitor> touch\|pointer <12 numbers>` / `mirror-map off` | The mirrored monitor, how single touches are passed on, where the mirror's picture is, what part of the mirrored monitor it shows and where its ✕ is (three rectangles x y w h, normalized); `off`: the mirror is not shown. |

If the overlay does not read for 200 ms, the daemon drops the connection and frees the
touchscreen.

### Custom gestures

The overlay owns `[[gestures]]` (`crates/overlay/src/gestures.rs`): it checks each entry
(`dispatch` or `exec`; at least 3 fingers away from the edges, so one and two finger
scrolling and zooming stay with the apps; an edge that no other gesture uses), leaves bad
ones out with a warning, and sends the shapes of the rest to the daemon. The daemon
never reads them from the file, so it needs no reload and no session environment, and
the indices always match what the overlay has. On `gesture <index> <step>` the overlay
(`app/gestures.rs`) runs `exec` with `sh -c` or sends `dispatch <text>` to Hyprland's
socket (exactly what `hyprctl dispatch <text>` sends, so the old and the Lua syntax both
work), and shows a pill in the middle of the screen for 0.9 s with an arrow and the
`label` (`×N` for repeats; `feedback = false` turns it off). While the overlay is
closed it looks at the config file every 2 s, so gesture changes apply without opening it.

**Test:** the recognizer and the router have unit tests (`gestures.rs`, `router/tests.rs`:
a swipe fires and never reaches the apps, a lone finger is replayed with all it did,
taps, holds, custom edges with repeats). `tests/gestures.sh` checks the overlay side in a
headless Sway with a fake daemon: the shapes it sends (and the warning for a bad entry),
that `gesture` lines run the command, show and hide the pill, count repeats, and that a
config change while closed sends the new shapes.

### Commands and timeouts

Widget commands run via `sh -c` in their own process group, so a timeout kills the whole
tree. Defaults: `state`, `value` and slider commands 2 s, display and toggle commands 5 s;
`timeout_ms` (100 to 600000) changes this per widget. A display that times out shows "–".
Buttons have no timeout and may start long-running programs. Read commands (`state`,
`value`, displays) also have anything they leave in the background killed after reading;
toggle and slider commands may start background programs.

Each slider has its own worker: while a command runs, newer values replace the pending
one, so dragging never piles up processes and the last value always runs. A toggle
ignores taps while its command is still running.

### Mirror

`[mirror]` and the `mirror` widget show another monitor fullscreen on the touchscreen
(`crates/overlay/src/mirror.rs`, view in `app/mirror.rs`). A thread with its own Wayland
connection captures the monitor with `wlr-screencopy` (`capture_output_region` when
`region` is set) into a shared memory buffer, converts it to RGBA and hands it to the event
loop through a one-frame slot: if the last frame was not shown yet, the new one replaces it.
After the first frame it uses `copy_with_damage`, so a static picture costs nothing; `fps`
caps the rate. While the mirror is closed the thread sleeps. Errors (monitor missing,
screencopy not supported) are shown in the mirror view and retried every 2 s.

Opened from the panel's widget, ✕ goes back to the panel; opened directly (mirror gesture,
tray menu "Open mirror"), ✕ closes the overlay. While the mirror gesture is dragged, the
mirror fades in with its progress.

**Setting it up** (`app/mirror_box.rs`): while no monitor is set, "Open mirror" in the tray
menu lists the other monitors in a box (drawn like the config box, `box_draw`). The one that
is tapped is written into the config file as `[mirror] output`
(`config::save_mirror_output`: the example's commented out line becomes the setting), then
the mirror opens.

**When touches do not arrive**, a note at the bottom of the mirror says so (`touch_note`): the
daemon has no mirror device for the monitor (`mirror-touch off`), Hyprland did not take the
binding (`Msg::MirrorBound` from `hypr.rs`), or the virtual pointer does not work.
`tests/mirror-setup.sh` checks the box and the note.

**Zoom and pan** (`crates/overlay/src/viewport.rs`): two fingers on the picture pinch. The
source point under their midpoint at touch-down stays under the midpoint, so changing the
distance zooms (1 to `max_zoom`) and moving both fingers pans. Where the picture is
smaller than the touchscreen it may sit anywhere on it (it starts centered), so it grows
where the fingers are and can use the whole display; where it is larger it always covers
the screen, so the view never leaves the picture. The fingers must move 8 px before the
pinch starts (landing wobble), and every step starts over from the current state, so at a
limit (zoom 1, `max_zoom`, an edge) the overshoot is dropped and turning back responds at
once instead of jumping. Distances under 48 px count as 48 px. The
overlay draws a clip of whole source pixels (`source-clip-*`) and shifts it by the
remaining fraction, so panning stays smooth at high zoom. Zoom and position survive
closing and reopening; a new frame size resets them.

**Double tap, rubber band, fling** (`viewport.rs`, `motion.rs`, `app/mirror.rs`). A single
finger belongs to the mirrored monitor, so the double tap takes two fingers: two pinches
that each lift within 250 ms (`TAP_TIME`) without moving 8 px, at most 350 ms and 80 px
apart, zoom in to `double_tap_zoom` around the tapped point, or back to zoom 1 (centered)
when the picture is zoomed already. With `rubber_band` the pinch works on a free state
without limits (the fingers' zoom, the corner that keeps the anchor under them); what is
shown follows it 1:1 inside the limits and with growing resistance outside
(`viewport::rubber`: excess `e` becomes `r·k·e / (r + k·e)`, `k` 0.5, at most a quarter of
the window past an edge and about 15 % past a zoom limit). `free_anchor` turns the shown
state back into a free one, so a pinch can start on a stretched picture without a jump.
When the pinch ends the picture eases back to `Viewport::rest` in 300 ms. With `fling`,
fingers that lift while moving faster than 300 px/s (measured over the last 100 ms, none
if they rested 60 ms) let the picture glide on with friction (time constant 0.325 s);
past an edge it brakes hard and then springs back (without the rubber band it stops at
the edge). Zooms never fling. These movements run on their own frame clock
(`Msg::MotionFrame`, 60 Hz, only while something moves). While the picture moves on its
own the overlay sends `mirror-map off`, so a finger that lands on it comes to the overlay
and catches it instead of touching the mirrored monitor at a moving place.

**Touches on the mirror:** whenever the picture moves, zooms or the mirror closes, the
overlay sends `mirror-map` to the daemon: the picture's rectangle on the touchscreen, the
part of the mirrored monitor it shows (normalized to its logical size; for a `region`
the overlay gets that size from xdg-output) and the ✕ button. While the overlay is open,
a finger that lands alone on the picture (not on ✕) waits 60 ms (`MIRROR_WAIT`). If a
second finger follows, both go to the overlay and pinch. Otherwise the finger goes down
on the mirror device of the shown monitor, mapped onto the shown part of it; a quick tap
goes down and up there. While a finger is on the mirrored monitor, further fingers are
swallowed. When the mirror closes or shows another monitor, the finger is lifted there.

**Mirror devices:** one uinput touchscreen per mirrored monitor, "Touchveil mirror DP-1"
(Hyprland: `touchveil-mirror-dp-1`), values 0..32767. The daemon creates the device of
`[mirror] output` at start and others when the overlay first shows their monitor (at
most 8). Hyprland maps a touch device onto the monitor it is bound to, so the mapping
only needs normalized coordinates, and switching monitors needs no rebinding. The
overlay binds each device (`crates/overlay/src/hypr.rs`) over Hyprland's socket with
`eval hl.device({ name = …, output = … })` (Lua config, 0.57 and later; fallback
`keyword device[…]:output` for older versions) and again on every `configreloaded`
event, because a reload drops runtime settings. `[mirror] bind = false` turns this off.
The overlay does it, not the daemon, because the systemd service usually does not know
`HYPRLAND_INSTANCE_SIGNATURE`. The same way, the normal virtual touchscreen
(`touchveil-virtual-touchscreen`) is bound to the overlay's monitor, so passed-on touches
land on the touchscreen's monitor with several monitors (`[overlay] bind_touchscreen =
false` turns this off).

**Switching monitors:** `[mirror] outputs` adds monitors; after loading, the overlay's
config holds all of them in one list (`output` first, then `outputs`, then mirror
widgets' own `output`), and the daemon builds the same list (`mirror_outputs`) to create
their devices at start. `switch` picks the ways: `"swipe"` (`switch_fingers`, default 3,
sideways by 15 % of the width; left = next) and `"button"` (the monitor's name left of
✕, next on tap). A mirror widget with `output` opens that monitor; the gesture and the
tray open the one shown last. `region` only applies to `[mirror] output`. Switching
restarts the capture (`dispatch_until` also gives up when the request changed, so a
static picture does not hold on to the old monitor), resets the zoom and sends
`mirror-map off`, which lifts a finger on the old monitor. The fingers of a swipe must
land within 60 ms of each other, otherwise the first already touches the monitor.

**Pointer mode** (`[mirror] input = "pointer"`, `crates/overlay/src/pointer.rs`): the
`mirror-map` says `pointer` instead of `touch`, and the daemon sends a single finger on
the picture to the overlay as `pointer down/move <x> <y>` / `pointer up` (positions on
the mirrored monitor, normalized) instead of using a mirror device. The overlay moves a
wlr-virtual-pointer (version 2, bound to that monitor with
`create_virtual_pointer_with_output`) there and holds the left button. Useful for apps
that ignore touch; it moves the real mouse cursor.

**Rotated and flipped monitors** (`crates/overlay/src/upright.rs`, `[mirror] transform`):
wlr-screencopy does not say how a frame is oriented. wlroots compositors (Sway, and
Hyprland before its screenshare rework) hand out the framebuffer as the panel scans it
out, so a monitor turned to portrait arrives on its side; Hyprland 0.57 renders frames
upright (`CScreenshareFrame` copies the monitor's mirror texture into a buffer of
`m_transformedSize` and reports `WL_OUTPUT_TRANSFORM_NORMAL`). The capture thread reads
each monitor's `wl_output` transform; `"auto"` turns a frame when its shape does not
match the logical shape of what was captured (region or monitor, from xdg-output), and
for half turns and flips, where the shape says nothing, only outside Hyprland.
`"upright"` and `"output"` force one way. The turn happens in the conversion to RGBA
(same convention as grim: mirror first, then quarter turns clockwise; tiled, about 5 ms
per 2560x1440 frame in a release build against 3 ms unturned), so the viewport, the
pinch and the `mirror-map` all work in the monitor's logical orientation. Touches need
no turning: Hyprland maps a bound touch device to the monitor's logical size
(`pos * m_size` in `onTouchDown`), a virtual pointer without its own output to the
logical box, and so does wlroots. Only a global `input:touchdevice:transform` (for a
touchscreen mounted turned) would also apply to the mirror devices, so the binder sets
their own `transform = 0`. With `dmabuf = true`, a monitor that needs turning uses
shared memory (the GPU path shows buffers as they are). `tests/rotated.sh` checks
0/90/180/270 and a region in headless Sway; flipped transforms only in unit tests,
because Sway's software renderer draws nothing on flipped outputs.

**Pixel formats:** shared memory takes ARGB/XRGB/ABGR/XBGR in 8 and 10 bits per color
(a monitor in a 10 bit mode offers only 2101010 formats in Hyprland).

**DMA-BUF** (`[mirror] dmabuf = true`, experimental, `crates/overlay/src/dmabuf.rs` and
`app/gpu.rs`): when screencopy offers a `linux_dmabuf` buffer (version 3), the capture
thread allocates a ring of four linear GBM buffers (libgbm.so.1 is loaded at runtime, so
building needs no libgbm) on the render node of the compositor's main GPU (linux-dmabuf
feedback version 4, `main_device`, resolved to its render node through
`/sys/dev/char/M:m/device/drm`; otherwise the first render node). Each buffer is wrapped
with `zwp_linux_buffer_params_v1.create` and waits for `created`/`failed`, so a buffer
the compositor rejects does not end the connection with a protocol error. The compositor
copies into them on the GPU, no conversion on the CPU. The capture thread only hands out
buffers nobody else holds (`Arc` count of the fd): the event loop keeps the frame on
screen and the one waiting for the next render, so neither is overwritten while shown.
The event loop imports each buffer once with `EGL_EXT_image_dma_buf_import` inside
Slint's rendering notifier (same EGL context as the FemtoVG renderer) and shows the
texture as a borrowed OpenGL texture. Anything missing or failing (no dmabuf offer, no
GBM, rejected buffer, no EGL extension, a failed copy, or a connection that died before
the first GPU frame) falls back to shared memory for as long as the overlay runs. Not
tested on real hardware yet, hence off by default. Open risks there: drivers without
implicit sync (NVIDIA) may show half-copied frames, and some drivers only import linear
buffers as `GL_TEXTURE_EXTERNAL_OES` (then the import fails and it falls back).

Measured in headless Sway with software rendering:
0 % CPU while the mirrored picture is static, about half a core at 30 changing frames per
second (1280x400 output, 960x360 region), most of it software rendering.

### Fog wall and veil

`edge_hint = "fog"` (default, `crates/overlay/src/fog.rs`): Slint has no custom shaders,
so the fog is computed on the CPU into a small RGBA picture (at most 40,000 pixels, at
least 4× smaller than the window) that Slint scales up with smooth filtering. There are
two layers: `fog-image` (front fog, above the panel) and `fog-back-image` (haze, behind
it); transparent pixels carry the fog colour so the unpremultiplied scaling leaves no
dark seam. Density = distance to the edge against a depth
(2.25 strip widths) that bulges next to the finger from `hint`; four octaves of value
noise with a two-octave domain warp fray the inner border and let it drift; it thins out
over 2× the depth, so the border is a soft gradient rather than a rim. At corners
it is a round bank around the corner. While the panel slides in, the wall follows its
inner side (`shown` is read back from Slint, which animates it) and thins out, with a
denser band over the panel's inner edge so it never shows through. Once the overlay is
open, a fixed 0.6 s transition (independent of the finger or the tray) dissolves the
front fog and brings up a haze just outside the panel's inner side in the back layer, so
nothing lies on top of the open panel; then one still frame is drawn and the frames
stop. On close the transition runs backwards in 0.25 s and the fog wells up once more.

Frames come from `FrameClock` (`ticker.rs`, ~60 Hz, at most one frame waiting in the
channel) and only while fog moves; when nothing happens there is no fog, no clock and no
CPU. A frame costs about 4 ms on one core at most (release build, independent of the
window size because of the pixel limit); if one takes longer than half a frame, the next
is skipped. A debug build is much slower.

`veil_blur = true` (`hypr.rs`): the overlay sets the Hyprland layer rule
`touchveil-veil` (`hl.layer_rule`, namespace `^touchveil$`, `blur`, `ignore_alpha =
0.05`) over Hyprland's socket, and again after every config reload. The rule is only
enabled while the overlay is open (from `open` until the close starts); while open, the
dimming makes Hyprland blur the desktop behind the panel. Closed, it stays disabled:
Hyprland blurs wherever the surface is more than `ignore_alpha` opaque, with a sharp
border, so the edge hint's fog would sit on a hard-edged blurred patch of desktop.
Hyprland re-applies layer rules when a rule changes, so toggling takes effect on the
mapped surface. `false` keeps the rule disabled. Older Hyprland without the Lua config
logs the failure; a rule added there by hand blurs behind the hint too.

### Animations and performance

The panel position is driven by one animated Slint property: while a finger drags, it
follows without delay; on release, open, close and snap-back it glides with
`ease-out-quart` over `animation_ms`. The content fades in during the second half.

Rendering is paced by the compositor's frame callbacks (input at 120 Hz still renders
~60 frames/s). When idle the overlay uses no CPU and has no wakeups. Measured with
software rendering (llvmpipe) in a headless compositor: the router needs ~0.1 µs per
touch frame when passing through and ~2 µs while the overlay is open; the overlay's own
code uses 11–17 % CPU while dragging (the rest is software GL), and there is no memory
growth over repeated open/close cycles.

### Workspace overview

`[workspaces]` and the `workspaces` widget (`crates/overlay/src/workspaces.rs`, view in
`app/workspaces.rs`). A thread with its own Wayland connection binds
`ext_workspace_manager_v1` (after the outputs, so that the groups can name their monitor)
and sends the list to the event loop after every `done`: name, monitor (the group's
output), active, urgent, hidden. Hyprland marks special workspaces hidden; they are only
listed with `special = true`. Sorted by monitor (in the order of the outputs), then
coordinates (Hyprland sends the number), then name.

**Pictures:** `ext-image-copy-capture-v1` with Hyprland's
`hyprland_workspace_image_capture_source_v1` (`protocols/`, generated with
wayland-scanner), which renders any workspace, also one that is not shown; `mode` picks
its `everything` or `windows_only`. Without it, workspaces shown on a monitor get that
monitor's picture (`ext_output_image_capture_source_manager_v1`) and the others a tile
with their name. The overlay says which tiles are near the visible part (one row
around it) and how large a preview may be; the thread captures them one after another,
the one that waited longest first, at most `refresh` times a second each, into one shared
memory buffer, and scales them down while converting (up to 4x4 samples per pixel).
A preview's session lives for one frame only, because Hyprland keeps a monitor-sized
framebuffer per session. The live view keeps its session and captures at `[mirror] fps`.
While neither the overview nor the live view is shown, the connection is closed.

**Picking:** one finger scrolls the tiles once it moved 12 px; otherwise lifting it on the
same tile picks it. A workspace that is active on its monitor opens the normal mirror of
that monitor. Any other opens the live view: the mirror view with the workspace's frames,
zoom works, `mirror-map off` (single touches reach no monitor, the note at the bottom
says so), the left button (←) goes back. Its switch button opens a menu of all monitors
(the workspace's own first). Picking one sends `assign` (if it is another monitor) and
`activate` and `commit`, then the mirror of that monitor opens. A monitor that is not in
`[mirror] outputs` is added to the devices the overlay binds in Hyprland. In the mirror,
▦ left of the switch button (`[workspaces] button`) opens the overview; it is part of the
button area in `mirror-map`. ✕ behaves as in the mirror: back to the panel, or closes the
overlay if the mirror was opened directly.

### Window overview

`[windows]` and the `windows` widget: the second tab of the same overview (▦ opens the
tab used last), like Alt+Tab. The workspace thread also binds
`ext_foreign_toplevel_list_v1` (title, app id, identifier per window) and, while the
windows tab or a window's live view is shown, asks Hyprland's command socket
(`workspaces/hyprctl.rs`) for `j/monitors` and `j/clients` once a second and after every
change of the list. Hyprland's identifier of a window is its `stableId` there, which gives
the window's address, workspace, monitor and `focusHistoryID` (0 = focused now). With
`order = "recent"` the tiles are sorted by that, windows without history last; with
`"workspace"` by the position of their workspace in the workspace list. Without the
command socket (not Hyprland) the windows are listed in the order they appeared, without
workspace, and cannot be switched to (the live view says so). App icons: the `Icon=` of
the app's desktop file (`<app id>.desktop` or `StartupWMClass`), looked up in the GTK
icon theme, hicolor and a few common themes (`workspaces/appicon.rs`), once per app id.

**Pictures:** `ext_foreign_toplevel_image_capture_source_manager_v1` makes a capture
source from a window; Hyprland renders the window on its own, also on a hidden workspace,
in the window's size. Same capture path and limits as the workspace previews (`Pic`
tells them apart); the tiles keep the monitor's shape and fit the window in.

**Picking:** `tap = "preview"` (default) opens the live view of the window (view only).
Its switch button lists the monitors, the window's own first. Its own sends
`dispatch hl.dsp.focus({ window = "address:…" })` (Hyprland shows its workspace there);
another sends `dispatch hl.dsp.window.move({ monitor = …, window = … })`, which moves it
to that monitor's active workspace and focuses it. Hyprland before the Lua config gets
`focuswindow` and `movewindow mon:` instead. Then the mirror of that monitor opens; if it
is the overlay's own monitor (the touchscreen), the overlay closes instead, the window is
right there. `tap = "switch"` focuses the window at once (no live view), like Alt+Tab.

### App gallery

`[apps]` and the `apps` widget: a view of its own (`app/apps.rs`), only opened by its
widget. It uses the overview's frame (✕, area below the header; `Tab::Apps` in `WsView`)
but shows no tabs, and the overview's tabs do not lead to it; ▦ in the mirror opens the
overview's tab shown last, never the gallery. The apps
come from the desktop entries in `applications/` of `$XDG_DATA_HOME` and `$XDG_DATA_DIRS`
(`apps.rs`), read in a thread when the gallery opens and the directories changed since the
last scan (modification times, subdirectories included). As in the Desktop Entry
Specification: the first entry of an id wins (a `Hidden=true` one in `~/.local/share`
hides the system one), `Type=Application` only, `NoDisplay`, `OnlyShowIn`/`NotShowIn`
(against `$XDG_CURRENT_DESKTOP`) and `TryExec` are respected, `Name`/`Comment` in the
language of `LC_ALL`/`LC_MESSAGES`/`LANG`. `Exec` is split with the spec's quoting;
`%f %F %u %U` and the deprecated codes are dropped (nothing is opened), `%i %c %k`
filled in. Icons: `Icon=` through `workspaces/appicon.rs`, loaded only for visible tiles.
The filter chips are the spec's main categories, grouped (`apps::GROUPS`); favorites come
first in *All*.

**Layout** (`layout::AppGrid`): stage on the left (0.9 × the height, at most 0.3 × the
width), the icons column by column in `rows` square cells, scrolled sideways, + and − on
the right, a scroll bar below (one continuous list, no pages). Slint animates the content's x when the finger is lifted, so
a flick carries on (speed of the last 120 ms × 0.3 s).

**Rows:** + / − or two fingers on the icons. The second finger down on the grid starts a
`RowPinch` (both slots, their distance, the rows then); from then on the fingers neither
tap, hold nor scroll until all are lifted. Each factor of 1.35 in the fingers' distance
is one row (apart: fewer, larger icons), within 2 to 5; the column under the fingers'
midpoint stays about in place. When the pinch ends (or on + / −) the rows are written to
`[apps] rows` with `config::save_rows` (same `toml_edit` path as the folders, a comment
behind the value stays) and read back through the normal reload, so a restart keeps them.
If that fails, a warning card says "Rows not saved" (see "Warnings").

**Folders:** `[[apps.folder]]` (name, desktop file ids). In *All* the order is favorites,
folders, then the apps in no folder (no free order, decided with Simon); the filters by
category list all apps flat. A folder tile shows its first 9 (`[apps] folder_preview`,
or 4) icons; a tap (or *Open*) opens it as a window over the icons (`AppGrid::panel`,
everything else dimmed, its name in `AppGrid::title`; a tap next to it closes it).

Editing works like on a phone. Holding a finger 600 ms on a tile (a thread sends
`Msg::AppsHold` with the number of that finger down; moving or lifting first makes it
stale) starts editing (`AppsView::editing`; the icons keep still, no wiggling, decided with
Simon): *Done*
appears at the top of the + / − column, folders in the list and apps in an open folder
get a "−" (`AppGrid::badge` is its hit area, a little larger than drawn). Held on an app,
the app is lifted at once (`Drag`); while editing, any finger that comes down on an app
and moves carries it (empty space still scrolls). The carried app is drawn at the finger,
its tile faded; near the left or right end the icons scroll. Over another app or a folder
for `DWELL` (450 ms, `Msg::AppsDwell` with a sequence number of the tile under it) the
target is armed (a ring grows); lifting there sends `Action::Merge` (a new folder of the
two, named after the category of the one below, else of the carried one; onto an app in
a folder: into that folder) or `Action::AddTo`. Carried out of an open folder's window,
the folder closes and lifting anywhere not armed takes the app out (`Action::Remove`). A
folder left empty by taking out its last app goes away. A tap on the open folder's name
types a new one (`scratchpad::edit::Editor`, the keyboard taken like the scratchpad's text
boxes, Ctrl+V included; Enter or a tap elsewhere keeps it, Escape drops it; `Action::Rename`, made unique).
Done, a tap next to the icons or closing the gallery ends editing. The change is written into the config file with `toml_edit`
(`config::save_folders`: only `[apps] folder` is replaced, comments stay, the result is
parsed before it is written, then renamed into place) and read back through the normal
reload; if that fails, a warning card says "Folders not saved". The tiles hold indices into the
folders, so `apply_config` rebuilds them (`apps_items`) before it lays anything out, and
the actions name folders instead of indexing them (deleting a folder used to crash on a
stale tile). A folder's small icons are sized to their cells: an `Image` without a
size takes the icon's own size (often 128 or 256 px). Config validation keeps an app in its first folder only and makes names unique.

**Starting:** a tap selects, a second tap on the same app within 450 ms (or *Start*)
starts it. With `ask_workspace` and Hyprland's command socket plus the workspace list, a
box (`layout::Picker`) lists the workspaces, the shown ones first, each with the apps on
it (window list), then *New*. The command (`apps::Launch`: shell-quoted arguments,
terminal, `prefix`, `cd` to `Path=`) goes to Hyprland as
`dispatch hl.dsp.exec_cmd("…", { workspace = "2" })` (named workspaces `name:…`, *New*
`empty`), before the Lua config as `dispatch exec [workspace 2] …`. Without Hyprland the
overlay runs it itself (`sh -c`), on the focused workspace.

**Test:** `tests/workspaces.sh` runs the overlay in a headless Sway. Sway has no workspace
protocols, so `TOUCHVEIL_WORKSPACES_DISPLAY` points the workspace thread at a fake
compositor (`workspaces/fake.rs`, also used by the unit test, run on its own with the
ignored test `serve_fake_compositor`), and `TOUCHVEIL_WORKSPACES_HYPRCTL` at its fake
command socket (`<socket>.hyprctl`). It checks previews, scrolling, the live view and
the switch for workspaces and for windows, the app gallery with its own desktop entries
(`XDG_DATA_HOME` in the test's folder: select, scroll, double tap, the workspace question,
the `exec_cmd` request; folders: hold and carry an app onto another, one onto the folder,
*Done*, open, rename with `wtype`, "−" on an app, carry one out, "−" on the folder),
and saves screenshots with grim when given a directory. Not
tested against a real Hyprland yet.

### Streams

`[streams]`, the `streams` widget, the `stream` widget and the tray entry "Open streams"
(`crates/overlay/src/streams/`, view in `app/streams.rs`). Other programs send live
pictures through PipeWire; Touchveil does not define a protocol of its own. A stream is
any node with `media.class` `Video/Source` or `Stream/Output/Video`: a GStreamer pipeline
ending in `pipewiresink mode=provide`, OBS's virtual camera, a v4l2loopback device (fed by
ffmpeg), a webcam, a program using pipewire-rs or libfunnel. Real cameras (v4l2 that is
not a loopback, libcamera) are hidden unless `cameras = true`, so the list does not turn
their light on. `include`/`exclude` filter by title (`node.description`, else
`media.name`) or `node.name`, with `*` and `?`, case ignored. Tiles are sorted by title.

**Thread** (`streams/pw.rs`): like the workspaces, the event loop says what it wants
(`Want`: connected at all, previews of some streams with a size and an interval, one
stream fullscreen with its own interval). While nothing is wanted there is no PipeWire
connection. Otherwise the thread runs a PipeWire main loop: the registry gives the list
(sent once after the first `sync`, then on every change), and a `pw_stream` (Input,
`AUTOCONNECT | MAP_BUFFERS`, `node.dont-reconnect`) connects to each wanted node. A
`pipewire::channel` wakes the loop when `Want` changes. If PipeWire is not running or
goes away, the list shows why and the thread tries again every 2 s.

**Formats** (`streams/convert.rs`): the stream offers raw video in RGBA, RGBx, BGRA, BGRx,
ARGB, xRGB, ABGR, xBGR, RGB, BGR, YUY2, YVYU, UYVY, NV12, NV21, I420, YV12 and GRAY8, and
MJPEG (decoded with `zune-jpeg`); the sender picks one. YUV is converted with BT.601
limited range. Planes come either as one data block per plane or all in one block (as
GStreamer packs them). Conversion happens on the thread and scales down to the wanted
size by picking the nearest pixel (the fullscreen view up to 4096 px). Each stream has a
one-frame slot: while the event loop has not taken a frame, newer frames of that stream
are dropped before conversion, so a slow overlay costs no CPU. A format or buffer that
cannot be read (e.g. DMA-BUF without a CPU mapping) shows its reason on the tile and in
the fullscreen view.

**DMA-BUF** (`[streams] dmabuf = true`, experimental, `streams/gpu.rs`): the streams
thread opens a headless OpenGL ES 2 context the first time it is wanted: EGL on the GBM
device of the first render node (libgbm and libEGL/libGLESv2 are loaded at runtime, GBM
from `dmabuf.rs` like the mirror), otherwise Mesa's surfaceless platform. It asks EGL
which formats and modifiers it imports (`EGL_EXT_image_dma_buf_import_modifiers`) and
offers each of the formats above that has a DRM fourcc (all but RGB, BGR, GRAY8, MJPEG)
as its own EnumFormat with `VideoModifier` as a choice (`MANDATORY | DONT_FIXATE`), before
the memory formats; the sender picks and fixates the modifier (a Format still flagged
`MODIFIER_FIXATION_REQUIRED` is waited out). A negotiated format with a modifier gets a
Buffers param that only allows `SPA_DATA_DmaBuf`. Each frame's planes (fd, chunk offset
and stride) become one `EGL_LINUX_DMA_BUF_EXT` image (YUV with BT.601 limited range hints,
like the CPU path), which is drawn through a `samplerExternalOES` (the driver detiles and
converts) into a framebuffer of the wanted size and read back with `glReadPixels`. The
result is the same RGBA frame as from memory, so previews, the live view and the slots
do not change; scaling is bilinear on the GPU. Only throttled frames are imported, the
image is destroyed right after the read. If the context cannot be opened, only memory
formats are offered (logged once). If a frame fails to import or draw, the stream
renegotiates with memory formats only; a sender that has none reports a format error on
its tile. Switching `dmabuf` reconnects the streams. Not zero-copy: the live view still
goes through the CPU (a borrowed GL texture like the mirror's would need the PipeWire
buffer held until Slint has drawn it). Never run on a real GPU yet.

**Touch back to the program** (`app/stream_input.rs`): the stream property
`touchveil.input` (`unix:` and an absolute path) names a Unix socket of the sending
program. Custom properties are not in the registry's global properties, so the thread
binds every video node and takes the full properties from its info (`Source::input`).
In the fullscreen view a first finger on the picture waits 60 ms (a thread sends
`Msg::StreamTouchWait`); if no second finger came, it becomes `Target::StApp` and the
overlay connects (lazily, nonblocking, at most one attempt a second after a failure) and
writes `down <id> <x> <y>`, `move …`, `up <id>` lines, `id` being the daemon's slot and
`x`/`y` the point on the picture (0..1, clamped while moving). A tap shorter than 60 ms
is sent as down and up when it lifts. A second finger within the wait makes a pinch;
once a finger is with the program, further fingers on the picture go there too. Leaving
the stream (switching, closing, all touches released) sends `up` for every finger. A
program that does not read fast enough is dropped (its connection closes, which means
all fingers up); the next finger reconnects. Tiles of such streams say "touch". With
GStreamer, add `touchveil.input=unix:/run/user/1000/myapp.sock` to `stream-properties`. A
minimal listener in Python:

```python
import os, socket
path = f"/run/user/{os.getuid()}/myapp.sock"
s = socket.socket(socket.AF_UNIX)
s.bind(path)
s.listen(1)
while True:
    for line in s.accept()[0].makefile():
        what, finger, *xy = line.split()  # e.g. "down 0 0.25 0.5"
        print(what, finger, xy)  # a closed connection lifts all fingers
```

If touches do not arrive: the tile must say "touch" (`pw-cli info <id>` shows
`touchveil.input` with `unix:` and an absolute path), the program must listen before a
finger comes down, and the overlay's output says why it could not connect.

**View:** the list works like the workspace overview (one finger scrolls, a tap picks,
previews only for tiles near the visible part, `tile_fps` a second). A picked stream is
shown in the mirror view without a `mirror-map` (no touches reach a monitor, two
fingers zoom). Its left button (←) goes back to the list, the switch button pauses
(the connection ends and the last frame stays) and plays, and `[mirror] switch_fingers`
fingers sideways show the next stream of the list. A stream that goes away while shown
leads back to the list. The `streams` widget and the tray reopen the stream shown last if
it is still there. A `stream` widget shows the newest preview of the first stream that
matches its `source`, while the panel is shown; a tap shows it fullscreen (✕ goes back to
the panel).

**Build:** the cargo feature `streams` (default) needs libpipewire and, to build, libclang
(bindgen). Without it (`--no-default-features`), the list says that Touchveil was built
without streams; `install.sh` does that when libpipewire or libclang is missing.

**Test:** `tests/streams.sh` starts a private dbus, PipeWire and WirePlumber (Bluetooth
off, it needs logind), four GStreamer test pictures (BGRx, YUY2, I420, MJPEG) and the
overlay in a headless Sway. It counts the overlay's connections in PipeWire and checks
screenshots for pictures: the stream widget, all four previews, fullscreen, pause, the
swipe, a stream that goes away, and that closing disconnects everything. A small
Python listener stands in for a program that takes touches (`touchveil.input` on one
stream): one finger dragging must reach it, a two-finger pinch must not.
`STREAMS_DMABUF=1 tests/streams.sh` (a second CI step) runs it with `[streams] dmabuf =
true`: Mesa's software renderer opens the GPU context, DMA-BUF formats are offered, and
the senders (memory only) must still be shown. Without a GPU nothing sends DMA-BUF, so
the import itself is only covered by the unit test `streams::gpu::draws_and_reads_back`,
which draws a GL texture's EGL image through the same shader, framebuffer and read back
(skipped without EGL).

### Touch apps

For programs, games and mods of your own that show a picture on the touchscreen and want
its touches (`app/touch_apps.rs`, `app/stream_input.rs`). A touch app is a stream like
any other, with these extra stream properties:

| Property | Meaning |
|---|---|
| `touchveil.input=unix:/abs/path.sock` | where touches go (as for any stream) |
| `touchveil.input.version=2` | speaks protocol version 2 (below); `3` adds buttons |
| `touchveil.mode=app` | a touch app |
| `touchveil.show=ask` | asks to be shown |

**List:** `StView` serves both lists; `apps` says which one is shown (`[streams]
shows` / `shows_app`). The `touchapps` widget, the tray entry "Open touch apps" and ←
of a touch app open it; ✕ and the title come from the same view ("Touch apps").

**Fullscreen:** while `st_app_shown()`, the mirror view hides ✕, ← and the switch button,
every finger lands on `Target::Mirror` and goes straight to the program (`StApp`) if it
is on the picture (no 60 ms wait, no pinch, no swipe to the next stream). The daemon
treats the overlay as open, so it recognizes no edge gesture; the overlay watches for the
panel gesture itself: `[gesture] fingers` fingers that came down in the `edge` strip and
all moved inward by 6 % of the screen take every finger back from the program (`cancel`)
and show the panel over the app (below). The mirror and scratchpad gestures (`[mirror]`, `[scratchpad]` edge and
fingers, defaults as in the daemon: `Config::mirror_gesture`, `pad_gesture`) are watched
for in the same way and open those views; custom edge gestures do not work over an app.

**Panel over the app** (`[streams] panel = "over"`, `TouchApps::panel_over`): the app stays
`st.live` in the mirror view, so it keeps its connection and frames and hears no `hidden`.
The panel is drawn above the mirror view and moves by its own `over-progress`
(`Overlay::move_panel`), because `progress` also fades the app's picture. `close_panel` is
what ✕, a tap next to the panel, pushing it away, `auto_close_s` and closing buttons call:
it closes only the panel over an app, else the overlay. While the panel is there, the
edge gestures over the app are off. "Leave app" in the header (`Layout::leave`) and widgets
that open another view (`Kind::opens_view`) call `leave_app`, after which the panel is the
plain one; so it is when the app ends. With `panel_outside = "app"`, fingers next to the
panel go to the app and its widgets. If neither "Leave app" (no header) nor the switcher's
gesture could lead out of the app, the gesture leaves it, as with `panel = "leave"`.

**Switcher** (`app/switcher.rs`): the same watching, with `[switcher] app_fingers` (1)
from its `edge` (`Config::switcher_edge`, as in the daemon), opens a bar over the app with a card for the screen and
one for every touch app. The app stays live under it and in its card (the card draws
`mirror-image`; the others get previews like tiles in the list). "Screen" sends `close`
to the daemon, another card shows that app, the app's own card, a tap next to the bar or
pushing the bar away goes back to it. With the overlay closed the daemon's switcher
gesture opens the same bar over the screen (`Switcher::alone`): it follows the fingers,
there is no panel, and an app opened from it closes the overlay when it is left.

**Pausing:** an app that is left (*Leave app*, switcher, the overlay closing) hears
`hidden`, and `shown` when it comes back. Touchveil cannot stop a program's sound or game,
so the program has to pause itself on `hidden`. The list marks apps that were told so as
"paused" (`TouchApps::paused`) until they are shown again.

**Asking:** with `[streams] app_mode` and `ask`, the streams thread stays connected
(listing only, `Want.on`) while the overlay is closed. A new stream with
`touchveil.show=ask` is queued once per PipeWire id; if the overlay is closed, it asks the
daemon to open it. The box (`tapp-ask` in the UI, `touch_apps::Card`) shows the app's
live preview (asked of the streams thread like a tile's), its name, and offers *Show*,
*Always show* (adds the title to `[streams] always_show` with `toml_edit`, like
the gallery's folders) and *Not now* (also a tap next to it). An overlay opened for the
box closes again after *Not now*; a touch app opened from it is `mirror_direct`, so the
overlay closes when it ends. Apps that match `always_show` are shown without the box.

**Protocol version 2** (one line each, over the same socket as version 1):

```text
hello 2 <width> <height>   the picture's size on the touchscreen in pixels: first line
                           (or as soon as the first frame is shown), again whenever it
                           changes
down <id> <x> <y>          as in version 1 (x, y from 0 to 1 across the picture)
move <id> <x> <y>
up <id>
cancel <id>                Touchveil took the finger back (panel gesture, the view
                           closed, the stream changed); it did not end as a release
shown                      the stream is shown fullscreen now
hidden                     no longer (the connection closes after it): time to pause
```

A version 2 program is connected to as soon as its stream is shown (and once a second
after a failure while the first finger comes down), so it hears `shown` first.

A sender for testing, with GStreamer:

```sh
gst-launch-1.0 videotestsrc ! pipewiresink mode=provide stream-properties="p,\
media.class=Video/Source,node.description=Game,touchveil.mode=app,touchveil.show=ask,\
touchveil.input=unix:$XDG_RUNTIME_DIR/game.sock,touchveil.input.version=2"
```

**Protocol version 3** (`touchveil.input.version=3`): version 2, and the connection goes
both ways. The program puts buttons over its picture and hears their presses (one line
each; `hello` says `hello 3 …`):

```text
program -> Touchveil
button <id> <x> <y> <w> <h> <flags> <label>   adds or changes button id (1 or more):
                                              x, y, w, h from 0 to 1 on the picture;
                                              flags 1: a toggle, 2: switched on
button-on <id> <0|1>                          switches a toggle
unbutton <id>                                 takes a button away
Touchveil -> program
button <id> down | up | cancel                a finger on a plain button: up is a
                                              press, cancel none (slid off, taken back)
button <id> toggle <0|1>                      a tap switched a toggle
```

Buttons belong to the connection: the overlay forgets them when it closes, and the
program sends all of them again on the next one (the SDK does that). The overlay reads
a version 3 connection in a thread of its own (`read_lines`, poll on the non-blocking
socket; at most 1024 bytes a line, 64 buttons, labels cut at 64 characters) and passes
the lines on as `Msg::StreamApp` with the connection's number, so that lines of an old
connection are ignored. Dropping the connection (`Sock`) shuts it down, which ends the
thread.

**Widgets over a touch app** (`app/stream_overlay.rs`): the app's buttons (above) and
the user's `[[streams.overlay]]` (per app by `match`, the first that fits: the panel's
widget types button, toggle, slider, display, switch and graph on a grid of their own
over the whole window, `opacity`; a button with `send = <id>` sends `button <id> down` and
`up` to the app instead of running `exec`). Both are `WidgetData` rows in `sov-widgets`,
drawn by the same `WidgetTile` component as the panel's tiles, over the picture with
`sov-opacity` (0.85 for an app's buttons alone). Overlay widgets use the panel's widget
code (`widgets.rs`, `touch.rs`, `graphs.rs`) through their number: from
`config::OVERLAY_WIDGETS` (2^20) on, all overlays one after the other
(`Config::widget_at`, `all_widgets`, `Streams::overlay_widgets`); their states are in
`SovView`, and `widget`, `wstate`, `wrect` and `wpoint` (the tile's coordinates: the
panel's, or the window's) pick the right one. Only the widgets of the overlay shown run
(`live_widgets`: commands read when it appears, displays polled, armed confirms), graphs
sample with the panel's. `sov_target` comes before the picture in `target_at`: the
user's widgets, then the app's buttons, a finger that came down on one stays with it.
A plain app button sends `down` at once, `cancel` when the finger slides off (and no
press when it comes back) or is taken back (`sov_release`: panel gesture, view closed),
`up` when it lifts on it; a toggle switches when the finger lifts on it. Every finger,
also one on a widget, counts for the edge gestures over the app.

**Test:** `tests/touchapps.sh` (see there) runs such a sender with a Python listener,
and a `[[streams.overlay]]` over it; `tests/sdk.sh` presses the examples' own buttons.

### SDK (libtouchveil)

`crates/sdk` (crate `touchveil-sdk`, library `touchveil`, MIT OR Apache-2.0 so that
programs of any license can link it) makes a touch app without touching PipeWire: a
`Surface` takes RGBA frames and gives back `Event`s (`hello`, `shown`, `hidden`, `down`,
`move`, `up`, `cancel`, and the buttons' `ButtonDown`, `ButtonUp`, `ButtonCancel`,
`ButtonToggle`; `Event` is `non_exhaustive`). It builds as an rlib (Rust), `libtouchveil.so` and
`libtouchveil.a` (C interface in `include/touchveil.h`: `tv_open`, `tv_submit_rgba`,
`tv_poll_event`, `tv_wait_event`, `tv_is_shown`, `tv_close`, `tv_last_error`,
`tv_version`; since `TV_VERSION` 2 also `TV_GPU`, `tv_acquire_buffer`,
`tv_submit_buffer`; since 3 `tv_set_button`, `tv_set_button_on`, `tv_remove_button` and
the events `TV_EVENT_BUTTON_*`; since 4 `tv_is_connected` and `tv_protocol_version`). `install.sh` does not build it (`-p` daemon and overlay only).

- **Picture** (`pw.rs`): a PipeWire stream in its own thread, `Video/Source`, one fixed
  format (RGBA in the surface's size, frame rate 0/1), shared memory buffers. It drives
  itself (`DRIVER`): `submit_rgba` copies the frame into a slot and pokes the loop, which
  calls `trigger_process`; `process` copies the newest frame into a buffer. When a
  consumer starts streaming, the last frame is sent again (a picture that rarely changes
  still shows). The properties: `touchveil.mode=app`, `touchveil.input.version=3`,
  `touchveil.input=unix:<socket>`, `touchveil.show=ask` with `Options::ask` / `TV_ASK`.
- **Touches** (`touch.rs`): a Unix socket `$XDG_RUNTIME_DIR/touchveil-app-<pid>-<n>.sock`
  (0600), one connection at a time, read in a thread; events go into a queue (at most
  4096, oldest dropped). A connection that ends cancels the fingers still down and
  counts as `hidden`. Buttons (`Surface::set_button`, protocol version 3) are kept in
  the queue and written to every new connection, changes go out at once (write timeout
  500 ms; a stuck connection is dropped, the next one gets them all). A `toggle` from
  Touchveil updates the kept state, so the next connection shows it as it is.
- **GPU surfaces** (`Options::gpu` / `TV_GPU`; `gpu.rs`, `run_gpu` in `pw.rs`): the
  surface owns a ring of 4 RGBA DMA-BUFs (`DRM_FORMAT_ABGR8888`) from GBM (libgbm loaded at runtime; render node `TOUCHVEIL_RENDER_NODE`, else the first
  one). The program renders into them: `acquire_buffer` gives one (`GpuBuffer`: id, fd,
  stride, offset, fourcc, modifier; the same until submitted, `None` while all are
  busy), it renders (e.g. EGLImage as a framebuffer's color attachment), waits for the
  GPU (`glFinish` or a fence) and calls `submit_buffer(id)`. Linear (modifier 0) where
  possible, so that every GPU can import them and the CPU can read them. NVIDIA's driver
  cannot render into linear buffers (`gbm_bo_create` fails), so there they are tiled with
  the modifier the driver picks. The stream offers two
  formats, RGBA as DMA-BUF with that modifier (MANDATORY), then RGBA in memory, and
  makes its buffers itself (`ALLOC_BUFFERS`, `add_buffer`):
  - DMA-BUF (Touchveil with `[streams] dmabuf = true`): PipeWire buffer `i` is ring
    buffer `i` (`pw_buffer.user_data`); `acquire_buffer` dequeues a PipeWire buffer on
    the PipeWire thread (so never one the consumer still reads), `submit_buffer` queues
    it and triggers `process`. A buffer that PipeWire removed meanwhile drops the frame.
    No repeat of the last frame when a consumer starts: the program's next frame comes.
  - Shared memory (the default in Touchveil): memory files, and the ring buffers are
    handed out in turn; `process` copies the submitted one (mapped, between
    `DMA_BUF_IOCTL_SYNC` brackets) into a memory file. A tiled one is read with
    `glReadPixels` instead (`readback.rs`): the PipeWire thread opens a GL ES context of
    its own for that, on the same GPU (libEGL and libGLESv2 loaded at runtime). The last one is sent again when
    a consumer starts.
  - No consumer: the ring buffers in turn, submitting drops the frame.
  The PipeWire thread's state is a `RefCell`; `trigger_process` may run `process` right
  away, so it is called after the borrow ends. `TOUCHVEIL_SDK_DMABUF=memfd` makes the
  ring from memory files instead of GBM: only for tests (Mesa's software renderer
  imports them like DMA-BUFs; containers have no /dev/dri).
- **C** (`ffi.rs`): no unwinding into the caller (panics become errors),
  `tv_last_error` per thread. Built with `--profile sdk` (`target/sdk/`): `--release` has
  `panic = "abort"`, where a panic cannot be caught and would end the calling program.
- **C# and Java** (`bindings/`): thin layers over the C interface, no dependencies.
  C# (`bindings/csharp/Touchveil`, .NET 8): `DllImport("touchveil")`, `Event` and
  `GpuBuffer` are the C structs (sequential layout), errors become
  `TouchveilException`, `Surface` is `IDisposable` (plus a finalizer). Java
  (`bindings/java/src/touchveil`, Java 22+): the Foreign Function & Memory API,
  `System.loadLibrary("touchveil")` or the system property `touchveil.library`; the
  struct layouts are spelled out in `Surface.Native` (tv_buffer has 4 bytes of padding
  before `modifier`); `Event` and `GpuBuffer` are records, `Surface` is
  `AutoCloseable`. When the C interface gets a function, add it to both (Java looks up
version 3 functions as optional, so an older library still loads).

- **Connection state** (`Surface::is_connected`, `protocol_version`): the socket thread
  sets `Queue::connected` when Touchveil connects (it does when it shows the picture) and
  takes the version from the `hello` line (`hello_version`, before the `Hello` event is
  queued, so it is there when the program sees the event); both reset when the
  connection ends.
- **Connection test** (`src/bin/touchveil-check.rs`): checks in turn the processes
  (`/proc/*/comm`: `touchveil-overl`, `touchveil-daemo`), PipeWire (its clients: one
  whose `application.process.binary` is `touchveil-overlay` or whose pid is the
  overlay's means Touchveil watches streams; a 3 s timer so it never hangs), a test
  surface (`--quick` ends here and does not ask), then shown + `hello`, four rings in the
  corners (a miss that would hit a ring mirrored or turned gives a rotation hint) and a
  button. Exit code 0, 1, or 2 for wrong arguments. `tests/sdk.sh` runs it first, without
  and with the overlay, and drives the whole check.

Examples: `cargo run -p touchveil-sdk --example paint -- --ask`; the C++, C# and Java
ones are built as their header comments say (C#: `bindings/csharp/Paint`, Java:
`bindings/java/examples/Paint.java`, both the CPU gradient). `paint.rs` and `cpp/paint.cpp` draw a gradient with a dot
under each finger on the CPU, with two buttons ("Color", the toggle "Dim"),
`cpp/gl_paint.cpp` the gradient with OpenGL ES 2 into the
GPU buffers (headless EGL context, EGL_MESA_platform_surfaceless, no buttons); all print every
event (the CPU ones also `protocol <version>` after `hello`). Next steps (see the project's plan): the layout editor for `[[streams.overlay]]`,
zero-copy for GPU frames in the overlay, a control API.

### Volume panel

`[volume]`, the `volume` widget and the tray entry "Volume" (`crates/overlay/src/volume/`,
view in `app/volume.rs`). Every app's volume through PipeWire, like pavucontrol, but with
large sliders for the fingers.

**Thread** (`volume/pw.rs`): its own PipeWire connection, only while the panel or a
`volume` widget in `master` mode is shown (`vol_want`, called wherever the streams' wants
are, since both depend on the same views). It binds every node whose `media.class` is
`Stream/Output/Audio` (apps), `Audio/Sink` (outputs), `Stream/Input/Audio` or
`Audio/Source` (`[volume] inputs`), skips level meters (`stream.monitor`) and its own
nodes, and subscribes to their `Props` param: `channelVolumes` (linear) and `mute`. The
`default` metadata names the default output (`default.audio.sink`, JSON `{"name": …}`).
After the first sync, every change sends the whole list (`Msg::Volume`). Icons:
`application.icon-name`, `application.id`, the program's binary or its name, looked up
once each through `workspaces/appicon.rs` (desktop file, then icon theme).

**Scale:** shown and set on the cubic scale of wpctl and pavucontrol (1.0 = 100 %); PipeWire's
`channelVolumes` are its cube. Setting keeps the balance between channels (all scale by
the same factor). An app's stream gets new `Props` directly. A device node (`device.id`)
goes through `wpctl set-volume`/`set-mute` in a small worker thread (one at a time, a
newer volume of the same node replaces one still waiting), so WirePlumber sets the
route's hardware volume and keeps it instead of a software volume on top; without wpctl
on `PATH` devices get `Props` too. `[volume] max` up to 150 lets the sliders go past
100 % (a line marks 100 %, the percent turns orange).

**View** (`app/volume.rs`): fullscreen like the streams, ✕ on the right of the title row
(back to the panel, or closes the overlay when opened from the tray). The default output
is a wide band on top (`wide_geo`), the rest are columns 6.5 font sizes wide
(`column_geo`): apps by name, then the other outputs (`[volume] outputs`), then
recorders and inputs; centered when they fit, else they scroll sideways. Both geometry
functions are shared by drawing (the `VolCol` rows) and hit testing. A finger on a slider
(16 px slack around it) waits for `SLOP`: along the slider it changes the volume
relative to where it came down (the master horizontally, columns vertically, the whole
slider is 0 to `max`), sideways on a column it scrolls; lifted without moving it is a
tap, and two taps within 350 ms set 100 %. A value set by a finger is shown until
PipeWire reports it (at most 1.5 s), so the slider does not jump back while dragging.
The `master` widget is drawn like a slider widget (kind 2) with the default output's
level and "NN %" or "muted"; a finger sets it where it touches, like the other sliders.

**Build:** needs the cargo feature `streams` (PipeWire); without it the panel says so.

**Test:** `tests/volume.sh` starts a private dbus, PipeWire and WirePlumber, a null sink
as the default output and GStreamer test tones (`audiotestsrc ! pipewiresink`) as apps,
then the overlay in a headless Sway at 1280x800 with a fixed font size and padding, so
the places in the panel are known. It checks with `wpctl get-volume` that the master
widget sets the output, dragging the wide slider and a column changes them by the
distance moved, a double tap gives 100 %, a single tap changes nothing, the mute button
mutes and unmutes, an app that starts gets a column (the others move) and one that ends
loses it, and with `pw-cli ls Client` that the overlay is only connected while needed.

### Scratchpad

One note of pages that always stays (`crates/overlay/src/scratchpad/`, view in
`app/scratchpad/`, texts and pictures in `app/scratchpad/media.rs`, pages in `pages.rs`,
cropping in `crop.rs`, screenshots in `shot.rs`). Fullscreen like the mirror; opened from the panel's widget, ✕ goes
back to the panel, opened directly (gesture, tray), ✕ closes the overlay.

- **Model** (`scratchpad/mod.rs`): a list of elements, freehand strokes (points, color,
  width, marker), shapes (rectangle, ellipse, line, arrow from a start to an end point),
  text boxes (top left corner, text, font size, measured box), pictures (box and the file
  name of their copy) and traced pictures (box, size of the traced picture, filled
  shapes as SVG path data), in world coordinates (logical pixels at zoom 1). Undo and redo record each change with
  the indices it touched (at most 200 steps); erasing several elements in one swipe and
  clearing are one step each. The view (offset and zoom) is saved with the note.
  A picture can be pinned as the page's `background` (always at the bottom, see below)
  and `crop`ped (the part shown, as parts of the whole picture; the box is that part).
- **Pages** (`app/scratchpad/pages.rs`): the note is a list of pages (`Book`), each a
  canvas with its own view and undo history. The page shown lives in `PadView::pad`, the
  others in `PadView::pages` (its own place holds an empty stand-in). A page bar at the
  bottom center has ‹, "n / m" (opens a popup with a preview of every page, *New page*
  and *Delete page*, which asks first) and › (+ on the last page: a new page). A swipe of
  `page_fingers` (3 or more) fingers sideways turns pages: the canvas follows the
  fingers, 12 % of the width turns. An empty page that is left is dropped. The export
  popup gets *All n pages* when there is more than one.
- **Saving** (`scratchpad/store.rs`): `$XDG_DATA_HOME/touchveil/scratchpad.json`
  (`TOUCHVEIL_SCRATCHPAD` overrides it, for tests), all pages and the one shown
  (version 3); a file from before pages (one page, version 2) is read as page 1. Every change goes to a saver thread
  that writes a temporary file and renames it; before the overlay restarts (monitor gone)
  it is saved synchronously. A file that cannot be read is moved to `.json.broken` and the
  note starts empty, with a message.
- **Drawing** (`scratchpad/render.rs`): tiny-skia draws the background, its pattern and
  the elements into a picture the size of the screen (`base`). The line under the finger
  is drawn on a copy (`frame`), which goes to Slint as an image after every move; `base` is
  drawn again only when the note or the view changes. Strokes are smooth quadratic curves
  through the midpoints of their points (`ink::stroke_path`), the same in the exports.
  About 3 ms for a full screen of 2560x720 (optimized; tiny-skia is built optimized in
  debug builds too, see `Cargo.toml`).
- **Touch:** one finger draws with the tool. A second finger within 250 ms of the first
  drops what the first one started and both move and zoom the canvas (0.1 to 8); a later
  one is ignored, so a resting hand does not zoom. Line widths are screen sizes: zoomed in,
  lines are finer on the canvas. The eraser has two sides (`PadView::rub`; tapping it
  again turns it over, the icon rotates 180° in 280 ms): pink rubs out only what it
  passes over (`Element::rub`: strokes are flattened along their curve, shapes become
  lines, filled shapes go whole; pieces replace the element in place, `Pad::replace`),
  blue removes whole elements; both as one step when the finger lifts. The lasso
  selects elements with most of their points inside its loop (`Element::in_lasso`); a
  finger on the selection drags it (drawn on `frame`, hidden in `base`); a second finger
  scales it with their distance around their midpoint (line widths too, 0.05 to 20x,
  `Pad::replace` as one step); its popup duplicates or deletes it. Undo and changing the tool drop the selection. A pen line held still (moving less than 4 px) for 450 ms
  is checked on the clock tick (`ink::recognize`): nearly straight becomes a line, closed
  becomes a rectangle or an ellipse, whichever fits its box better; the shape shows at
  once and is kept when the finger lifts, moving on makes it a line again.
- **Text** (`scratchpad/text.rs`, `edit.rs`): fonts come from fontdb (system fonts) and
  their glyph outlines from skrifa; text is laid out by hand (lines as typed, advances
  only, no kerning or wrapping) and drawn as paths with tiny-skia, so the screen, PNG and
  PDF look the same. The main font is `[scratchpad] font` or fontconfig's sans-serif;
  characters it lacks come from the font `fc-match :charset=<hex>` names. A tap with the
  text tool opens a new box or an existing one (cursor at the tap) and switches the layer
  surface to `keyboard_interactivity = exclusive` through layer-shika's `ShellControl`
  (`None` again when done). The keys reach a Slint `FocusScope` (`pad-key`), and
  `edit::Editor` applies them: typing, Backspace/Delete (Ctrl: words), arrows,
  Home/End, Enter, Escape ends, Ctrl+V pastes. Slint's own `TextInput` is not used: the
  keyboard map of layer-shika sends `\r` for Enter and control characters for Ctrl
  shortcuts, and the text would be laid out differently from the canvas. layer-shika does
  not repeat held keys (it keeps the compositor's `repeat_info` but never sends
  `KeyPressRepeated`), so the overlay does (`keyrepeat.rs`, `app/keys.rs`): the
  `FocusScope` also reports releases (`pad-key-up`); `Held` decides what repeats (text,
  Backspace, Delete, arrows; with Ctrl only the latter, not Enter, Tab, Escape or Ctrl+V)
  and which release ends it (Shift may change the text between press and release, so an
  unknown release stops it too); a thread sends `Msg::KeyRepeat(gen)` after the delay and
  then at the rate, at most one waiting. Rate and delay: `[keyboard]`, else Hyprland's
  `input:repeat_rate`/`repeat_delay` (`j/getoption`, read in the background each time
  the keyboard is taken), else 25/s and 600 ms. Taking or giving back the keyboard stops
  any repeat.
- **Pictures** (`scratchpad/images.rs`): inserted pictures (PNG, JPEG, WebP; at most 64
  megapixels) are copied to `images/<FNV hash>.<ext>` next to the note and kept decoded
  (at most 2048 px a side) for drawing. Copies the note no longer uses are deleted when
  it is loaded (not on Clear, so that undo works). A new picture is centered, at most
  80 % of the view, and selected (lasso), so it can be moved, scaled or traced.
- **Vectorize** (`scratchpad/vector.rs`): vtracer (color clustering, defaults) traces the
  picture at most 1024 px a side in a thread; the shapes replace the picture as one step.
  Their parsed paths are cached per element (`vector::Paths`, not saved).
- **Clipboard** (`scratchpad/clip.rs`): wl-clipboard-rs reads it through
  ext-data-control-v1 or wlr-data-control-v1 in a thread, without keyboard focus.
  Pictures: `image/png`, `image/jpeg`, `image/webp`, or a picture file in `text/uri-list`;
  text: UTF-8 plain text, at most 20000 characters.
- **File picker** (`scratchpad/files.rs`): the files of `pick_dirs` (not subfolders)
  that fit (pictures, or `.txt`/`.md`), newest first, at most 300, as tiles below the
  toolbar. One finger scrolls, a tap inserts. Picture previews (320 px) are decoded in a
  thread that stops when the picker closes; text tiles show the first lines.
- **Popups:** tapping the active tool again opens its options as fields of at least 56 px:
  colors (`[scratchpad] colors`), five line widths, the kind of shape and "Filled".
  Text: sizes S/M/L/XL, colors, *From file*, *From clipboard*; the picture tool shows
  *From file* and *From clipboard* as soon as it is chosen. A selected picture's popup
  adds *Vectorize*, *Crop* and *Pin as background*. A tap with the lasso (moving less than 12 px) selects the topmost
  element under it. The eraser's pink side leaves texts and pictures alone; the blue
  side removes them. Drawing on the canvas closes a popup. "Clear" asks in a popup.
  "Export" opens a popup with a preview of what it writes (the page shown, or the first
  four pages with *All n pages*; 480 px renderings, `pad_page_previews`), one choice of
  *Markdown + SVG*, *PDF* or *PNG* (`EXPORT_CHOICES`), *Export* and *Copy as picture*.
  The choice starts as the first format of `[scratchpad] export`; once picked it is kept
  in `scratchpad.export.json` next to the note (`store::formats_path`) and wins over the
  config. *Copy as picture* puts the PNG of the export on the clipboard
  (`clip::set_png`, data-control; a thread of wl-clipboard-rs serves it until something
  else is copied).
- **Backgrounds and cropping:** a pinned background stays below everything
  (`Pad::set_background` moves it), the blue eraser and the lasso's loop leave it alone, a
  lasso tap selects it (its popup: *Delete*, *Crop*, *Loosen*); it cannot be dragged.
  *Crop* (`crop.rs`) draws the whole picture with the cut-off parts darkened and a frame
  with grips (32 px reach) at its corners and edges; dragging inside moves the frame.
  *Done* replaces the picture as one step; *Whole* resets, any toolbar button cancels.
  A cropped picture is drawn from a cut-out of its pixels (clipped to its box); the SVG
  uses an inner `<svg>` whose view box is the part, the PDF a clip rectangle.
- **Screenshots** (`screenshot.rs`, `app/scratchpad/shot.rs`): `touchveil-overlay
  --screenshot [MONITOR]` connects to the running overlay's control socket
  (`touchveil.overlay.sock` next to the daemon's socket; one line `screenshot [MONITOR]`,
  answer `ok` or `error: …`) and quits; the overlay binds the socket after taking the
  instance lock. The tray (*Screenshot to scratchpad*) and the picture popup
  (*Screenshot (new page)*) do the same. The monitor is the argument, else
  `screenshot_output`: `focused` (Hyprland's `j/monitors`, else `swaymsg -t
  get_outputs`), `touch` (the overlay's own) or a connector name. If it is the overlay's
  own monitor and the overlay is open, it closes first and the picture is taken after
  the closing animation. One frame through wlr-screencopy (`mirror::capture_once`, the
  mirror's code with shared memory, `[mirror] transform`), encoded as PNG in a thread
  (also kept in `screenshot_dir` if set), copied like any picture and pinned as the
  background of a new page (the last page if it is empty), fitted between toolbar and
  page bar. Then the scratchpad opens (asking the daemon with `open scratchpad` if the
  overlay is closed).
- **Export** (`scratchpad/export.rs`, in a thread): the whole note with a 24 px margin, on
  the canvas color, without the pattern. SVG and PDF (pdf-writer, one page the size of
  the content, 96 dpi) as vectors, PNG at twice the size (at most 16384 px a side). Texts
  are `<text>` in the SVG; in the PDF they are filled glyph outlines with invisible
  Helvetica text on top (WinAnsi, other characters as `?`) so that it can be searched.
  Pictures are embedded (SVG: base64 data URL; PDF: Flate-compressed RGB with a soft mask
  for transparency). The Markdown file has a heading with the date, the texts of the text
  boxes in reading order (rows top to bottom, then left to right) and the picture (`![](<name>.svg)`, or PNG);
  with `md` alone an SVG is written as well. Files are named by date and time
  (`2026-12-07_2132.md`, `-2` etc. if taken). With *All n pages* (`export::write_book`)
  the PDF has a page for each page, SVG and PNG are written per page
  (`<name>-p1.svg`, ...), and the Markdown file has a section with the texts and the
  picture of each page; empty pages are left out.
- **Markdown/PDF warning:** with Markdown + SVG or PDF picked for the export and `md_warning = true`, a warning card (see
  "Warnings", only while the scratchpad is open) explains it when the note is larger than 4 screens or falls apart into groups more than
  0.75 screens apart, when text boxes overlap, stand side by side in columns (several
  lines each), or lie on drawings (`export::md_issues`). With PDF picked, only the size
  issues (large, groups apart) warn, as "Hard to read as a PDF"; PNG never warns. Numbers that change while
  drawing update its text; only a new kind of issue brings it back once put away. Errors
  (reading the note, export, clipboard, pictures) are warning cards too; short notes
  ("Exported", how to type) still go by themselves.

**Test:** `tests/scratchpad.sh` runs the overlay in a headless Sway at 2560x720 with a
stand-in daemon and checks drawing, shape recognition, popups, both eraser sides and undo, the lasso, zoom,
the Markdown warning (pushed away), typing into a text box (wtype), text and a picture from the clipboard
(wl-copy), tracing, the file picker, the export popup (picking PNG, all four formats written, copy as
picture) and that the note survives a restart (screenshots with a
directory argument). `tests/screenshot.sh` adds a second headless output (orange) and
checks `--screenshot` (background of page 1, kept in `screenshot_dir`), that the eraser
and the lasso loop leave the background alone, cropping with the grips, loosening and
undo, the picture popup's screenshot button (page 2), ‹, the three finger swipe, the
pages popup, exporting all pages, a restart, and that `--screenshot` fails without an
overlay.

### Tray

The icon (`tray.rs`) is started before the monitor is looked for. While the overlay waits
for its monitor, the menu says so and only *Edit config*, *Show log* and *Quit* work. Registering with
the bar and every change of the icon happen in a thread of their own, because a bar that
does not answer blocks them. After an error (no session bus yet, the bar ended while it was
asked) that thread registers anew, after 1 s, then less and less often, at most 30 s apart.
If the overlay cannot open, a notification names the reason, as far as sysfs and the
device files tell (`touchscreen.rs`): no touchscreen, or no permission.
A dark outline (`icon.rs`) keeps the light icon visible on light bars.

The menu's entries (`tray.rs`) send `Msg::Tray(View)`; `app/tray.rs` opens the view.
With the overlay closed it asks the daemon and shows the view once that opens; a request
the daemon drops (a gesture is running, or there is no touchscreen) is forgotten after 2
s, with a notification. Without a connection to the daemon (or if it breaks while
waiting) the notification names the service; that also holds for the icon itself, which
can be clicked when the menu is greyed out, and for a screenshot that should open the
scratchpad. With the overlay open it leaves what is shown (a touch app hears `hidden`)
and switches. Only the layout editor stays, because switching would throw changes away.

*Edit config*, and *Text editor* in the layout editor (`open_config.rs`), do without
`xdg-open`: it starts a terminal editor without a window and still reports success. The
default app for `application/toml`, else `text/plain` (`xdg-mime`), is started in its
own session, a `Terminal=true` one in `[apps] terminal`; then `$VISUAL`/`$EDITOR` in the
terminal. In Hyprland, `j/clients` tells whether a window showed up. If none did after
1.5 s, the window that took the file is focused: the app's own one naming it, or once
the starter ended any that names it, or any of the app. After 5 s without a window a
notification says so. A program that still runs after 20 s is left alone: no second
editor is started, because its window may come later. Clicks meanwhile only say that the
editor is still starting. Elsewhere only the exit code counts. Without an editor,
`org.freedesktop.FileManager1.ShowItems` shows the file selected in its folder, else the
default app for folders opens it; the last resort is a notification
(`org.freedesktop.Notifications`, else Hyprland's own) and a warning card.

*Show log* (`log.rs`) opens `touchveil-log.txt` the same way (`text/x-log`, else
`text/plain`): the overlay's messages of this run, the service's last 300 lines
(`journalctl`) and the overlay's run before, collected on every click. Once the overlay
holds the instance lock, its stderr goes through a process of its own (`--write-log`),
which passes it on and also writes it, with the time, to `overlay.log` in
`$XDG_STATE_HOME/touchveil` (`~/.local/state/touchveil`); the start before becomes
`overlay.old.log`. That process ends when nobody holds its input any more, so the last
lines of a crash get there too. Starting over after the monitor was unplugged goes on in
the same log (`--logging`). A log over 1 MiB loses its older half.

**Test:** `tests/tray.sh` clicks the menu's entries over D-Bus, with scripts as editors and
a stand-in for Hyprland's command socket.

### Warnings

Messages that need attention (a config error, rows or folders of the app gallery that could
not be saved; in the scratchpad its Markdown warning and errors) are yellow cards at the bottom
center, above everything else, while the overlay is open (`crates/overlay/src/warnings.rs`
holds the state and geometry, `app/warnings.rs` draws them and feeds them the touches).
Each warning has an id; `warn(id, text)` shows or updates it, `unwarn(id)` removes it.

- A card can be pushed with a finger in any direction; let go far enough (a quarter of its
  width sideways, most of its height up or down), it shrinks into a yellow "!" badge in the
  bottom corner on the overlay's side (`[gesture] edge`: left and the left corners give
  bottom left, everything else bottom right). Otherwise it snaps back.
- With `dismiss = "fade"` (default), a card also fades out by itself `fade_after` seconds
  after the overlay showed it, into the same badge. The timer starts again on every
  opening. `dismiss = "swipe"` only puts cards away when pushed.
- The badge shows the number of warnings when there are several. A tap on it brings them
  all back. With `badge = false` no badge is left.
- The same text again keeps a warning away; a changed text shows it again
  (`warn_in` takes a separate key for that). Nothing is kept across restarts.
- A warning can belong to a view (`warn_in(id, Some(view), …)`, `warn_view`): it only
  shows, and only counts in the badge, while that view is open (the scratchpad).
- Hits are tested before everything else. In the mirror's pointer mode, touches on the
  picture go to the daemon, so a card over the picture cannot be pushed there.
- Card heights are estimated from the text (average glyph width), a little generously.

**Test:** `tests/warnings.sh` breaks the config in a headless Sway, pushes the card away,
taps the badge, lets a card fade out and fixes the config, and checks each step for the
yellow in grim pictures (needs python3 with Pillow).

## Buttons and switches

Tiles show their state by color and a little depth, kept subtle on purpose (Simon: it
must not distract). A toggle that is on mixes its accent into the tile and stands out
fully (`[theme] shadow`, `raised`: a soft drop shadow and a faint light along the top
edge); plain buttons stand out half as much; pressed tiles lose the shadow and get a soft
shade from the top, as if pushed in; everything else is flat. Changes are animated
(`animation_ms`). `indicator = false` hides a toggle's small switch.

`type = "switch"` has 2 to 8 `cases`, drawn as a bar of segments in that order. The label
goes on the left, or above the bar in a tile of two or more rows (`switch_bar`, which the
hit test and `overlay.slint` share via `plot-*`). `config::match_case` picks the marked
case from the output of `state`: the first case whose `value` (default: its label)
matches as a glob (`streams::glob`, case ignored), else the `default` case; a default case
without its own value is never matched as a pattern (its label is often `?`). A finger
marks the segment under it while it slides; lifting on the tile runs that case's `exec`,
marks it at once and reads `state` again, like a toggle (no new command while one runs).
Without `state` the marked case lives in the widget state, starting at `initial`.

`icon` and `font_size` work on toggles and everything drawn like a button
(`Widget::icon_allowed`); other types refuse them, because graphs and switches lay
themselves out with the theme's font size. `appicon::widget_icon` finds the file (path,
app icon, then actions, devices and status of the icon themes), and `Overlay::icons` keeps
the loaded pictures until the config changes. A missing icon is logged and the tile shows
its label, or the icon's name if it has none.

The layout editor compares an icon's average color with the tile (`contrast.rs`, WCAG
ratio) and notes a contrast below 2.5:1 under the icon's field. It is only a note, nothing is
enforced (Simon). `icon_color` below it draws the icon as a silhouette in that color
(Slint's `colorize`).

**Test:** `tests/buttons.sh` checks toggle colors, the case marked from `state` (exact,
pattern, own accent, default), a tap on a segment, a switch without `state`, and icons
(path, theme name, missing, with `confirm`) and `font_size`.

## Layout editor

✎ in the header (`[overlay] edit_button`, left of ✕; the warnings' "!" sits in a bottom
corner, so they never meet) or *Edit layout* in the tray turns the panel into an editor
(`crates/overlay/src/editor.rs` holds the rules, `app/editor.rs` the touches and drawing).
While it is open the header is a toolbar (Cancel, ↶, ▦ columns×rows, Done), empty cells
are outlined, widgets run no commands (displays and graphs keep updating), and tapping
next to the panel, pushing it back and `auto_close_s` do nothing. If the overlay closes
anyway (gesture, daemon), the changes are thrown away.

- Dragging a tile moves it; the cell under the middle of its first cell is the target,
  shown blue (free, or exactly on a widget of the same size: the two swap) or red
  (occupied or outside: it goes back). The handle in its bottom right corner resizes it
  by the cell under its last cell; × deletes it.
- The handle at the panel's inner edge sets `[overlay] size` in 5 % steps (0.2 to 1.0),
  laid out live; its hit area lies mostly outside the panel, and tile corners win.
- ▦ opens a popup with − / + for columns and rows (1 to 12); shrinking stops where a
  widget would fall out.
- Every change is one undo step; dragging the panel size is one step too.
- *+ Widget* or a tap on an empty cell opens a sheet (`app/editor_sheet.rs`) with the types
  and ready-made widgets (`widget_form.rs`: `TYPES`, `TEMPLATES`). A new widget goes to the
  tapped cell (shrunk until it fits) or the first free place of its size, then its
  properties open. A tap on a widget opens them too.
- The sheet never covers the grid (`layout.rs`: `sheet_places`): it lies next to the panel
  if the screen has room there, else the grid shrinks and the two share the panel. The grid
  stays usable meanwhile (another widget, another cell), and what the sheet is about is
  marked in it. The panel's size handle is hidden as long as the sheet is open.
- A new widget is a draft (`Draft`) until *Add* below its properties. It already lies in the
  editor's state, so it is drawn, moved, resized and checked like the others; *Discard*, its
  × and *‹ Back* (to the types) take back every undo step since then, *Add* makes them one
  (`Editor::undo_to`, `squash`). Meanwhile the other widgets and Done, ▦ and + Widget are
  locked, a tap on an empty cell moves the draft, and *Add* refuses an incomplete one.
- The properties form is made from `widget_form::TYPES`: per type its fields (text,
  command, whole number, number, yes/no, yes/no/unset, color) and its list (`series` of
  a graph, `cases` of a switch: add, remove, move up). A widget is edited as a TOML
  table, so keys the form does not know stay. Every change is checked like the file
  (`widget_form::check`: deserialize, then `Config::check` with only this widget);
  what is wrong is shown on top of the form, and the tile gets a red outline. *Done*
  opens the first incomplete widget instead of saving.
- Text fields take the keyboard like the scratchpad's text boxes (layer shell
  `keyboard_interactivity` exclusive while one is tapped, keys through the same
  `FocusScope`); Enter, Tab or Escape or another tap ends it. Ctrl+V pastes text
  (`keys::field_paste`, `Msg::FieldClip`): a command keeps its lines, other fields get one
  line; a paste that arrives after typing there has ended is dropped. There is no on-screen
  keyboard (decided with Simon), so types and templates come with working defaults.
- ▶ *Test* runs the command the widget would read (`state`, `value`, a display's or
  button's `exec`, a graph line's command) with a 5 s timeout and shows its first lines.
  *Text editor* opens the config file with `xdg-open`.
- The editor changes `self.cfg` (places, grid, size) and lays out again, so drawing and
  hit testing are the usual ones; deleted widgets get an empty rectangle. *Cancel* (a
  second tap once something changed) and closing restore the config from the start.
- *Done* calls `config::save_layout`: with `toml_edit`, only `col`, `row`, `w`, `h` of each
  `[[widget]]` (by position), the keys the form changed, removed tables, new tables at
  the end (`series`/`cases` one inline table per line), and `[grid]` / `[overlay] size`
  when they changed are touched; comments behind values stay, a deleted widget takes the comment
  lines right above it along but leaves a paragraph before a blank line to the next one.
  If the file is no longer what it was when the editor opened, nothing is written (a
  warning says so). The old file is kept as `config.toml.bak`; the new one is checked to
  parse, written next to it and renamed. Then the overlay reloads it.

**Test:** `tests/editor.sh` moves, swaps, blocks, resizes and deletes widgets, changes the
panel size, the grid and undoes in a headless Sway, then checks the written config
(places, comments, backup) and that Cancel writes nothing; then it checks that the sheet
leaves the grid visible and that a new widget stays only after Add, adds a display on an
empty cell and types its command with `wtype`, adds a switch with + Widget, checks that
Done refuses an incomplete button and saves after undo.

## Graph widgets

`type = "graph"` draws one or more lines of recent values (`crates/overlay/src/graphs.rs`,
`sensors.rs`, `app/graphs.rs`). Every line has its own thread that samples it every
`interval_ms` and keeps `history` seconds (plus two intervals) of `(time, value)`, `None`
for a gap. Built-in sources read /proc and /sys only (`/proc/stat` for CPU, `meminfo`,
hwmon `temp*_input`, amdgpu's `gpu_busy_percent` and `mem_info_vram_*`, net `statistics`,
`/proc/diskstats` of whole disks); counting sources give their first value on the second
sample. They run all the time, so a graph has its history as soon as the overlay opens
(decided with Simon: cheap enough); `exec` lines run only while the overlay is open
(`Graphs::set_open`), unless `always = true`, and start at once when it opens. The value
of a command is its `field`-th number. Three samples in a row without a value make a
warning card (`graph-<widget>-<line>`), a value clears it.

Drawing: on the overlay's clock tick, widgets whose lines got new samples are synced.
The newest sample is at the right edge (so the graph moves in steps of one sample); the
lines are SVG path commands in the pixels of the plot area (`Path` with a viewbox of the
same size), with a faint area below each. The scale runs from `min` to `max`, or to 100
when every line is a percentage, or to the next 1/2/2.5/5·10ⁿ above the largest value
shown. The sampling threads restart only when a graph's config changes, so other edits
keep the history.

**Test:** `tests/graphs.sh` checks in a headless Sway that commands do not run while
closed, built-in lines are drawn right after opening, a command line is drawn, a
failing command shows a warning card and commands stop on close.

## All options

`config.example.toml` lists every option with a comment. The ones the README skips:

| Option | Default | Effect |
|--------|---------|--------|
| `device` | first touchscreen | Name filter (`*` wildcards) when there are several touch devices. |
| `socket` | `$XDG_RUNTIME_DIR/touchveil.sock` | Socket path (read at start). |
| `rotate` | `0` | Rotation of the touchscreen against the image: 0, 90, 180, 270. |
| `[gesture] strip_width` | `0.04` | Edge strip width as a share of the screen (0.01 to 0.25). |
| `[gesture] fingers` | `2` | Fingers needed. |
| `[gesture] arm_window_ms` | `0` | Time a candidate waits for the other fingers, `0` = no limit. |
| `[gesture] travel` | `0.35` | Distance (share of the screen) for 100 % progress. |
| `[gesture] open_threshold` | `0.5` | Progress at which releasing opens. |
| `[gesture] fling` | `true` | Fast flick opens below the threshold, fast flick back cancels. |
| `[gesture] gather_ms` | `60` | With custom gestures anywhere: how long a new finger waits for more (0 to 500). |
| `[[gestures]] kind`, `fingers`, `direction`, `edge` | `"swipe"`, 3 (edge: `[gesture] fingers`), –, – | What the gesture is (see "Custom gestures"). |
| `[[gestures]] distance`, `repeat`, `hold_ms` | `0.15`, `0`, `500` | Way until a swipe/edge fires, again every `repeat` further; rest time of a hold. |
| `[[gestures]] dispatch`, `exec`, `label`, `feedback` | –, –, the action, `true` | Hyprland dispatcher or shell command; the hint's text, and whether it shows. |
| `[actions] on_open`, `on_close` | | Commands (argument list) run on open/close. |
| `[overlay] title`, `close_button` | `"Touchveil"`, `true` | Header of the panel. |
| `[overlay] tap_outside_closes` | `true` | Tap next to the panel closes it. |
| `[overlay] edit_button` | `true` | ✎ in the header opens the layout editor. |
| `[overlay] swipe_close` | `0.25` | How far (share of the panel) it must be pushed back to close. |
| `[overlay] show_touches` | `false` | Draw touch points (for testing). |
| `[overlay] bind_touchscreen` | `true` | Bind the virtual touchscreen to the overlay's monitor in Hyprland. |
| `[theme] dim_color` | `"#000000"` | Color of the dimming behind the panel. |
| `[theme] dim`, `border`, `border_width`, `radius`, `gap`, `padding`, `muted`, `widget`, `pressed`, `text` | | Remaining look settings. |
| widget `timeout_ms` | see above | Command timeout per widget. |
| slider `min`, `max`, `step` | `0`, `100`, `1` | Value range. |
| display `interval_ms` | `1000` | Refresh interval while open. |
| switch `cases`, `state`, `initial` | – | 2 to 8 `{ value, label, exec, accent, default }`; command printing the current case; case marked at first without `state`. |
| toggle `indicator` | `true` | Show the small switch on the right. |
| widget `icon` | – | Buttons, toggles and tiles that look like buttons: name in the icon theme, or path of a PNG or SVG (`~/` works). |
| widget `icon_color` | – | Draws the icon as a silhouette in this color instead of its own colors. |
| widget `font_size` | `[theme] font_size` | The same tiles: size of the label, 8 to 96. |
| `[theme] shadow`, `raised` | `"#00000040"`, `3` | Shadow under raised buttons; how far they stand out (0 to 12 px). |
| graph `series` | – | 1 to 6 lines: `{ source = "cpu" }` or `{ exec = "…", field = 1, always = false }`, each with optional `label`, `color`. |
| graph `interval_ms`, `history`, `min`, `max`, `unit` | `1000`, `60`, `0`, auto, auto | Sampling interval, seconds shown, scale, unit after the values. |
| `[mirror] output`, `region`, `fps`, `cursor` | –, all, `30`, `false` | Mirror of another monitor (see above). |
| `[mirror] trigger`, `edge`, `fingers` | `"edge"`, opposite edge, `[gesture] fingers` | How the mirror is opened (see the gesture). |
| `[mirror] max_zoom` | `8.0` | Largest pinch zoom, 1 to 32. |
| `[mirror] double_tap_zoom` | `2.5` | Zoom of a two-finger double tap (at most `max_zoom`); 0 = off. |
| `[mirror] rubber_band`, `fling` | `true`, `true` | Stretch past the limits and spring back; glide on after a quick two-finger drag. |
| `[mirror] bind` | `true` | Bind the mirror devices to their monitors in Hyprland. |
| `[mirror] input` | `"touch"` | `"pointer"`: one finger moves a virtual mouse pointer instead. |
| `[mirror] dmabuf` | `false` | Experimental: capture into GPU buffers instead of shared memory. |
| `[mirror] transform` | `"auto"` | Rotated/flipped monitors: `"upright"` (frames come upright, Hyprland 0.57+) or `"output"` (turn by the monitor's transform). |
| `[streams] dmabuf` | `false` | Experimental: also take streams' GPU buffers (DMA-BUF), imported and read back on the GPU. |
| `[mirror] outputs`, `switch`, `switch_fingers` | none, `["swipe", "button"]`, `3` | More monitors and how to switch between them. |
| `[workspaces] columns`, `refresh`, `mode` | `3`, `2`, `"everything"` | Tiles per row, previews per second, what a preview shows. |
| `[workspaces] special`, `button` | `false`, `true` | List special workspaces; ▦ button in the mirror. |
| `[windows] columns`, `refresh` | `3`, `2` | Tiles per row and previews per second of the window overview. |
| `[windows] order`, `tap` | `"recent"`, `"preview"` | Most recently used first or by workspace; a tap shows the window live first or switches at once. |
| `[streams] include`, `exclude`, `cameras` | all, none, `false` | Which streams are listed. |
| `[streams] columns`, `tile_fps`, `fps`, `tray` | `3`, `5`, `60`, `true` | Tiles per row, preview rate, fullscreen limit, tray entry. |
| `[streams] app_mode` | `true` | Streams with `touchveil.mode=app` are touch apps (own list, every finger). |
| `[streams] ask`, `always_show` | `true`, `[]` | Box for touch apps with `touchveil.show=ask`; apps shown without asking. |
| `[streams] touchapps_tray` | `true` | "Open touch apps" in the tray menu. |
| `[streams] panel`, `panel_outside` | `"over"`, `"close"` | The panel gesture lays the panel over a running touch app, or leaves it (`"leave"`); a finger next to that panel closes it or goes to the app (`"app"`). |
| `[scratchpad] dir`, `export` | documents folder, `["md", "svg"]` | Where "Export" writes, and the choice its popup starts with: the first format (`md`/`svg`: Markdown + SVG, `pdf`, `png`; the popup remembers later picks). |
| `[scratchpad] background`, `pattern`, `colors` | `"#1e1f24"`, `"dots"`, six colors | Look of the canvas and the colors to pick. |
| `[scratchpad] snap_shapes`, `md_warning`, `tray` | `true`, `true`, `true` | Shape recognition, Markdown warning, tray entry. |
| `[switcher] gesture`, `edge`, `fingers`, `app_fingers` | `true`, bottom (or the first free edge), `[gesture] fingers`, `1` | Edge gesture for the bar with the screen and all touch apps; `app_fingers` over a touch app. |
| `[scratchpad] gesture`, `edge`, `fingers` | `true`, first free edge, `[gesture] fingers` | Its own edge gesture (see the gesture). |
| `[scratchpad] font` | `""` (fontconfig's sans-serif) | Font family of text boxes (read once; restart the overlay after a change). |
| `[scratchpad] pick_dirs` | `["~/Pictures", "~/Downloads", "~/Documents"]` | Folders the file picker shows. |
| `[warnings] dismiss` | `"fade"` | Warning cards fade out by themselves or are pushed away; `"swipe"`: only pushed away. |
| `[warnings] fade_after`, `badge` | `6`, `true` | Seconds until a card fades out (1 to 600); leave a yellow "!" in the bottom corner. |
| `[apps] rows`, `categories` | `3`, `true` | Rows of icons, 2 to 5 (pinch or +/− change it and write it back); filter chips per main category. |
| `[apps] ask_workspace`, `close_after_launch` | `true`, `true` | Ask on which workspace to start (Hyprland); close the overlay after starting. |
| `[apps] terminal`, `prefix` | `""`, `""` | Terminal for `Terminal=true` apps (also for *Edit config*); prefix for every command (e.g. `uwsm app --`). |
| `[apps] favorites`, `hide` | `[]`, `[]` | Desktop file ids shown first (and under ★), or left out. |
| `[[apps.folder]] name`, `apps` | none | Folders of the gallery; also created and filled by holding an app. |

The overlay looks at the file every two seconds while closed and whenever it opens. When it
took over a change, it sends `reload`, and the daemon reads the file as well
(`ConfigFile::refresh`), once no gesture is running. Only `device`, `rotate` and `socket` need
`systemctl --user restart touchveil-daemon`.

### Updating the explanations

`config.toml` is never overwritten, so after an update it lacks the explanations of new
options. `config_update.rs` writes it anew from `config.example.toml` with the user's values,
`[[lists]]` and own comments in it; options the user does not have are added commented out.
The result is only used if it holds exactly the same settings. The old file is kept as
`config.toml.old`.

The overlay offers this in a box after the start (`app/config_box.rs`), at most once ever:
`~/.local/share/touchveil/config-update-offered` is created before the box appears. Configs
written by hand (hardly any comments of the example in them) are not asked about.
`touchveil-overlay --update-config` does it at any time.

**When you change or remove a comment in `config.example.toml`, add the old line to
`config.old-comments.txt`.** A comment that is in neither file counts as the user's own, so a
forgotten line stays in updated configs next to the new one.

**Test:** `tests/config-update.sh` checks the box, the updated file and the command.

## Project structure

```
Touchveil/
├── Cargo.toml, Cargo.lock    Cargo workspace
├── config.example.toml       commented example config (install.sh copies it)
├── config.old-comments.txt   comments that earlier examples had (see "All options")
├── install.sh                build, install, permissions, service (--uninstall)
├── crates/
│   ├── common/src/           shared by daemon and overlay
│   │   ├── edge.rs             edges, corners, rotation
│   │   ├── protocol.rs         messages over the socket
│   │   ├── gesture.rs          shapes of custom gestures, as sent to the daemon
│   │   └── paths.rs            socket and config paths, instance lock
│   ├── daemon/src/
│   │   ├── main.rs             startup: arguments, config, lock, socket
│   │   ├── server.rs           main loop: wait for the touchscreen, serve it
│   │   ├── router.rs           routes each finger to programs, gesture, overlay or mirror
│   │   ├── router/tests.rs     its tests
│   │   ├── gestures.rs         recognizer of custom gestures anywhere (swipe, tap, hold, pinch)
│   │   ├── device.rs           find the touchscreen, virtual devices (normal, mirror)
│   │   ├── config.rs           [gesture], [actions], device, rotate, gestures of mirror and scratchpad
│   │   └── filter.rs           name filter for device
│   ├── overlay/
│   │   ├── ui/overlay.slint    rendering (Slint)
│   │   ├── protocols/          Hyprland's workspace capture source (XML)
│   │   └── src/
│   │       ├── main.rs         startup: monitor, layer shell surface, event loop
│   │       ├── app/            overlay state
│   │       │   ├── mod.rs        messages and state
│   │       │   ├── view.rs       pass theme, layout, widgets to Slint
│   │       │   ├── touch.rs      hit testing, tap, drag, push back
│   │       │   ├── mirror.rs     mirror view: open, close, frames, pinch, double tap, fling
│   │       │   ├── mirror_box.rs box that asks which monitor to mirror
│   │       │   ├── editor.rs     layout editor: toolbar, handles, drag and drop, saving
│   │       │   ├── editor_sheet.rs  its sheet: new widget, properties form, typing, ▶ Test
│   │       │   ├── graphs.rs     graph widgets: lines for Slint, warnings
│   │       │   ├── workspaces.rs overview of workspaces and windows, live view, monitor menu
│   │       │   ├── apps.rs       app gallery: icons, stage, start question
│   │       │   ├── streams.rs    list of streams, stream fullscreen, stream widget
│   │       │   ├── stream_overlay.rs  widgets and buttons over a touch app
│   │       │   ├── stream_input.rs  touches back to a stream's program
│   │       │   ├── tray.rs       what the tray's entries open, also over another view
│   │       │   ├── touch_apps.rs  touch apps: the box asking to show one, leaving one
│   │       │   ├── switcher.rs    the bar with the screen and all touch apps
│   │       │   ├── volume.rs     volume panel: master band, app columns, dragging, mute
│   │       │   ├── gestures.rs   custom gestures: send shapes, run dispatch/exec, the hint
│   │       │   ├── keys.rs       keys while the overlay has the keyboard
│   │       │   ├── scratchpad/   scratchpad view: toolbar, popups, drawing, zoom, export (mod.rs);
│   │       │   │                 text boxes, pictures, clipboard and file picker (media.rs);
│   │       │   │                 pages (pages.rs), cropping (crop.rs), screenshots (shot.rs)
│   │       │   ├── gpu.rs        shows DMA-BUF frames as OpenGL textures
│   │       │   ├── config_box.rs box that offers to update the config's explanations
│   │       │   ├── warnings.rs   draws warning cards and badges, their touches
│   │       │   └── widgets.rs    commands of buttons, toggles, sliders, displays
│   │       ├── config.rs       [overlay], [theme], [grid], [mirror], [warnings], [[widget]], live reload
│   │       ├── gestures.rs     [[gestures]]: checks, shapes for the daemon
│   │       ├── editor.rs       layout editor rules: places, collisions, swap, grid, undo
│   │       ├── layout.rs       geometry: panel, grid, hit areas
│   │       ├── widget_form.rs  widget types for the editor: fields, templates, checks
│   │       ├── apps.rs         installed apps from desktop entries, start commands
│   │       ├── hypr.rs         binds the virtual touchscreens, sets the veil's blur (Hyprland)
│   │       ├── pointer.rs      virtual pointer of the mirror's pointer mode
│   │       ├── mirror.rs       screencopy thread of the mirror
│   │       ├── workspaces.rs   workspace and window list, switching, previews (own thread)
│   │       ├── workspaces/hyprctl.rs  windows from Hyprland's command socket, focus, move
│   │       ├── workspaces/appicon.rs  app icons from desktop files and icon themes
│   │       ├── workspaces/fake.rs  fake compositor for the workspace and window tests
│   │       ├── scratchpad/     the note: elements, undo (mod.rs), ink geometry and shape
│   │       │                   recognition (ink.rs), drawing (render.rs), saving (store.rs),
│   │       │                   Markdown/SVG/PDF/PNG export (export.rs), text layout (text.rs),
│   │       │                   typing (edit.rs), pictures (images.rs), tracing (vector.rs),
│   │       │                   clipboard (clip.rs), file picker listing (files.rs)
│   │       ├── volume/         volume of apps and devices (PipeWire): list, scale (mod.rs),
│   │       │                   PipeWire thread, Props, wpctl worker (pw.rs)
│   │       ├── streams/        streams from other programs (PipeWire)
│   │       │   ├── mod.rs        list, wants, frames handed to the event loop
│   │       │   ├── pw.rs         PipeWire thread: registry, one stream per shown node
│   │       │   ├── convert.rs    pixel formats and MJPEG to RGBA, scaled down
│   │       │   └── gpu.rs        DMA-BUF frames: EGL import, drawn and read back as RGBA
│   │       ├── screenshot.rs   `--screenshot`: control socket, taking the picture
│   │       ├── keyrepeat.rs    repeat of held keys
│   │       ├── shm.rs          shared memory for captured pictures
│   │       ├── upright.rs      pixel formats, turning frames of rotated monitors
│   │       ├── dmabuf.rs       GBM buffers and EGL import for DMA-BUF capture
│   │       ├── fog.rs          fog wall of the edge hint
│   │       ├── viewport.rs     zoom and position of the mirror
│   │       ├── motion.rs       spring back, double tap zoom and fling of the mirror
│   │       ├── graphs.rs       graph widgets: sampling threads, scale, paths
│   │       ├── sensors.rs      built-in graph sources from /proc and /sys
│   │       ├── config_update.rs new explanations in an existing config.toml, --update-config
│   │       ├── warnings.rs     warning cards: state, geometry, pushing away
│   │       ├── exec.rs         commands with timeout and process groups
│   │       ├── link.rs         connection to the daemon
│   │       ├── touchscreen.rs  why the touchscreen does not work (missing, no permission)
│   │       ├── tray.rs         tray icon
│   │       ├── log.rs          log file of the overlay, "Show log"
│   │       ├── open_config.rs  "Edit config", "Show log": editor, else folder, else notification
│   │       ├── icon.rs         Touchveil's icon, drawn for the tray
│   │       ├── ticker.rs       clock for displays and timeouts, frames of the fog
│   │       └── outputs.rs      monitor selection, waiting for it, unplug
│   └── sdk/                  Touchveil SDK (libtouchveil) for touch apps
│       ├── include/touchveil.h C interface
│       ├── examples/         paint.rs, cpp/paint.cpp, cpp/gl_paint.cpp: smallest touch apps
│       ├── bindings/         csharp/ (Touchveil library, Paint example), java/ (src/touchveil, examples/Paint.java)
│       └── src/
│           ├── lib.rs          Rust API: Surface, Options, Event, GpuBuffer
│           ├── pw.rs           PipeWire video source (driver, RGBA, touch app properties)
│           ├── gpu.rs          GPU surfaces' buffers (GBM, linear RGBA DMA-BUFs)
│           ├── touch.rs        touch socket, protocol 2, event queue
│           ├── ffi.rs          C functions (tv_*)
│           └── bin/touchveil-check.rs  connection test
├── packaging/                udev rule, systemd service, app entry and icon
├── tests/hotplug.sh          monitor hotplug test in a headless Sway
├── tests/workspaces.sh       workspace, window and app overview test in a headless Sway
├── tests/scratchpad.sh       scratchpad test in a headless Sway
├── tests/screenshot.sh       screenshots, pages and cropping in the scratchpad, headless Sway
├── tests/rotated.sh          rotated monitors in the mirror, headless Sway
├── tests/mirror-motion.sh    double tap, rubber band and fling in the mirror, headless Sway
├── tests/streams.sh          streams test: private PipeWire, GStreamer, headless Sway
├── tests/touchapps.sh        touch apps test: box, direct touch, protocol 2, panel gesture, switcher
├── tests/sdk.sh              SDK test: touchveil-check, Rust, C++, C#, Java and OpenGL examples as touch apps, headless Sway
├── tests/tray.sh             tray test: menu over D-Bus, views, "Edit config", headless Sway
├── tests/mirror-setup.sh     mirror setup test: monitor box, saving, notes, headless Sway
├── tests/tray-icon.sh        tray icon test: hanging or restarting bar, late bus or monitor
├── tests/volume.sh           volume panel test: private PipeWire, test tones, headless Sway
├── tests/gestures.sh         custom gestures (overlay side) in a headless Sway
├── tests/warnings.sh         warning cards test in a headless Sway
├── tests/graphs.sh           graph widgets test in a headless Sway
├── tests/buttons.sh          button look and switch test in a headless Sway
└── tests/editor.sh           layout editor test in a headless Sway
```

## Building and testing

```sh
cargo build --release
cargo test
cargo fmt --all --check && cargo clippy --all-targets -- -D warnings
shellcheck install.sh tests/*.sh
# run locally with the example config:
cargo run -p touchveil-daemon -- --config config.example.toml
cargo run -p touchveil-overlay -- --config config.example.toml
```

The same checks run in GitHub Actions on every pull request and every push to `main`
(`.github/workflows/ci.yml`).

The daemon's state machine is tested without hardware: `router/tests.rs` feeds evdev
events into the router with a recording sink and a socket pair as the overlay. The overlay
can be tested without a touchscreen by talking to its socket directly: start a small
script that listens on the socket, run `touchveil-overlay --config … --monitor …`, then
send lines such as `progress 1.0`, `open`, `down 0 0.5 0.5`, `up 0`. This works in a
headless Sway (`WLR_BACKENDS=headless`), also without any input devices (see "Mouse and
keyboard only when present" below).

`tests/hotplug.sh` does this for monitor hotplug: it starts a headless Sway, plugs outputs
in and out (`swaymsg create_output`, `swaymsg output … unplug`) and checks that the overlay
waits for its monitor, starts over after an unplug and stays with its monitor. CI runs it
after the tests (`cargo build -p touchveil-overlay && tests/hotplug.sh`; needs sway 1.9
or later and python3). `tests/workspaces.sh` does the same for the workspace overview, see
"Workspace overview" above, `tests/scratchpad.sh` for the scratchpad,
`tests/rotated.sh` for rotated monitors in the mirror (needs swaybg and grim as well),
`tests/mirror-motion.sh` for double tap, rubber band and fling in the mirror (the same),
`tests/streams.sh` for the streams (needs pipewire, wireplumber, dbus-daemon,
gst-launch-1.0 with the pipewire plugin and grim), see "Streams", `tests/touchapps.sh`
for touch apps (the same), see "Touch apps", `tests/sdk.sh` for the SDK (the same, plus
a C++ compiler, libEGL and libGLESv2 headers and pw-dump; the C# and Java examples run
when dotnet (.NET 8) and Java 22+ are there, `SDK_BINDINGS=require` makes them a must;
build the examples and `touchveil-check` first with `cargo build -p touchveil-sdk --lib --examples --bins`),
`tests/volume.sh` for
the volume panel (the same, plus wpctl and pw-dump), see "Volume panel", `tests/graphs.sh` for the graph widgets and `tests/buttons.sh` for buttons and switches (the same), and `tests/warnings.sh`
for the warning cards (needs grim and python3 with Pillow).

## Changes to layer-shika

The overlay uses layer-shika from Touchveil's fork,
[Otzlotz/layer-shika](https://github.com/Otzlotz/layer-shika), pinned to a commit
(`rev` in `crates/overlay/Cargo.toml`). It is upstream commit `0a68433` plus one commit
with the changes below, and one that removes the examples for the removed session lock and
popups. To change layer-shika, commit in the fork and move the `rev`.

- **Output names at startup:** the `OutputPolicy` got no connector names at startup, so
  the monitor could not be selected by name. `prefetch_output_metadata()` is now called
  before the surfaces are created.
- **Output size:** because of the prefetch, the mode events arrived before there were any
  surfaces, and the overlay stayed 1×1 pixel. The mode is now remembered and applied later.
- **Rendering without a Wayland event:** if the event loop was woken by another source
  (here the socket), `process_events` bailed out on `WouldBlock` before rendering, and the
  overlay showed the previous state.
- **Animations:** the event loop slept until an event arrived, and Slint animations
  jumped to the end. During an animation it now redraws at the frame rate (~60 Hz).
  Slint's clock is also advanced before every callback; otherwise an animation started
  after an idle phase began in the past and was over immediately.
- **Mouse and keyboard only when present:** `wl_pointer` and `wl_keyboard` were always
  requested. wlroots compositors such as Sway abort this with a protocol error when these
  devices are missing. They are now only created once the seat reports them, and released
  when they go away. Also, every surface held a copy of the pointer that released it for
  everyone when the surface was removed (e.g. monitor unplugged).
- **Without winit:** the Slint feature `backend-winit-wayland` was not needed (layer-shika
  brings its own platform) but pulled in winit and ~55 more crates. In exchange, Slint is
  now at least 1.18.1 and `wayland-backend` with `client_system` is listed directly.
- **Without screen lock and popups:** Touchveil uses neither `ext-session-lock` nor
  `xdg_popup`. Both are removed along with their domain types and API (~6,300 lines). A
  `PopupWindow` (also `ContextMenu`, `ComboBox`) in the `.slint` file therefore no longer
  works.
