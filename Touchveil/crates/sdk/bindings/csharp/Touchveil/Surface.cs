// C# binding of libtouchveil: show a picture on Touchveil's touchscreen and get its
// touches. A thin layer over the C interface (include/touchveil.h).
//
// SPDX-License-Identifier: MIT OR Apache-2.0

using System;
using System.Runtime.InteropServices;

namespace Touchveil;

/// <summary>What an <see cref="Event"/> is.</summary>
public enum EventKind
{
    /// <summary>No event.</summary>
    None = 0,
    /// <summary>Width × Height: the picture's size on the touchscreen in pixels.</summary>
    Hello = 1,
    /// <summary>The picture is shown fullscreen now.</summary>
    Shown = 2,
    /// <summary>It is not any more.</summary>
    Hidden = 3,
    /// <summary>Finger Id came down at X, Y (0 to 1 across the picture, top left is 0, 0).</summary>
    Down = 4,
    /// <summary>Finger Id moved to X, Y.</summary>
    Move = 5,
    /// <summary>Finger Id lifted.</summary>
    Up = 6,
    /// <summary>Touchveil took finger Id back (its panel gesture): forget it, no release.</summary>
    Cancel = 7,
    /// <summary>A finger came down on button Id (library version 3).</summary>
    ButtonDown = 8,
    /// <summary>It lifted on button Id: the button was pressed.</summary>
    ButtonUp = 9,
    /// <summary>It slid off button Id or was taken back: no press.</summary>
    ButtonCancel = 10,
    /// <summary>Toggle button Id was switched: <see cref="Event.On"/> says how.</summary>
    ButtonToggle = 11,
}

/// <summary>What happens on the touchscreen (the C interface's tv_event).</summary>
[StructLayout(LayoutKind.Sequential)]
public readonly struct Event
{
    /// <summary>What this event is.</summary>
    public readonly EventKind Kind;
    /// <summary>The finger (Down, Move, Up, Cancel) or the button (Button*).</summary>
    public readonly uint Id;
    /// <summary>0 to 1 across the picture (Down, Move).</summary>
    public readonly float X;
    /// <summary>0 to 1 down the picture (Down, Move).</summary>
    public readonly float Y;
    /// <summary>The picture's width on the touchscreen (Hello).</summary>
    public readonly uint Width;
    /// <summary>The picture's height on the touchscreen (Hello).</summary>
    public readonly uint Height;

    /// <summary>ButtonToggle: the toggle is on now.</summary>
    public bool On => X != 0;

    /// <inheritdoc/>
    public override string ToString() => Kind switch
    {
        EventKind.Hello => $"hello {Width} {Height}",
        EventKind.ButtonDown => $"button {Id} down",
        EventKind.ButtonUp => $"button {Id} up",
        EventKind.ButtonCancel => $"button {Id} cancel",
        EventKind.ButtonToggle => $"button {Id} toggle {(On ? 1 : 0)}",
        EventKind.Down or EventKind.Move =>
            FormattableString.Invariant($"{Kind.ToString().ToLowerInvariant()} {Id} {X:0.000} {Y:0.000}"),
        EventKind.Up or EventKind.Cancel => $"{Kind.ToString().ToLowerInvariant()} {Id}",
        _ => Kind.ToString().ToLowerInvariant(),
    };
}

/// <summary>
/// A GPU buffer of a GPU surface to render the next frame into: Width × Height pixels,
/// DRM format Fourcc (DRM_FORMAT_ABGR8888: bytes R, G, B, A), one plane at Offset with
/// rows Stride bytes apart, row 0 at the top. The layout is Modifier: linear (0) where the
/// GPU can render into that, else the driver's own (NVIDIA), so always pass it on when
/// importing. Import each Id once and keep it; Fd belongs to the surface (do not close it).
/// </summary>
[StructLayout(LayoutKind.Sequential)]
public readonly struct GpuBuffer
{
    /// <summary>Which of the surface's buffers this is.</summary>
    public readonly uint Id;
    /// <summary>The DMA-BUF file descriptor.</summary>
    public readonly int Fd;
    /// <summary>Width in pixels.</summary>
    public readonly uint Width;
    /// <summary>Height in pixels.</summary>
    public readonly uint Height;
    /// <summary>Bytes from one row to the next.</summary>
    public readonly uint Stride;
    /// <summary>Where the picture starts in the buffer.</summary>
    public readonly uint Offset;
    /// <summary>DRM format.</summary>
    public readonly uint Fourcc;
    /// <summary>DRM format modifier (0: linear).</summary>
    public readonly ulong Modifier;
}

