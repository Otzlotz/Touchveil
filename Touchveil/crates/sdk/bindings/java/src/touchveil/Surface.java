// Java binding of libtouchveil: show a picture on Touchveil's touchscreen and get its
// touches. A thin layer over the C interface (include/touchveil.h) through the Foreign
// Function & Memory API (Java 22 or later, no other dependency).
//
// SPDX-License-Identifier: MIT OR Apache-2.0

package touchveil;

import java.lang.foreign.Arena;
import java.lang.foreign.FunctionDescriptor;
import java.lang.foreign.Linker;
import java.lang.foreign.MemoryLayout;
import java.lang.foreign.MemorySegment;
import java.lang.foreign.StructLayout;
import java.lang.foreign.SymbolLookup;
import java.lang.foreign.ValueLayout;
import java.lang.invoke.MethodHandle;
import java.nio.file.Path;
import java.util.Optional;

import static java.lang.foreign.ValueLayout.ADDRESS;
import static java.lang.foreign.ValueLayout.JAVA_FLOAT;
import static java.lang.foreign.ValueLayout.JAVA_INT;
import static java.lang.foreign.ValueLayout.JAVA_LONG;

/**
 * A picture on Touchveil's touchscreen and its touches: a "touch app". Touchveil lists it
 * under "Touch apps"; shown fullscreen, every finger on it comes back as an {@link Event}.
 * Close it to make the picture disappear. Use one surface from one thread at a time.
 *
 * <p>Loads {@code libtouchveil.so} from {@code java.library.path}, or from the path in
 * the system property {@code touchveil.library}. Run with
 * {@code --enable-native-access=ALL-UNNAMED} (or the module's name) to avoid the
 * warning about native access.
 */
public final class Surface implements AutoCloseable {
    private MemorySegment handle;
    private final int width;
    private final int height;
    /** Holds the event and buffer structs the library writes into. */
    private final Arena arena = Arena.ofShared();
    private final MemorySegment event;
    private final MemorySegment buffer;
    /** Frame memory for {@link #submitRgba(byte[], int)}, made once. */
    private MemorySegment frame;

    private Surface(MemorySegment handle, int width, int height) {
        this.handle = handle;
        this.width = width;
        this.height = height;
        this.event = arena.allocate(Native.EVENT);
        this.buffer = arena.allocate(Native.BUFFER);
    }

    /**
     * Makes a surface of width × height pixels (1 to 8192). With {@code ask} it asks to be
     * shown right away (Touchveil shows a box); with {@code gpu} frames come in GPU
     * buffers ({@link #acquireBuffer()}).
     *
     * @throws TouchveilException when PipeWire is not running, or for a GPU surface
     *     without a GPU
     */
    public static Surface open(String title, int width, int height, boolean ask, boolean gpu) {
        int flags = (ask ? Native.TV_ASK : 0) | (gpu ? Native.TV_GPU : 0);
        try (Arena a = Arena.ofConfined()) {
            MemorySegment h =
                    (MemorySegment) Native.OPEN.invokeExact(a.allocateFrom(title), width, height, flags);
            if (h.equals(MemorySegment.NULL)) {
                throw Native.error();
            }
            return new Surface(h, width, height);
        } catch (TouchveilException e) {
            throw e;
        } catch (Throwable t) {
            throw new TouchveilException(t.toString());
        }
    }

    /** {@link #open(String, int, int, boolean, boolean)} for a surface that sends RGBA. */
    public static Surface open(String title, int width, int height, boolean ask) {
        return open(title, width, height, ask, false);
    }

    public int width() {
        return width;
    }

    public int height() {
        return height;
    }

    private MemorySegment handle() {
        if (handle == null) {
            throw new IllegalStateException("surface is closed");
        }
        return handle;
    }

