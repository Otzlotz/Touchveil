/*
 * Touchveil SDK: show a picture on Touchveil's touchscreen and get its touches.
 *
 * A surface is a "touch app": Touchveil lists it under "Touch apps", and shown
 * fullscreen every finger on it comes back as an event (multitouch, no zoom, no
 * delay). With TV_ASK it asks to be shown right away (Touchveil shows a box).
 *
 *     tv_surface *s = tv_open("My map", 640, 360, TV_ASK);
 *     if (!s) { fprintf(stderr, "%s\n", tv_last_error()); return 1; }
 *     for (;;) {
 *         tv_event ev;
 *         while (tv_poll_event(s, &ev) > 0)
 *             if (ev.kind == TV_EVENT_DOWN) printf("touched at %f %f\n", ev.x, ev.y);
 *         draw(pixels);                    // 640 x 360 RGBA
 *         tv_submit_rgba(s, pixels, 640 * 4);
 *     }
 *     tv_close(s);
 *
 * A program that draws with the GPU opens the surface with TV_GPU and renders into
 * the surface's buffers (RGBA DMA-BUFs) instead of sending pixels:
 *
 *     tv_buffer b;
 *     if (tv_acquire_buffer(s, &b) > 0) {
 *         GLuint fbo = framebuffer_for(&b);   // import once per b.id (EGL dma-buf)
 *         draw(fbo);
 *         glFinish();
 *         tv_submit_buffer(s, b.id);
 *     }
 *
 * Buttons over the picture (version 3): Touchveil draws them in its own look,
 * fingers on them do not reach the picture, presses come back as events:
 *
 *     tv_set_button(s, 1, "Jump", 0.8f, 0.75f, 0.18f, 0.2f, 0);   // x, y, w, h: 0..1
 *     tv_set_button(s, 2, "Map", 0.8f, 0.05f, 0.18f, 0.2f, TV_BUTTON_TOGGLE);
 *     ...
 *     if (ev.kind == TV_EVENT_BUTTON_UP && ev.id == 1) jump();
 *     if (ev.kind == TV_EVENT_BUTTON_TOGGLE && ev.id == 2) show_map(ev.x != 0);
 *
 * Link with -ltouchveil (libtouchveil.so or libtouchveil.a, built by
 * `cargo build -p touchveil-sdk --profile sdk`; the static one also needs
 * -lpipewire-0.3 -lpthread -ldl -lm). Needs a running PipeWire. Functions may be called
 * from any thread, but one surface from one thread at a time.
 *
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */
#ifndef TOUCHVEIL_H
#define TOUCHVEIL_H

#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

/* Version of this interface (tv_version()). Functions are only ever added. */
#define TV_VERSION 4

/* tv_open flags */
#define TV_ASK 1u /* ask to be shown (Touchveil shows a box) */
#define TV_GPU 2u /* frames come in GPU buffers (tv_acquire_buffer); since version 2 */

/* tv_set_button flags (version 3) */
#define TV_BUTTON_TOGGLE 1u /* a toggle: a tap switches it (TV_EVENT_BUTTON_TOGGLE) */
#define TV_BUTTON_ON 2u     /* a toggle that is switched on */

typedef struct tv_surface tv_surface;

typedef enum tv_event_kind {
    TV_EVENT_NONE = 0,   /* no event (tv_poll_event returned 0) */
    TV_EVENT_HELLO = 1,  /* width x height: the picture's size on the touchscreen */
    TV_EVENT_SHOWN = 2,  /* shown fullscreen now */
    TV_EVENT_HIDDEN = 3, /* not any more */
    TV_EVENT_DOWN = 4,   /* finger id came down at x, y (0..1 across the picture) */
    TV_EVENT_MOVE = 5,   /* finger id moved to x, y */
    TV_EVENT_UP = 6,     /* finger id lifted */
    TV_EVENT_CANCEL = 7, /* finger id taken back by Touchveil: forget it, no release */
    /* Version 3: buttons (tv_set_button); id is the button's id. */
    TV_EVENT_BUTTON_DOWN = 8,   /* a finger came down on the button */
    TV_EVENT_BUTTON_UP = 9,     /* it lifted on the button: pressed */
    TV_EVENT_BUTTON_CANCEL = 10, /* it slid off or was taken back: no press */
    TV_EVENT_BUTTON_TOGGLE = 11 /* a toggle was switched: x is 1 (on) or 0 (off) */
} tv_event_kind;