/// <summary>A call into libtouchveil failed; the message says why.</summary>
public sealed class TouchveilException : Exception
{
    /// <summary>Makes one with the library's message.</summary>
    public TouchveilException(string message) : base(message) { }
}

/// <summary>
/// A picture on Touchveil's touchscreen and its touches: a "touch app". Touchveil lists
/// it under "Touch apps"; shown fullscreen, every finger on it comes back as an
/// <see cref="Event"/>. Dispose it to close it. Use one surface from one thread at a time.
/// </summary>
public sealed class Surface : IDisposable
{
    private IntPtr _handle;

    /// <summary>Width of the frames in pixels.</summary>
    public uint Width { get; }

    /// <summary>Height of the frames in pixels.</summary>
    public uint Height { get; }

    private Surface(IntPtr handle, uint width, uint height)
    {
        _handle = handle;
        Width = width;
        Height = height;
    }

    /// <summary>
    /// Makes a surface of width × height pixels (1 to 8192). With <paramref name="ask"/>
    /// it asks to be shown right away (Touchveil shows a box); with <paramref name="gpu"/>
    /// frames come in GPU buffers (<see cref="AcquireBuffer"/>). Throws when PipeWire is
    /// not running, or for a GPU surface without a GPU.
    /// </summary>
    public static Surface Open(string title, uint width, uint height, bool ask = false, bool gpu = false)
    {
        uint flags = (ask ? Native.TV_ASK : 0) | (gpu ? Native.TV_GPU : 0);
        IntPtr h = Native.tv_open(title, width, height, flags);
        if (h == IntPtr.Zero) throw Native.Error();
        return new Surface(h, width, height);
    }

    private IntPtr Handle => _handle != IntPtr.Zero ? _handle : throw new ObjectDisposedException(nameof(Surface));

    /// <summary>
    /// Sends a frame: Width × Height RGBA pixels, rows <paramref name="stride"/> bytes
    /// apart (0: Width * 4). Only the newest frame counts. Not on GPU surfaces.
    /// </summary>
    public unsafe void SubmitRgba(ReadOnlySpan<byte> pixels, uint stride = 0)
    {
        if (stride == 0) stride = Width * 4;
        if (stride < Width * 4 || (ulong)pixels.Length < (ulong)stride * (Height - 1) + Width * 4)
            throw new ArgumentException("pixels too short for the surface's size and stride");
        fixed (byte* p = pixels)
        {
            if (Native.tv_submit_rgba(Handle, p, stride) != 0) throw Native.Error();
        }
    }

    /// <summary>The next event, if there is one (does not wait).</summary>
    public bool PollEvent(out Event ev)
    {
        int r = Native.tv_poll_event(Handle, out ev);
        if (r < 0) throw Native.Error();
        return r > 0;
    }

    /// <summary>The next event, waiting at most <paramref name="timeoutMs"/> (negative: until there is one).</summary>
    public bool WaitEvent(out Event ev, int timeoutMs = -1)
    {
        int r = Native.tv_wait_event(Handle, out ev, timeoutMs);
        if (r < 0) throw Native.Error();
        return r > 0;
    }

    /// <summary>The picture is shown fullscreen on the touchscreen now.</summary>
    public bool IsShown => Native.tv_is_shown(Handle) != 0;

    /// <summary>
    /// Touchveil is connected to the surface now. It connects when it shows the picture,
    /// so this is false while the picture waits in its list or in the box. Needs library
    /// version 4.
    /// </summary>
    public bool IsConnected => Native.tv_is_connected(Handle) != 0;

    /// <summary>
    /// The touch protocol version Touchveil speaks on the current connection (2: touches,
    /// 3: also buttons), 0 while not connected or before its hello. Needs library version 4.
    /// </summary>
    public uint ProtocolVersion => Native.tv_protocol_version(Handle);

    /// <summary>
    /// GPU surface: the buffer to render the next frame into, null while all are busy
    /// (skip this frame). Until it is submitted, the same buffer comes again.
    /// </summary>
    public GpuBuffer? AcquireBuffer()
    {
        int r = Native.tv_acquire_buffer(Handle, out GpuBuffer b);
        if (r < 0) throw Native.Error();
        return r > 0 ? b : null;
    }

