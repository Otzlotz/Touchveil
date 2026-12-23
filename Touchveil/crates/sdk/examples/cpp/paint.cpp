// Smallest touch app in C++: a moving gradient with a dot under every finger, and two
// buttons that Touchveil draws over it: "Color" changes the dots' color, the toggle
// "Dim" darkens the gradient. Prints every event, one per line.
//
//   cargo build -p touchveil-sdk --profile sdk
//   c++ -std=c++17 -O2 -I crates/sdk/include crates/sdk/examples/cpp/paint.cpp
//       -L target/sdk -ltouchveil -Wl,-rpath,"$PWD/target/sdk" -o paint
//   (one line)
//   ./paint [--ask] [--title NAME] [--seconds N]

#include <touchveil.h>

#include <chrono>
#include <cmath>
#include <cstdio>
#include <cstring>
#include <map>
#include <string>
#include <thread>
#include <utility>
#include <vector>

namespace {

constexpr uint32_t W = 640;
constexpr uint32_t H = 360;

// Button ids.
constexpr uint32_t COLOR = 1;
constexpr uint32_t DIM = 2;

// Colors of the dots ("Color" goes to the next).
constexpr uint8_t DOTS[3][3] = {{255, 255, 255}, {255, 220, 80}, {90, 240, 255}};

// A gradient that drifts with time (dimmed: a third as bright), dots of color `dot`
// under the fingers.
void draw(std::vector<uint8_t> &px, float t, const std::map<uint32_t, std::pair<float, float>> &fingers,
          const uint8_t *dot, bool dim) {
    const float k = dim ? 1.0f / 3.0f : 1.0f;
    const float r2 = 24.0f * 24.0f;
    for (uint32_t y = 0; y < H; ++y) {
        for (uint32_t x = 0; x < W; ++x) {
            const float fx = float(x) / W, fy = float(y) / H;
            uint8_t c[3] = {uint8_t((60 + 120 * fx) * k), uint8_t((40 + 100 * fy) * k),
                            uint8_t((120 + 100 * (0.5f + 0.5f * std::sin(t + fx * 6))) * k)};
            for (const auto &[id, p] : fingers) {
                const float dx = x - p.first * W, dy = y - p.second * H;
                if (dx * dx + dy * dy < r2) std::memcpy(c, dot, 3);
            }
            uint8_t *o = &px[(size_t(y) * W + x) * 4];
            o[0] = c[0];
            o[1] = c[1];
            o[2] = c[2];
            o[3] = 255;
        }
    }
}

}  // namespace

int main(int argc, char **argv) {
    bool ask = false;
    std::string title = "Paint C++";
    double seconds = -1;
    for (int i = 1; i < argc; ++i) {
        if (!std::strcmp(argv[i], "--ask")) {
            ask = true;
        } else if (!std::strcmp(argv[i], "--title") && i + 1 < argc) {
            title = argv[++i];
        } else if (!std::strcmp(argv[i], "--seconds") && i + 1 < argc) {
            seconds = std::atof(argv[++i]);
        } else {
            std::fprintf(stderr, "usage: paint [--ask] [--title NAME] [--seconds N]\n");
            return 2;
        }
    }
    tv_surface *s = tv_open(title.c_str(), W, H, ask ? TV_ASK : 0);
    if (!s) {
        std::fprintf(stderr, "paint: %s\n", tv_last_error());
        return 1;
    }
    // Top right corner of the picture: x, y, width, height from 0 to 1.
    if (tv_set_button(s, COLOR, "Color", 0.82f, 0.04f, 0.15f, 0.14f, 0) != 0 ||
        tv_set_button(s, DIM, "Dim", 0.82f, 0.22f, 0.15f, 0.14f, TV_BUTTON_TOGGLE) != 0) {
        std::fprintf(stderr, "paint: %s\n", tv_last_error());
        tv_close(s);
        return 1;
    }
    std::printf("open %s\n", title.c_str());
    std::fflush(stdout);
    size_t dot = 0;
    bool dim = false;
    std::map<uint32_t, std::pair<float, float>> fingers;
    std::vector<uint8_t> pixels(size_t(W) * H * 4);
    const auto start = std::chrono::steady_clock::now();
    for (;;) {
        tv_event ev;
        while (tv_poll_event(s, &ev) > 0) {
            switch (ev.kind) {
            case TV_EVENT_HELLO:
                std::printf("hello %u %u\n", ev.width, ev.height);
                // The touch protocol Touchveil speaks (3: buttons too).
                std::printf("protocol %u\n", tv_protocol_version(s));
                break;
            case TV_EVENT_SHOWN: std::printf("shown\n"); break;
            case TV_EVENT_HIDDEN: std::printf("hidden\n"); break;
            case TV_EVENT_DOWN:
            case TV_EVENT_MOVE:
                std::printf("%s %u %.3f %.3f\n", ev.kind == TV_EVENT_DOWN ? "down" : "move", ev.id,
                            ev.x, ev.y);
                fingers[ev.id] = {ev.x, ev.y};
                break;
            case TV_EVENT_UP:
            case TV_EVENT_CANCEL:
                std::printf("%s %u\n", ev.kind == TV_EVENT_UP ? "up" : "cancel", ev.id);
                fingers.erase(ev.id);
                break;
            case TV_EVENT_BUTTON_DOWN: std::printf("button %u down\n", ev.id); break;
            case TV_EVENT_BUTTON_UP:
                std::printf("button %u up\n", ev.id);
                if (ev.id == COLOR) dot = (dot + 1) % 3;
                break;
            case TV_EVENT_BUTTON_CANCEL: std::printf("button %u cancel\n", ev.id); break;
            case TV_EVENT_BUTTON_TOGGLE:
                std::printf("button %u toggle %d\n", ev.id, ev.x != 0 ? 1 : 0);
                if (ev.id == DIM) dim = ev.x != 0;
                break;
            }
            std::fflush(stdout);
        }
        const float t = std::chrono::duration<float>(std::chrono::steady_clock::now() - start).count();
        if (seconds >= 0 && t > seconds) break;
        draw(pixels, t, fingers, DOTS[dot], dim);
        if (tv_submit_rgba(s, pixels.data(), W * 4) != 0) {
            std::fprintf(stderr, "paint: %s\n", tv_last_error());
            tv_close(s);
            return 1;
        }
        std::this_thread::sleep_for(std::chrono::milliseconds(33));
    }
    tv_close(s);
    return 0;
}
