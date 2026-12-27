# Touchveil SDK (libtouchveil)

Show a picture on Touchveil's touchscreen from your own program, game or mod, and get
its touches back. Such a program is a *touch app*: Touchveil lists it under "Touch
apps", and shown fullscreen every finger on it goes straight to the program
(multitouch, no zoom, no delay). Touchveil's panel gesture lays the panel over it while it
keeps running; "Leave app" there leaves it.

Needs a running PipeWire and Touchveil 0.3 or later with touch apps. License: MIT OR
Apache-2.0 (link it from programs of any license).

## Connection test

`touchveil-check` checks step by step that a program on this machine can show a picture
on Touchveil and get its touches, and says what to do where it fails:

```sh
cargo run -p touchveil-sdk --bin touchveil-check            # everything, with touches
cargo run -p touchveil-sdk --bin touchveil-check -- --quick # nothing to touch
```

1. Touchveil runs (overlay and daemon).
2. PipeWire runs, and Touchveil watches it for streams.
3. A test picture goes to Touchveil as a touch app.
4. Touchveil shows it (tap *Show* in its box) and connects: protocol version and the
   picture's size on the touchscreen.
5. Touches arrive where they should: touch the four rings in the corners (touches that
   look mirrored or turned get a hint about the touchscreen's rotation).
6. Buttons work: tap the button Touchveil draws over the picture.

`--quick` stops after step 3 (the picture does not ask to be shown), for scripts.
`--timeout SECONDS` (60) is how long each step waits for you, `--no-ask` waits for you to
pick the picture in "Touch apps" instead of asking. Exit code 0 when every check passed,
1 when one failed. Lines start with `[ ok ]`, `[FAIL]` (with what to do below it),
`[warn]`, `[skip]` or `[ .. ]` (waiting for you).

Your own program can show the connection too: `Surface::is_connected` (Touchveil connects
when it shows the picture) and `Surface::protocol_version` (2: touches, 3: also buttons);
C `tv_is_connected`, `tv_protocol_version` (library version 4), C# `IsConnected`,
`ProtocolVersion`, Java `isConnected()`, `protocolVersion()`.

## Rust

```toml
[dependencies]
touchveil-sdk = { path = "path/to/Touchveil/Touchveil/crates/sdk" }
```

```rust
use touchveil::{Event, Options, Surface};

let surface = Surface::open(&Options::new("My map", 640, 360).ask(true))?;
let mut pixels = vec![0u8; 640 * 360 * 4]; // RGBA
loop {
    while let Some(ev) = surface.poll_event() {
        if let Event::Down { id, x, y } = ev {
            println!("finger {id} at {x} {y}"); // 0..1 across the picture
        }
    }
    // draw into `pixels`, then:
    surface.submit_rgba(&pixels, 640 * 4)?;
}
```

## C and C++

```sh
cargo build -p touchveil-sdk --profile sdk   # target/sdk/libtouchveil.so and .a
c++ -I crates/sdk/include app.cpp -L target/sdk -ltouchveil
```

```c
#include <touchveil.h>

tv_surface *s = tv_open("My map", 640, 360, TV_ASK);
if (!s) { fprintf(stderr, "%s\n", tv_last_error()); return 1; }
tv_event ev;
while (tv_poll_event(s, &ev) > 0)
    if (ev.kind == TV_EVENT_DOWN) printf("finger %u at %f %f\n", ev.id, ev.x, ev.y);
tv_submit_rgba(s, pixels, 640 * 4);
tv_close(s);
```

Build the library with `--profile sdk`, not `--release`: it is the same optimized build,
but an internal error (a Rust panic) comes back as an error (`tv_last_error`) instead of
ending your program.

All functions are in [include/touchveil.h](include/touchveil.h). The static library
also needs `-lpipewire-0.3 -lpthread -ldl -lm`.

## C#

`bindings/csharp/Touchveil` (.NET 8, P/Invoke, no other dependency): reference the
project, and put `libtouchveil.so` where the loader finds it (`LD_LIBRARY_PATH`, next to
the program, or a system path).

```csharp
using Touchveil;

using var surface = Surface.Open("My map", 640, 360, ask: true);
var pixels = new byte[640 * 360 * 4]; // RGBA
while (true)
{
    while (surface.PollEvent(out Event ev))
        if (ev.Kind == EventKind.Down) Console.WriteLine($"finger {ev.Id} at {ev.X} {ev.Y}");
    // draw into pixels, then:
    surface.SubmitRgba(pixels);
}
```

## Java

`bindings/java/src` (package `touchveil`, Java 22 or later through the Foreign Function
& Memory API, no other dependency): compile it with your program. It loads
`libtouchveil.so` from `java.library.path` (or the file in the system property
`touchveil.library`); run with `--enable-native-access=ALL-UNNAMED`.

```java
import touchveil.*;

try (Surface surface = Surface.open("My map", 640, 360, true)) {
    byte[] pixels = new byte[640 * 360 * 4]; // RGBA
    while (true) {
        for (var ev = surface.pollEvent(); ev.isPresent(); ev = surface.pollEvent())
            if (ev.get().kind() == Event.Kind.DOWN) System.out.println(ev.get());
        // draw into pixels, then:
        surface.submitRgba(pixels, 0);
    }
}
```

Both have the GPU surfaces below too (`gpu: true` / `open(..., true, true)`,
`AcquireBuffer` / `acquireBuffer`, `SubmitBuffer` / `submitBuffer`).

## Buttons

Touchveil can draw buttons over your picture, in its own look. Fingers on them do not
reach the picture; presses come back as events. Rectangles go from 0 to 1 across the
picture, like touches.

```rust
use touchveil::{Button, Event};

const JUMP: u32 = 1;
const MAP: u32 = 2;
surface.set_button(JUMP, &Button::new("Jump", [0.8, 0.75, 0.18, 0.2]))?;
surface.set_button(MAP, &Button::toggle("Map", [0.8, 0.05, 0.18, 0.2], false))?;
while let Some(ev) = surface.poll_event() {
    match ev {
        Event::ButtonDown { id: JUMP } => { /* held from here ... */ }
        Event::ButtonUp { id: JUMP } => { /* ... to here: pressed */ }
        Event::ButtonCancel { id: JUMP } => { /* slid off: not pressed */ }
        Event::ButtonToggle { id: MAP, on } => { /* show or hide the map */ }
        _ => {}
    }
}
```

C: `tv_set_button(s, id, label, x, y, w, h, flags)` (flags `TV_BUTTON_TOGGLE`,
`TV_BUTTON_ON`), `tv_set_button_on`, `tv_remove_button`, events `TV_EVENT_BUTTON_DOWN`,
`_UP`, `_CANCEL`, `_TOGGLE` (`x` is 1 for on). C#: `SetButton`, `SetButtonOn`,
`RemoveButton`, `EventKind.Button*`, `ev.On`. Java: `setButton`, `setButtonOn`,
`removeButton`, `Event.Kind.BUTTON_*`, `on()`.

Ids are yours (1 or more), at most 64 buttons. Set them any time: Touchveil gets them
whenever it shows the picture. The user can also lay widgets of their own over your app
in Touchveil's config (`[[streams.overlay]]`); with `send = <id>` such a button presses
your button `id`, so you can offer buttons for the user to place.

## Frames from the GPU

A game that draws its second view with OpenGL or Vulkan does not need to read it back:
open the surface as a GPU surface and render straight into its buffers, RGBA
DMA-BUFs (`DRM_FORMAT_ABGR8888`, row 0 at the top). They are linear (modifier 0) where the
GPU can render into that; NVIDIA's driver cannot, there they have a modifier of its own.
Always pass the buffer's `modifier` on when importing it.

```c
tv_surface *s = tv_open("My map", 640, 360, TV_GPU | TV_ASK);
tv_buffer b;
if (tv_acquire_buffer(s, &b) > 0) {         /* 0: all busy, skip this frame */
    GLuint fbo = framebuffer_for(&b);       /* import once per b.id, keep it */
    glBindFramebuffer(GL_FRAMEBUFFER, fbo);
    draw();
    glFinish();                             /* Touchveil may read it right after */
    tv_submit_buffer(s, b.id);
}
```

In Rust: `Options::gpu(true)`, `Surface::acquire_buffer`, `Surface::submit_buffer`.
Import a buffer in OpenGL with `EGL_EXT_image_dma_buf_import` (an EGLImage as the color
attachment of a framebuffer, see `examples/cpp/gl_paint.cpp`), in Vulkan with
`VK_EXT_external_memory_dma_buf` and `VK_EXT_image_drm_format_modifier`. A surface has
the same 4 buffers for its whole life; `fd` belongs to the surface (do not close it).

Needs a GPU with a DRM render node and libgbm (`TOUCHVEIL_RENDER_NODE=/dev/dri/renderD129`
picks another GPU; render on the same one). Touchveil takes the buffers as they are with
`[streams] dmabuf = true`; otherwise the SDK copies each frame into shared memory, which
still works but costs a read over the CPU (buffers that are not linear are read with
OpenGL ES, this needs libEGL and libGLESv2).

## Events

| Event | Meaning |
|---|---|
| `Hello { width, height }` | The picture's size on the touchscreen in pixels (a good size to draw in). |
| `Shown` / `Hidden` | The picture is shown fullscreen now / not any more. Pause on `Hidden` (sound, video, the game) and go on when `Shown` comes. |
| `Down`, `Move { id, x, y }` | A finger; `x`, `y` from 0 to 1 across the picture, top left is 0, 0. |
| `Up { id }` | The finger lifted. |
| `Cancel { id }` | Touchveil took the finger back (its panel gesture, the view closed): forget it, it did not end as a release. |
| `ButtonDown { id }` | A finger came down on button `id` (a plain one). |
| `ButtonUp { id }` | It lifted on the button: pressed. |
| `ButtonCancel { id }` | It slid off, or Touchveil took it back: not pressed. |
| `ButtonToggle { id, on }` | A tap switched toggle button `id` on or off (already shown so). |

## Examples

- `examples/paint.rs`: `cargo run -p touchveil-sdk --example paint -- --ask`
- `examples/cpp/paint.cpp`: build as its first lines say.
- `examples/cpp/gl_paint.cpp`: the same with OpenGL ES into GPU buffers (also needs
  `-lEGL -lGLESv2`).
- `bindings/csharp/Paint`: `LD_LIBRARY_PATH=$PWD/target/sdk dotnet run --project
  crates/sdk/bindings/csharp/Paint -- --ask`
- `bindings/java/examples/Paint.java`: build and run as its first lines say.

All draw a moving gradient with a dot under every finger and print every event; all
but the OpenGL one have two buttons, "Color" (the dots' color) and the toggle "Dim".

## How it works

The picture goes to Touchveil as a PipeWire video stream (RGBA) with a few extra
properties, and the touches come back over a Unix socket in `$XDG_RUNTIME_DIR`. Both are
described in Touchveil's [DEV.md](../../DEV.md), "Touch apps" and "SDK"; a program can
also speak them directly.

Version 3 of the touch protocol (buttons) needs Touchveil with buttons over touch apps;
an older Touchveil shows the picture without them.