    /**
     * Sends a frame: width × height RGBA pixels, rows {@code stride} bytes apart (0:
     * width * 4). Only the newest frame counts. Not on GPU surfaces.
     */
    public void submitRgba(byte[] pixels, int stride) {
        if (stride == 0) {
            stride = width * 4;
        }
        long need = (long) stride * (height - 1) + width * 4L;
        if (stride < width * 4 || pixels.length < need) {
            throw new IllegalArgumentException("pixels too short for the surface's size and stride");
        }
        if (frame == null || frame.byteSize() < pixels.length) {
            frame = arena.allocate(pixels.length);
        }
        MemorySegment.copy(pixels, 0, frame, ValueLayout.JAVA_BYTE, 0, pixels.length);
        int s = stride;
        check(call(() -> (int) Native.SUBMIT_RGBA.invokeExact(handle(), frame, s)));
    }

    /** The next event, if there is one (does not wait). */
    public Optional<Event> pollEvent() {
        int r = call(() -> (int) Native.POLL_EVENT.invokeExact(handle(), event));
        return eventOf(r);
    }

    /** The next event, waiting at most {@code timeoutMs} (negative: until there is one). */
    public Optional<Event> waitEvent(int timeoutMs) {
        int r = call(() -> (int) Native.WAIT_EVENT.invokeExact(handle(), event, timeoutMs));
        return eventOf(r);
    }

    private Optional<Event> eventOf(int r) {
        check(r);
        if (r == 0) {
            return Optional.empty();
        }
        return Optional.of(new Event(
                Event.Kind.of(event.get(JAVA_INT, 0)),
                event.get(JAVA_INT, 4),
                event.get(JAVA_FLOAT, 8),
                event.get(JAVA_FLOAT, 12),
                event.get(JAVA_INT, 16),
                event.get(JAVA_INT, 20)));
    }

    /** The picture is shown fullscreen on the touchscreen now. */
    public boolean isShown() {
        return call(() -> (int) Native.IS_SHOWN.invokeExact(handle())) != 0;
    }

    /**
     * Touchveil is connected to the surface now. It connects when it shows the picture,
     * so this is false while the picture waits in its list or in the box. Needs library
     * version 4.
     */
    public boolean isConnected() {
        MethodHandle f = Native.needs(Native.IS_CONNECTED, "the connection state", 4);
        return call(() -> (int) f.invokeExact(handle())) != 0;
    }

    /**
     * The touch protocol version Touchveil speaks on the current connection (2: touches,
     * 3: also buttons), 0 while not connected or before its hello. Needs library version 4.
     */
    public int protocolVersion() {
        MethodHandle f = Native.needs(Native.PROTOCOL_VERSION, "the connection state", 4);
        return call(() -> (int) f.invokeExact(handle()));
    }

    /**
     * GPU surface: the buffer to render the next frame into, empty while all are busy
     * (skip this frame). Until it is submitted, the same buffer comes again.
     */
    public Optional<GpuBuffer> acquireBuffer() {
        int r = call(() -> (int) Native.ACQUIRE_BUFFER.invokeExact(handle(), buffer));
        check(r);
        if (r == 0) {
            return Optional.empty();
        }
        return Optional.of(new GpuBuffer(
                buffer.get(JAVA_INT, 0),
                buffer.get(JAVA_INT, 4),
                buffer.get(JAVA_INT, 8),
                buffer.get(JAVA_INT, 12),
                buffer.get(JAVA_INT, 16),
                buffer.get(JAVA_INT, 20),
                buffer.get(JAVA_INT, 24),
                buffer.get(JAVA_LONG, 32)));
    }

    /** GPU surface: sends the frame rendered into buffer {@code id}. The GPU must be done with it. */
    public void submitBuffer(int id) {
        check(call(() -> (int) Native.SUBMIT_BUFFER.invokeExact(handle(), id)));
    }

