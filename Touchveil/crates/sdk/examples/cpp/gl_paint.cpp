// A touch app that draws with OpenGL ES straight into the surface's GPU buffers: the
// same moving gradient with a dot under every finger as paint.cpp, rendered by the GPU,
// no pixels over the CPU. Prints every event, one per line.
//
// A game does the same with its own GL context: import each tv_buffer once as an
// EGLImage (EGL_EXT_image_dma_buf_import), make it the color attachment of a
// framebuffer, render the second view there, glFinish, tv_submit_buffer. Here the
// context is a headless one (EGL_MESA_platform_surfaceless), as the example has no
// window.
//
//   cargo build -p touchveil-sdk --profile sdk
//   c++ -std=c++17 -O2 -I crates/sdk/include crates/sdk/examples/cpp/gl_paint.cpp
//       -L target/sdk -ltouchveil -lEGL -lGLESv2 -Wl,-rpath,"$PWD/target/sdk"
//       -o gl_paint
//   (one line)
//   ./gl_paint [--ask] [--title NAME] [--seconds N]

#include <touchveil.h>

#include <EGL/egl.h>
#include <EGL/eglext.h>
#include <GLES2/gl2.h>
#include <GLES2/gl2ext.h>

#include <chrono>
#include <cstdio>
#include <cstdlib>
#include <cstring>
#include <map>
#include <string>
#include <thread>
#include <utility>

namespace {

constexpr uint32_t W = 640;
constexpr uint32_t H = 360;
constexpr int MAX_FINGERS = 10;

// Row 0 of a tv_buffer is the top of the picture, and a framebuffer's row 0 is
// gl_FragCoord.y = 0.5, so y here already goes from the top down.
const char *VERTEX = R"(
attribute vec2 pos;
void main() { gl_Position = vec4(pos, 0.0, 1.0); }
)";
const char *FRAGMENT = R"(
precision mediump float;
uniform vec2 size;
uniform float t;
uniform vec2 fingers[10];
uniform int count;
void main() {
    vec2 p = gl_FragCoord.xy / size;
    vec3 c = vec3(60.0 + 120.0 * p.x, 40.0 + 100.0 * p.y,
                  120.0 + 100.0 * (0.5 + 0.5 * sin(t + p.x * 6.0))) / 255.0;
    for (int i = 0; i < 10; ++i) {
        if (i < count && distance(gl_FragCoord.xy, fingers[i] * size) < 24.0) c = vec3(1.0);
    }
    gl_FragColor = vec4(c, 1.0);
}
)";

[[noreturn]] void die(const char *what) {
    std::fprintf(stderr, "gl_paint: %s\n", what);
    std::exit(1);
}

GLuint shader(GLenum kind, const char *src) {
    GLuint s = glCreateShader(kind);
    glShaderSource(s, 1, &src, nullptr);
    glCompileShader(s);
    GLint ok = 0;
    glGetShaderiv(s, GL_COMPILE_STATUS, &ok);
    if (!ok) {
        char log[512];
        glGetShaderInfoLog(s, sizeof log, nullptr, log);
        die(log);
    }
    return s;
}

struct Gl {
    EGLDisplay display;
    PFNEGLCREATEIMAGEKHRPROC create_image;
    PFNGLEGLIMAGETARGETTEXTURE2DOESPROC image_target;
    GLuint program;
};

// A headless GL ES 2 context.
Gl init_gl() {
    Gl gl{};
    auto get_display =
        reinterpret_cast<PFNEGLGETPLATFORMDISPLAYEXTPROC>(eglGetProcAddress("eglGetPlatformDisplayEXT"));
    if (!get_display) die("no eglGetPlatformDisplayEXT");
    gl.display = get_display(EGL_PLATFORM_SURFACELESS_MESA, EGL_DEFAULT_DISPLAY, nullptr);
    if (gl.display == EGL_NO_DISPLAY || !eglInitialize(gl.display, nullptr, nullptr))
        die("no EGL display");
    if (!std::strstr(eglQueryString(gl.display, EGL_EXTENSIONS), "EGL_EXT_image_dma_buf_import"))
        die("EGL cannot import DMA-BUFs");
    eglBindAPI(EGL_OPENGL_ES_API);
    const EGLint attrs[] = {EGL_CONTEXT_CLIENT_VERSION, 2, EGL_NONE};
    EGLContext ctx = eglCreateContext(gl.display, EGL_NO_CONFIG_KHR, EGL_NO_CONTEXT, attrs);
    if (ctx == EGL_NO_CONTEXT || !eglMakeCurrent(gl.display, EGL_NO_SURFACE, EGL_NO_SURFACE, ctx))
        die("no GL context");
    gl.create_image = reinterpret_cast<PFNEGLCREATEIMAGEKHRPROC>(eglGetProcAddress("eglCreateImageKHR"));
    gl.image_target =
        reinterpret_cast<PFNGLEGLIMAGETARGETTEXTURE2DOESPROC>(eglGetProcAddress("glEGLImageTargetTexture2DOES"));
    if (!gl.create_image || !gl.image_target) die("no EGLImage functions");

    gl.program = glCreateProgram();
    glAttachShader(gl.program, shader(GL_VERTEX_SHADER, VERTEX));
    glAttachShader(gl.program, shader(GL_FRAGMENT_SHADER, FRAGMENT));
    glBindAttribLocation(gl.program, 0, "pos");
    glLinkProgram(gl.program);
    glUseProgram(gl.program);
    static const float quad[] = {-1, -1, 1, -1, -1, 1, 1, 1};
    GLuint vbo;
    glGenBuffers(1, &vbo);
    glBindBuffer(GL_ARRAY_BUFFER, vbo);
    glBufferData(GL_ARRAY_BUFFER, sizeof quad, quad, GL_STATIC_DRAW);
    glVertexAttribPointer(0, 2, GL_FLOAT, GL_FALSE, 0, nullptr);
    glEnableVertexAttribArray(0);
    return gl;
}

