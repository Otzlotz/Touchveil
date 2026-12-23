// Smallest touch app in Java: a moving gradient with a dot under every finger, and two
// buttons that Touchveil draws over it: "Color" changes the dots' color, the toggle
// "Dim" darkens the gradient. Prints every event, one per line. Needs Java 22 or later.
//
//   cargo build -p touchveil-sdk --profile sdk
//   javac -d /tmp/tv crates/sdk/bindings/java/src/touchveil/*.java crates/sdk/bindings/java/examples/Paint.java
//   java --enable-native-access=ALL-UNNAMED -Djava.library.path=target/sdk -cp /tmp/tv Paint --ask
//   (arguments: [--ask] [--title NAME] [--seconds N])

import java.util.Map;
import java.util.TreeMap;

import touchveil.Event;
import touchveil.Surface;
import touchveil.TouchveilException;

public final class Paint {
    static final int W = 640;
    static final int H = 360;
    // Button ids.
    static final int COLOR = 1;
    static final int DIM = 2;
    // Colors of the dots ("Color" goes to the next).
    static final int[][] DOTS = {{255, 255, 255}, {255, 220, 80}, {90, 240, 255}};

    public static void main(String[] args) throws InterruptedException {
        boolean ask = false;
        String title = "Paint Java";
        double seconds = -1;
        for (int i = 0; i < args.length; i++) {
            if (args[i].equals("--ask")) {
                ask = true;
            } else if (args[i].equals("--title") && i + 1 < args.length) {
                title = args[++i];
            } else if (args[i].equals("--seconds") && i + 1 < args.length) {
                seconds = Double.parseDouble(args[++i]);
            } else {
                System.err.println("usage: Paint [--ask] [--title NAME] [--seconds N]");
                System.exit(2);
            }
        }
        Surface surface;
        try {
            surface = Surface.open(title, W, H, ask);
        } catch (TouchveilException e) {
            System.err.println("paint: " + e.getMessage());
            System.exit(1);
            return;
        }
        try (surface) {
            // Top right corner of the picture: x, y, width, height from 0 to 1.
            surface.setButton(COLOR, "Color", 0.82f, 0.04f, 0.15f, 0.14f);
            surface.setButton(DIM, "Dim", 0.82f, 0.22f, 0.15f, 0.14f, true, false);
            System.out.println("open " + title);
            System.out.flush();
            int dot = 0;
            boolean dim = false;
            Map<Integer, float[]> fingers = new TreeMap<>();
            byte[] pixels = new byte[W * H * 4];
            long start = System.nanoTime();
            while (true) {
                for (var ev = surface.pollEvent(); ev.isPresent(); ev = surface.pollEvent()) {
                    Event e = ev.get();
                    System.out.println(e);
                    // The touch protocol Touchveil speaks (3: buttons too).
                    if (e.kind() == Event.Kind.HELLO) {
                        System.out.println("protocol " + surface.protocolVersion());
                    }
                    System.out.flush();
                    switch (e.kind()) {
                        case DOWN, MOVE -> fingers.put(e.id(), new float[] {e.x(), e.y()});
                        case UP, CANCEL -> fingers.remove(e.id());
                        case BUTTON_UP -> {
                            if (e.id() == COLOR) {
                                dot = (dot + 1) % DOTS.length;
                            }
                        }
                        case BUTTON_TOGGLE -> {
                            if (e.id() == DIM) {
                                dim = e.on();
                            }
                        }
                        default -> {}
                    }
                }
                float t = (System.nanoTime() - start) / 1e9f;
                if (seconds >= 0 && t > seconds) {
                    break;
                }
                draw(pixels, t, fingers, DOTS[dot], dim);
                surface.submitRgba(pixels, 0);
                Thread.sleep(33);
            }
        }
    }

    // A gradient that drifts with time (dimmed: a third as bright), dots of color `dot`
    // under the fingers.
    static void draw(byte[] px, float t, Map<Integer, float[]> fingers, int[] dot, boolean dim) {
        final float r2 = 24f * 24f;
        final float k = dim ? 1f / 3f : 1f;
        for (int y = 0; y < H; y++) {
            for (int x = 0; x < W; x++) {
                float fx = (float) x / W;
                float fy = (float) y / H;
                int r = (int) ((60 + 120 * fx) * k);
                int g = (int) ((40 + 100 * fy) * k);
                int b = (int) ((120 + 100 * (0.5f + 0.5f * (float) Math.sin(t + fx * 6))) * k);
                for (float[] p : fingers.values()) {
                    float dx = x - p[0] * W;
                    float dy = y - p[1] * H;
                    if (dx * dx + dy * dy < r2) {
                        r = dot[0];
                        g = dot[1];
                        b = dot[2];
                    }
                }
                int o = (y * W + x) * 4;
                px[o] = (byte) r;
                px[o + 1] = (byte) g;
                px[o + 2] = (byte) b;
                px[o + 3] = (byte) 255;
            }
        }
    }
}