    /**
     * Puts button {@code id} (1 or more, your choice) over the picture, or changes it: x,
     * y, width, height from 0 to 1 across the picture (it must lie on it). Touchveil draws
     * it; presses come back as BUTTON_DOWN / BUTTON_UP / BUTTON_CANCEL, or BUTTON_TOGGLE
     * for a {@code toggle}. At most 64 buttons. Needs library version 3.
     */
    public void setButton(int id, String label, float x, float y, float width, float height,
            boolean toggle, boolean on) {
        MethodHandle f = Native.needs(Native.SET_BUTTON, "buttons", 3);
        int flags = (toggle ? Native.TV_BUTTON_TOGGLE : 0) | (on ? Native.TV_BUTTON_ON : 0);
        try (Arena a = Arena.ofConfined()) {
            MemorySegment text = a.allocateFrom(label);
            check(call(() -> (int) f.invokeExact(handle(), id, text, x, y, width, height, flags)));
        }
    }

    /** A plain button: see {@link #setButton(int, String, float, float, float, float, boolean, boolean)}. */
    public void setButton(int id, String label, float x, float y, float width, float height) {
        setButton(id, label, x, y, width, height, false, false);
    }

    /** Switches toggle button {@code id} on or off. */
    public void setButtonOn(int id, boolean on) {
        MethodHandle f = Native.needs(Native.SET_BUTTON_ON, "buttons", 3);
        int v = on ? 1 : 0;
        check(call(() -> (int) f.invokeExact(handle(), id, v)));
    }

    /** Takes button {@code id} away. */
    public void removeButton(int id) {
        MethodHandle f = Native.needs(Native.REMOVE_BUTTON, "buttons", 3);
        check(call(() -> (int) f.invokeExact(handle(), id)));
    }

    /** Version of the C interface of the loaded library (2 or later has GPU surfaces, 3 buttons, 4 the connection state). */
    public static int libraryVersion() {
        return call(() -> (int) Native.VERSION.invokeExact());
    }

    /** Closes the surface: its picture disappears from Touchveil. */
    @Override
    public void close() {
        if (handle == null) {
            return;
        }
        MemorySegment h = handle;
        handle = null;
        try {
            Native.CLOSE.invokeExact(h);
        } catch (Throwable t) {
            throw new TouchveilException(t.toString());
        } finally {
            arena.close();
        }
    }

    private static void check(int r) {
        if (r < 0) {
            throw Native.error();
        }
    }

    @FunctionalInterface
    private interface IntCall {
        int run() throws Throwable;
    }

    private static int call(IntCall c) {
        try {
            return c.run();
        } catch (RuntimeException e) {
            throw e;
        } catch (Throwable t) {
            throw new TouchveilException(t.toString());
        }
    }

    /** The library's functions. */
    private static final class Native {
        static final int TV_ASK = 1;
        static final int TV_GPU = 2;
        static final int TV_BUTTON_TOGGLE = 1;
        static final int TV_BUTTON_ON = 2;

        /** tv_event: int kind; uint32 id; float x, y; uint32 width, height. */
        static final StructLayout EVENT = MemoryLayout.structLayout(
                JAVA_INT, JAVA_INT, JAVA_FLOAT, JAVA_FLOAT, JAVA_INT, JAVA_INT);
        /** tv_buffer: uint32 id; int fd; uint32 width, height, stride, offset, fourcc; uint64 modifier. */
        static final StructLayout BUFFER = MemoryLayout.structLayout(
                JAVA_INT, JAVA_INT, JAVA_INT, JAVA_INT, JAVA_INT, JAVA_INT, JAVA_INT,
                MemoryLayout.paddingLayout(4), JAVA_LONG);

        static final MethodHandle OPEN;
        static final MethodHandle SUBMIT_RGBA;
        static final MethodHandle POLL_EVENT;
        static final MethodHandle WAIT_EVENT;
        static final MethodHandle IS_SHOWN;
        static final MethodHandle ACQUIRE_BUFFER;
        static final MethodHandle SUBMIT_BUFFER;
        static final MethodHandle CLOSE;
        static final MethodHandle LAST_ERROR;
        static final MethodHandle VERSION;
        /** Version 3; null with an older library. */
        static final MethodHandle SET_BUTTON;
        static final MethodHandle SET_BUTTON_ON;
        static final MethodHandle REMOVE_BUTTON;
        /** Version 4; null with an older library. */
        static final MethodHandle IS_CONNECTED;
        static final MethodHandle PROTOCOL_VERSION;