// A framebuffer that renders into a tv_buffer.
GLuint framebuffer_for(const Gl &gl, const tv_buffer &b) {
    const EGLint attrs[] = {
        EGL_WIDTH, EGLint(b.width),
        EGL_HEIGHT, EGLint(b.height),
        EGL_LINUX_DRM_FOURCC_EXT, EGLint(b.fourcc),
        EGL_DMA_BUF_PLANE0_FD_EXT, b.fd,
        EGL_DMA_BUF_PLANE0_OFFSET_EXT, EGLint(b.offset),
        EGL_DMA_BUF_PLANE0_PITCH_EXT, EGLint(b.stride),
        EGL_DMA_BUF_PLANE0_MODIFIER_LO_EXT, EGLint(b.modifier & 0xffffffff),
        EGL_DMA_BUF_PLANE0_MODIFIER_HI_EXT, EGLint(b.modifier >> 32),
        EGL_NONE,
    };
    EGLImageKHR image = gl.create_image(gl.display, EGL_NO_CONTEXT, EGL_LINUX_DMA_BUF_EXT, nullptr, attrs);
    if (image == EGL_NO_IMAGE_KHR) die("cannot import the GPU buffer");
    GLuint tex, fbo;
    glGenTextures(1, &tex);
    glBindTexture(GL_TEXTURE_2D, tex);
    gl.image_target(GL_TEXTURE_2D, image);
    glGenFramebuffers(1, &fbo);
    glBindFramebuffer(GL_FRAMEBUFFER, fbo);
    glFramebufferTexture2D(GL_FRAMEBUFFER, GL_COLOR_ATTACHMENT0, GL_TEXTURE_2D, tex, 0);
    if (glCheckFramebufferStatus(GL_FRAMEBUFFER) != GL_FRAMEBUFFER_COMPLETE)
        die("cannot render into the GPU buffer");
    return fbo;
}

}  // namespace

int main(int argc, char **argv) {
    bool ask = false;
    std::string title = "Paint GL";
    double seconds = -1;
    for (int i = 1; i < argc; ++i) {
        if (!std::strcmp(argv[i], "--ask")) {
            ask = true;
        } else if (!std::strcmp(argv[i], "--title") && i + 1 < argc) {
            title = argv[++i];
        } else if (!std::strcmp(argv[i], "--seconds") && i + 1 < argc) {
            seconds = std::atof(argv[++i]);
        } else {
            std::fprintf(stderr, "usage: gl_paint [--ask] [--title NAME] [--seconds N]\n");
            return 2;
        }
    }
    const Gl gl = init_gl();
    tv_surface *s = tv_open(title.c_str(), W, H, TV_GPU | (ask ? TV_ASK : 0));
    if (!s) die(tv_last_error());
    std::printf("open %s\n", title.c_str());
    std::fflush(stdout);

    const GLint u_size = glGetUniformLocation(gl.program, "size");
    const GLint u_t = glGetUniformLocation(gl.program, "t");
    const GLint u_fingers = glGetUniformLocation(gl.program, "fingers");
    const GLint u_count = glGetUniformLocation(gl.program, "count");
    glUniform2f(u_size, float(W), float(H));

    std::map<uint32_t, GLuint> framebuffers;  // by tv_buffer id
    std::map<uint32_t, std::pair<float, float>> fingers;
    const auto start = std::chrono::steady_clock::now();
    for (;;) {
        tv_event ev;
        while (tv_poll_event(s, &ev) > 0) {
            switch (ev.kind) {
            case TV_EVENT_HELLO: std::printf("hello %u %u\n", ev.width, ev.height); break;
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
            }
            std::fflush(stdout);
        }
        const float t = std::chrono::duration<float>(std::chrono::steady_clock::now() - start).count();
        if (seconds >= 0 && t > seconds) break;

        tv_buffer b;
        const int got = tv_acquire_buffer(s, &b);
        if (got < 0) die(tv_last_error());
        if (got > 0) {
            auto fb = framebuffers.find(b.id);
            if (fb == framebuffers.end()) fb = framebuffers.emplace(b.id, framebuffer_for(gl, b)).first;
            glBindFramebuffer(GL_FRAMEBUFFER, fb->second);
            glViewport(0, 0, GLsizei(W), GLsizei(H));
            float pos[2 * MAX_FINGERS] = {};
            int n = 0;
            for (const auto &[id, p] : fingers) {
                if (n == MAX_FINGERS) break;
                pos[2 * n] = p.first;
                pos[2 * n + 1] = p.second;
                ++n;
            }
            glUniform1f(u_t, t);
            glUniform2fv(u_fingers, MAX_FINGERS, pos);
            glUniform1i(u_count, n);
            glDrawArrays(GL_TRIANGLE_STRIP, 0, 4);
            glFinish();  // Touchveil may read the buffer right after the submit
            if (tv_submit_buffer(s, b.id) != 0) die(tv_last_error());
        }
        std::this_thread::sleep_for(std::chrono::milliseconds(33));
    }
    tv_close(s);
    return 0;
}