    /// <summary>GPU surface: sends the frame rendered into buffer <paramref name="id"/>. The GPU must be done with it.</summary>
    public void SubmitBuffer(uint id)
    {
        if (Native.tv_submit_buffer(Handle, id) != 0) throw Native.Error();
    }

    /// <summary>
    /// Puts button <paramref name="id"/> (1 or more, your choice) over the picture, or
    /// changes it: x, y, width, height from 0 to 1 across the picture (it must lie on it).
    /// Touchveil draws it; presses come back as ButtonDown / ButtonUp / ButtonCancel, or
    /// ButtonToggle for a <paramref name="toggle"/>. At most 64 buttons. Needs library
    /// version 3.
    /// </summary>
    public void SetButton(uint id, string label, float x, float y, float width, float height,
        bool toggle = false, bool on = false)
    {
        uint flags = (toggle ? Native.TV_BUTTON_TOGGLE : 0) | (on ? Native.TV_BUTTON_ON : 0);
        if (Native.tv_set_button(Handle, id, label, x, y, width, height, flags) != 0) throw Native.Error();
    }

    /// <summary>Switches toggle button <paramref name="id"/> on or off.</summary>
    public void SetButtonOn(uint id, bool on)
    {
        if (Native.tv_set_button_on(Handle, id, on ? 1 : 0) != 0) throw Native.Error();
    }

    /// <summary>Takes button <paramref name="id"/> away.</summary>
    public void RemoveButton(uint id)
    {
        if (Native.tv_remove_button(Handle, id) != 0) throw Native.Error();
    }

    /// <summary>Version of the C interface of the loaded library (2 or later has GPU surfaces, 3 buttons, 4 the connection state).</summary>
    public static uint LibraryVersion => Native.tv_version();

    /// <summary>Closes the surface: its picture disappears from Touchveil.</summary>
    public void Dispose()
    {
        IntPtr h = _handle;
        _handle = IntPtr.Zero;
        if (h != IntPtr.Zero) Native.tv_close(h);
        GC.SuppressFinalize(this);
    }

    /// <summary>Closes a surface that was not disposed.</summary>
    ~Surface()
    {
        if (_handle != IntPtr.Zero) Native.tv_close(_handle);
    }

    private static unsafe class Native
    {
        private const string Lib = "touchveil";
        public const uint TV_ASK = 1;
        public const uint TV_GPU = 2;
        public const uint TV_BUTTON_TOGGLE = 1;
        public const uint TV_BUTTON_ON = 2;

        [DllImport(Lib)]
        public static extern IntPtr tv_open([MarshalAs(UnmanagedType.LPUTF8Str)] string title, uint width, uint height, uint flags);

        [DllImport(Lib)]
        public static extern int tv_submit_rgba(IntPtr surface, byte* pixels, uint stride);

        [DllImport(Lib)]
        public static extern int tv_poll_event(IntPtr surface, out Event ev);

        [DllImport(Lib)]
        public static extern int tv_wait_event(IntPtr surface, out Event ev, int timeoutMs);

        [DllImport(Lib)]
        public static extern int tv_is_shown(IntPtr surface);

        [DllImport(Lib)]
        public static extern int tv_acquire_buffer(IntPtr surface, out GpuBuffer buffer);

        [DllImport(Lib)]
        public static extern int tv_submit_buffer(IntPtr surface, uint id);

        [DllImport(Lib)]
        public static extern int tv_set_button(IntPtr surface, uint id,
            [MarshalAs(UnmanagedType.LPUTF8Str)] string label, float x, float y, float w, float h, uint flags);

        [DllImport(Lib)]
        public static extern int tv_set_button_on(IntPtr surface, uint id, int on);

        [DllImport(Lib)]
        public static extern int tv_remove_button(IntPtr surface, uint id);

        [DllImport(Lib)]
        public static extern int tv_is_connected(IntPtr surface);

        [DllImport(Lib)]
        public static extern uint tv_protocol_version(IntPtr surface);

        [DllImport(Lib)]
        public static extern void tv_close(IntPtr surface);

        [DllImport(Lib)]
        public static extern IntPtr tv_last_error();

        [DllImport(Lib)]
        public static extern uint tv_version();

        public static TouchveilException Error() =>
            new(Marshal.PtrToStringUTF8(tv_last_error()) ?? "unknown error");
    }
}