        static {
            String path = System.getProperty("touchveil.library");
            SymbolLookup lib;
            if (path != null) {
                lib = SymbolLookup.libraryLookup(Path.of(path), Arena.global());
            } else {
                System.loadLibrary("touchveil");
                lib = SymbolLookup.loaderLookup();
            }
            Linker linker = Linker.nativeLinker();
            OPEN = fn(linker, lib, "tv_open",
                    FunctionDescriptor.of(ADDRESS, ADDRESS, JAVA_INT, JAVA_INT, JAVA_INT));
            SUBMIT_RGBA = fn(linker, lib, "tv_submit_rgba",
                    FunctionDescriptor.of(JAVA_INT, ADDRESS, ADDRESS, JAVA_INT));
            POLL_EVENT = fn(linker, lib, "tv_poll_event", FunctionDescriptor.of(JAVA_INT, ADDRESS, ADDRESS));
            WAIT_EVENT = fn(linker, lib, "tv_wait_event",
                    FunctionDescriptor.of(JAVA_INT, ADDRESS, ADDRESS, JAVA_INT));
            IS_SHOWN = fn(linker, lib, "tv_is_shown", FunctionDescriptor.of(JAVA_INT, ADDRESS));
            ACQUIRE_BUFFER = fn(linker, lib, "tv_acquire_buffer",
                    FunctionDescriptor.of(JAVA_INT, ADDRESS, ADDRESS));
            SUBMIT_BUFFER = fn(linker, lib, "tv_submit_buffer", FunctionDescriptor.of(JAVA_INT, ADDRESS, JAVA_INT));
            CLOSE = fn(linker, lib, "tv_close", FunctionDescriptor.ofVoid(ADDRESS));
            LAST_ERROR = fn(linker, lib, "tv_last_error", FunctionDescriptor.of(ADDRESS));
            VERSION = fn(linker, lib, "tv_version", FunctionDescriptor.of(JAVA_INT));
            SET_BUTTON = optional(linker, lib, "tv_set_button", FunctionDescriptor.of(JAVA_INT,
                    ADDRESS, JAVA_INT, ADDRESS, JAVA_FLOAT, JAVA_FLOAT, JAVA_FLOAT, JAVA_FLOAT, JAVA_INT));
            SET_BUTTON_ON = optional(linker, lib, "tv_set_button_on",
                    FunctionDescriptor.of(JAVA_INT, ADDRESS, JAVA_INT, JAVA_INT));
            REMOVE_BUTTON = optional(linker, lib, "tv_remove_button",
                    FunctionDescriptor.of(JAVA_INT, ADDRESS, JAVA_INT));
            IS_CONNECTED = optional(linker, lib, "tv_is_connected", FunctionDescriptor.of(JAVA_INT, ADDRESS));
            PROTOCOL_VERSION = optional(linker, lib, "tv_protocol_version", FunctionDescriptor.of(JAVA_INT, ADDRESS));
        }

        /** A function an older library may not have (null then). */
        private static MethodHandle optional(Linker linker, SymbolLookup lib, String name, FunctionDescriptor d) {
            return lib.find(name).map(symbol -> linker.downcallHandle(symbol, d)).orElse(null);
        }

        static MethodHandle needs(MethodHandle f, String what, int version) {
            if (f == null) {
                throw new TouchveilException(
                        "libtouchveil is too old for " + what + " (needs version " + version + ")");
            }
            return f;
        }

        private static MethodHandle fn(Linker linker, SymbolLookup lib, String name, FunctionDescriptor d) {
            MemorySegment symbol = lib.find(name)
                    .orElseThrow(() -> new UnsatisfiedLinkError("libtouchveil: " + name + " missing (old library?)"));
            return linker.downcallHandle(symbol, d);
        }

        static TouchveilException error() {
            try {
                MemorySegment p = (MemorySegment) LAST_ERROR.invokeExact();
                return new TouchveilException(p.reinterpret(Long.MAX_VALUE).getString(0));
            } catch (Throwable t) {
                return new TouchveilException(t.toString());
            }
        }
    }
}