typedef struct tv_event {
    int kind; /* tv_event_kind */
    uint32_t id;
    float x;
    float y;
    uint32_t width;
    uint32_t height;
} tv_event;

/* A GPU buffer of a TV_GPU surface: width x height pixels, DRM format `fourcc`
 * (DRM_FORMAT_ABGR8888: bytes R, G, B, A, OpenGL's GL_RGBA8), one plane at `offset`, rows
 * `stride` bytes apart, row 0 at the top. The layout is `modifier`: linear (0) where the
 * GPU can render into that, else the driver's own (NVIDIA), so always pass it on when
 * importing. A surface has the
 * same few buffers for its whole life: import each `id` once and keep it. `fd` belongs
 * to the surface: do not close it (dup it to keep it longer than the surface). */
typedef struct tv_buffer {
    uint32_t id;
    int fd;
    uint32_t width;
    uint32_t height;
    uint32_t stride;
    uint32_t offset;
    uint32_t fourcc;
    uint64_t modifier;
} tv_buffer;

/* Makes a surface of width x height pixels (1 to 8192). NULL on failure, e.g. when
 * PipeWire is not running, or for TV_GPU without a GPU: see tv_last_error(). */
tv_surface *tv_open(const char *title, uint32_t width, uint32_t height, uint32_t flags);

/* Sends a frame (not on TV_GPU surfaces): width x height RGBA pixels, rows `stride` bytes apart (>= width * 4).
 * Only the newest frame counts. 0 on success, -1 on failure. */
int tv_submit_rgba(tv_surface *surface, const uint8_t *pixels, uint32_t stride);

/* TV_GPU surfaces (version 2): the buffer to render the next frame into, into *out.
 * 1 if there is one, 0 if all are busy (skip this frame), -1 on failure (e.g. not a
 * TV_GPU surface). Until it is submitted, the same buffer comes again. */
int tv_acquire_buffer(tv_surface *surface, tv_buffer *out);

/* Sends the frame rendered into buffer `id`. The GPU must be done with it (glFinish or
 * a fence). 0 on success, -1 on failure. */
int tv_submit_buffer(tv_surface *surface, uint32_t id);

/* The next event into *out: 1 if there was one, 0 if not (kind TV_EVENT_NONE), -1 on
 * failure. Does not wait. */
int tv_poll_event(tv_surface *surface, tv_event *out);

/* As tv_poll_event, waiting up to timeout_ms (< 0: until there is an event). */
int tv_wait_event(tv_surface *surface, tv_event *out, int32_t timeout_ms);

/* 1 while the picture is shown fullscreen, else 0. */
int tv_is_shown(tv_surface *surface);

/* Version 4. 1 while Touchveil is connected to the surface (it connects when it shows
 * the picture), else 0. For a connection test: see the SDK's touchveil-check. */
int tv_is_connected(tv_surface *surface);

/* Version 4. The touch protocol version Touchveil speaks on the current connection
 * (2: touches, 3: also buttons), 0 while not connected or before its hello. */
uint32_t tv_protocol_version(tv_surface *surface);

/* Version 3. Puts button `id` (1 or more, your choice) over the picture at x, y, w, h
 * (0..1 across the picture; it must lie on it), or changes it if it is there. flags:
 * TV_BUTTON_TOGGLE, TV_BUTTON_ON. At most 64 buttons. They may be set at any time:
 * Touchveil gets them whenever it shows the picture. 0 on success, -1 on failure. */
int tv_set_button(tv_surface *surface, uint32_t id, const char *label, float x, float y,
                  float w, float h, uint32_t flags);

/* Version 3. Switches toggle button `id` on (1) or off (0). 0 on success, -1 if there
 * is no such button. */
int tv_set_button_on(tv_surface *surface, uint32_t id, int on);

/* Version 3. Takes button `id` away. 0 on success, -1 if there is no such button. */
int tv_remove_button(tv_surface *surface, uint32_t id);

/* Closes the surface (its picture disappears from Touchveil). NULL is ignored. */
void tv_close(tv_surface *surface);

/* What went wrong last on this thread; valid until the next call on this thread. */
const char *tv_last_error(void);

/* TV_VERSION of the library actually loaded. */
uint32_t tv_version(void);

#ifdef __cplusplus
}
#endif

#endif /* TOUCHVEIL_H */
