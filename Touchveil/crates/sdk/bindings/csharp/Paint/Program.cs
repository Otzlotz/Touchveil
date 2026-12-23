// Smallest touch app in C#: a moving gradient with a dot under every finger, and two
// buttons that Touchveil draws over it: "Color" changes the dots' color, the toggle
// "Dim" darkens the gradient. Prints every event, one per line.
//
//   cargo build -p touchveil-sdk --profile sdk
//   LD_LIBRARY_PATH=$PWD/target/sdk dotnet run --project crates/sdk/bindings/csharp/Paint -- --ask
//   (arguments: [--ask] [--title NAME] [--seconds N])

using System.Diagnostics;
using Touchveil;

const uint W = 640, H = 360;
// Button ids.
const uint Color = 1, Dim = 2;
// Colors of the dots ("Color" goes to the next).
byte[][] dots = [[255, 255, 255], [255, 220, 80], [90, 240, 255]];

bool ask = false;
string title = "Paint C#";
double seconds = -1;
for (int i = 0; i < args.Length; i++)
{
    if (args[i] == "--ask") ask = true;
    else if (args[i] == "--title" && i + 1 < args.Length) title = args[++i];
    else if (args[i] == "--seconds" && i + 1 < args.Length)
        seconds = double.Parse(args[++i], System.Globalization.CultureInfo.InvariantCulture);
    else
    {
        Console.Error.WriteLine("usage: Paint [--ask] [--title NAME] [--seconds N]");
        return 2;
    }
}

Surface surface;
try
{
    surface = Surface.Open(title, W, H, ask);
}
catch (TouchveilException e)
{
    Console.Error.WriteLine($"paint: {e.Message}");
    return 1;
}
using (surface)
{
    // Top right corner of the picture: x, y, width, height from 0 to 1.
    surface.SetButton(Color, "Color", 0.82f, 0.04f, 0.15f, 0.14f);
    surface.SetButton(Dim, "Dim", 0.82f, 0.22f, 0.15f, 0.14f, toggle: true);
    Console.WriteLine($"open {title}");
    int dot = 0;
    bool dim = false;
    var fingers = new SortedDictionary<uint, (float X, float Y)>();
    var pixels = new byte[W * H * 4];
    var clock = Stopwatch.StartNew();
    while (true)
    {
        while (surface.PollEvent(out Event ev))
        {
            Console.WriteLine(ev);
            // The touch protocol Touchveil speaks (3: buttons too).
            if (ev.Kind == EventKind.Hello) Console.WriteLine($"protocol {surface.ProtocolVersion}");
            switch (ev.Kind)
            {
                case EventKind.Down or EventKind.Move: fingers[ev.Id] = (ev.X, ev.Y); break;
                case EventKind.Up or EventKind.Cancel: fingers.Remove(ev.Id); break;
                case EventKind.ButtonUp when ev.Id == Color: dot = (dot + 1) % dots.Length; break;
                case EventKind.ButtonToggle when ev.Id == Dim: dim = ev.On; break;
            }
        }
        float t = (float)clock.Elapsed.TotalSeconds;
        if (seconds >= 0 && t > seconds) break;
        Draw(pixels, t, fingers, dots[dot], dim);
        surface.SubmitRgba(pixels);
        Thread.Sleep(33);
    }
}
return 0;

// A gradient that drifts with time (dimmed: a third as bright), dots of color `dot`
// under the fingers.
static void Draw(byte[] px, float t, SortedDictionary<uint, (float X, float Y)> fingers, byte[] dot, bool dim)
{
    const float r2 = 24f * 24f;
    float k = dim ? 1f / 3f : 1f;
    for (uint y = 0; y < H; y++)
    {
        for (uint x = 0; x < W; x++)
        {
            float fx = (float)x / W, fy = (float)y / H;
            byte r = (byte)((60 + 120 * fx) * k), g = (byte)((40 + 100 * fy) * k);
            byte b = (byte)((120 + 100 * (0.5f + 0.5f * MathF.Sin(t + fx * 6))) * k);
            foreach (var p in fingers.Values)
            {
                float dx = x - p.X * W, dy = y - p.Y * H;
                if (dx * dx + dy * dy < r2) (r, g, b) = (dot[0], dot[1], dot[2]);
            }
            long o = ((long)y * W + x) * 4;
            px[o] = r;
            px[o + 1] = g;
            px[o + 2] = b;
            px[o + 3] = 255;
        }
    }
}
