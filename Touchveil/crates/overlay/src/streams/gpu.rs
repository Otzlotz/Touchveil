//! DMA-BUF frames of streams (`[streams] dmabuf = true`, experimental).
//!
//! Some senders only offer GPU buffers (DMA-BUF), often with a tiling modifier that the
//! CPU cannot read. The streams thread keeps its own headless OpenGL ES context for them:
//! EGL on the GBM device of the first DRM render node (libgbm and libEGL are loaded at
//! runtime, like the mirror's GPU path in `dmabuf.rs`; without GBM, Mesa's surfaceless
//! platform). Each frame's planes are imported with EGL_EXT_image_dma_buf_import, drawn
//! through an external texture (the driver detiles and converts YUV) into a small RGBA
//! framebuffer of the wanted size, and read back. The result is the same RGBA frame the
//! CPU path makes, so the rest of the overlay does not care where it came from.
//!
//! The formats and modifiers offered to senders are the ones EGL says it can import.
//! Anything that fails here makes the stream fall back to shared memory.

use super::convert::{fit, Pix};
use crate::dmabuf::{Gbm, MOD_INVALID};
use crate::mirror::Frame;
use layer_shika::slint::{Rgba8Pixel, SharedPixelBuffer};
use std::collections::HashMap;
use std::ffi::{c_char, c_void, CStr};
use std::os::fd::RawFd;

/// One plane of a DMA-BUF frame, as PipeWire hands it over.
#[derive(Clone, Copy, Debug)]
pub struct DmaPlane {
    pub fd: RawFd,
    pub offset: u32,
    pub stride: u32,
}

const fn fourcc(s: &[u8; 4]) -> u32 {
    s[0] as u32 | (s[1] as u32) << 8 | (s[2] as u32) << 16 | (s[3] as u32) << 24
}

/// DRM fourcc of a PipeWire format. PipeWire names bytes in memory order, DRM names a
/// little-endian word, so the letters are reversed for the packed RGB formats.
pub fn drm_fourcc(pix: Pix) -> Option<u32> {
    Some(match pix {
        Pix::Bgra => fourcc(b"AR24"),
        Pix::Bgrx => fourcc(b"XR24"),
        Pix::Rgba => fourcc(b"AB24"),
        Pix::Rgbx => fourcc(b"XB24"),
        Pix::Argb => fourcc(b"BA24"),
        Pix::Xrgb => fourcc(b"BX24"),
        Pix::Abgr => fourcc(b"RA24"),
        Pix::Xbgr => fourcc(b"RX24"),
        Pix::Nv12 => fourcc(b"NV12"),
        Pix::Nv21 => fourcc(b"NV21"),
        Pix::I420 => fourcc(b"YU12"),
        Pix::Yv12 => fourcc(b"YV12"),
        Pix::Yuy2 => fourcc(b"YUYV"),
        Pix::Yvyu => fourcc(b"YVYU"),
        Pix::Uyvy => fourcc(b"UYVY"),
        // 24-bit RGB and gray are rarely importable; those senders use shared memory.
        Pix::Rgb | Pix::Bgr | Pix::Gray8 | Pix::Mjpg => return None,
    })
}

/// Formats with a DRM fourcc above.
const RAW_FORMATS_KNOWN: [Pix; 15] = [
    Pix::Bgra,
    Pix::Bgrx,
    Pix::Rgba,
    Pix::Rgbx,
    Pix::Argb,
    Pix::Xrgb,
    Pix::Abgr,
    Pix::Xbgr,
    Pix::Nv12,
    Pix::Nv21,
    Pix::I420,
    Pix::Yv12,
    Pix::Yuy2,
    Pix::Yvyu,
    Pix::Uyvy,
];

fn is_yuv(pix: Pix) -> bool {
    matches!(
        pix,
        Pix::Nv12 | Pix::Nv21 | Pix::I420 | Pix::Yv12 | Pix::Yuy2 | Pix::Yvyu | Pix::Uyvy
    )
}

/// Declares a table of C functions and how to load it by name.
macro_rules! fns {
    ($name:ident { $($f:ident: fn($($a:ty),*) $(-> $r:ty)?;)* }) => {
        #[allow(non_snake_case)]
        struct $name {
            $($f: unsafe extern "C" fn($($a),*) $(-> $r)?,)*
        }

        impl $name {
            unsafe fn load(get: &dyn Fn(&CStr) -> *mut c_void) -> Result<Self, String> {
                Ok(Self {
                    $($f: {
                        let name = concat!(stringify!($f), "\0");
                        let p = get(CStr::from_bytes_with_nul(name.as_bytes()).unwrap());
                        if p.is_null() {
                            return Err(format!("{} missing", stringify!($f)));
                        }
                        std::mem::transmute::<*mut c_void, unsafe extern "C" fn($($a),*) $(-> $r)?>(p)
                    },)*
                })
            }
        }
    };
}

type Ptr = *mut c_void;

fns!(Egl {
    eglGetError: fn() -> i32;
    eglInitialize: fn(Ptr, *mut i32, *mut i32) -> u32;
    eglTerminate: fn(Ptr) -> u32;
    eglQueryString: fn(Ptr, i32) -> *const c_char;
    eglBindAPI: fn(u32) -> u32;
    eglChooseConfig: fn(Ptr, *const i32, *mut Ptr, i32, *mut i32) -> u32;
    eglCreateContext: fn(Ptr, Ptr, Ptr, *const i32) -> Ptr;
    eglDestroyContext: fn(Ptr, Ptr) -> u32;
    eglMakeCurrent: fn(Ptr, Ptr, Ptr, Ptr) -> u32;
});

fns!(EglExt {
    eglGetPlatformDisplayEXT: fn(u32, Ptr, *const i32) -> Ptr;
    eglCreateImageKHR: fn(Ptr, Ptr, u32, Ptr, *const i32) -> Ptr;
    eglDestroyImageKHR: fn(Ptr, Ptr) -> u32;
    glEGLImageTargetTexture2DOES: fn(u32, Ptr);
});

fns!(DmaQuery {
    eglQueryDmaBufFormatsEXT: fn(Ptr, i32, *mut i32, *mut i32) -> u32;
    eglQueryDmaBufModifiersEXT: fn(Ptr, i32, i32, *mut u64, *mut u32, *mut i32) -> u32;
});

fns!(Gl {
    glGetError: fn() -> u32;
    glCreateShader: fn(u32) -> u32;
    glShaderSource: fn(u32, i32, *const *const c_char, *const i32);
    glCompileShader: fn(u32);
    glGetShaderiv: fn(u32, u32, *mut i32);
    glGetShaderInfoLog: fn(u32, i32, *mut i32, *mut c_char);
    glDeleteShader: fn(u32);
    glCreateProgram: fn() -> u32;
    glAttachShader: fn(u32, u32);
    glBindAttribLocation: fn(u32, u32, *const c_char);
    glLinkProgram: fn(u32);
    glGetProgramiv: fn(u32, u32, *mut i32);
    glDeleteProgram: fn(u32);
    glUseProgram: fn(u32);
    glGetUniformLocation: fn(u32, *const c_char) -> i32;
    glUniform1i: fn(i32, i32);
    glActiveTexture: fn(u32);
    glGenTextures: fn(i32, *mut u32);
    glDeleteTextures: fn(i32, *const u32);
    glBindTexture: fn(u32, u32);
    glTexParameteri: fn(u32, u32, i32);
    glTexImage2D: fn(u32, i32, i32, i32, i32, i32, u32, u32, *const c_void);
    glGenFramebuffers: fn(i32, *mut u32);
    glDeleteFramebuffers: fn(i32, *const u32);
    glBindFramebuffer: fn(u32, u32);
    glFramebufferTexture2D: fn(u32, u32, u32, u32, i32);
    glCheckFramebufferStatus: fn(u32) -> u32;
    glViewport: fn(i32, i32, i32, i32);
    glVertexAttribPointer: fn(u32, i32, u32, u8, i32, *const c_void);
    glEnableVertexAttribArray: fn(u32);
    glDrawArrays: fn(u32, i32, i32);
    glPixelStorei: fn(u32, i32);
    glReadPixels: fn(i32, i32, i32, i32, u32, u32, *mut c_void);
});

// EGL
const EGL_NONE: i32 = 0x3038;
const EGL_EXTENSIONS: i32 = 0x3055;
const EGL_OPENGL_ES_API: u32 = 0x30A0;
const EGL_RENDERABLE_TYPE: i32 = 0x3040;
const EGL_OPENGL_ES2_BIT: i32 = 0x0004;
const EGL_SURFACE_TYPE: i32 = 0x3033;
const EGL_CONTEXT_CLIENT_VERSION: i32 = 0x3098;
const EGL_PLATFORM_GBM_KHR: u32 = 0x31D7;
const EGL_PLATFORM_SURFACELESS_MESA: u32 = 0x31DD;
const EGL_LINUX_DMA_BUF_EXT: u32 = 0x3270;
const EGL_WIDTH: i32 = 0x3057;
const EGL_HEIGHT: i32 = 0x3056;
const EGL_LINUX_DRM_FOURCC_EXT: i32 = 0x3271;
/// FD, offset, pitch of planes 0 to 2.
const EGL_PLANE: [[i32; 3]; 3] = [
    [0x3272, 0x3273, 0x3274],
    [0x3275, 0x3276, 0x3277],
    [0x3278, 0x3279, 0x327A],
];
/// Modifier low and high halves of planes 0 to 2.
const EGL_PLANE_MODIFIER: [[i32; 2]; 3] = [[0x3443, 0x3444], [0x3445, 0x3446], [0x3447, 0x3448]];
const EGL_YUV_COLOR_SPACE_HINT_EXT: i32 = 0x327B;
const EGL_SAMPLE_RANGE_HINT_EXT: i32 = 0x327C;
const EGL_ITU_REC601_EXT: i32 = 0x327F;
const EGL_YUV_NARROW_RANGE_EXT: i32 = 0x3283;
#[cfg(test)]
const EGL_GL_TEXTURE_2D_KHR: u32 = 0x30B1;

// GL ES 2
const GL_TEXTURE_2D: u32 = 0x0DE1;
const GL_TEXTURE_EXTERNAL_OES: u32 = 0x8D65;
const GL_TEXTURE0: u32 = 0x84C0;
const GL_TEXTURE_MIN_FILTER: u32 = 0x2801;
const GL_TEXTURE_MAG_FILTER: u32 = 0x2800;
const GL_TEXTURE_WRAP_S: u32 = 0x2802;
const GL_TEXTURE_WRAP_T: u32 = 0x2803;
const GL_LINEAR: i32 = 0x2601;
const GL_CLAMP_TO_EDGE: i32 = 0x812F;
const GL_RGBA: u32 = 0x1908;
const GL_UNSIGNED_BYTE: u32 = 0x1401;
const GL_FLOAT: u32 = 0x1406;
const GL_FRAMEBUFFER: u32 = 0x8D40;
const GL_COLOR_ATTACHMENT0: u32 = 0x8CE0;
const GL_FRAMEBUFFER_COMPLETE: u32 = 0x8CD5;
const GL_TRIANGLE_STRIP: u32 = 0x0005;
const GL_PACK_ALIGNMENT: u32 = 0x0D05;
const GL_VERTEX_SHADER: u32 = 0x8B31;
const GL_FRAGMENT_SHADER: u32 = 0x8B30;
const GL_COMPILE_STATUS: u32 = 0x8B81;
const GL_LINK_STATUS: u32 = 0x8B82;

const VERTEX: &CStr = c"attribute vec2 pos;
varying vec2 uv;
void main() {
    // Framebuffer row 0 (read back first) shows the picture's first row.
    uv = pos * 0.5 + 0.5;
    gl_Position = vec4(pos, 0.0, 1.0);
}
";

const FRAGMENT: &CStr = c"#extension GL_OES_EGL_image_external : require
precision mediump float;
uniform samplerExternalOES tex;
varying vec2 uv;
void main() {
    gl_FragColor = texture2D(tex, uv);
}
";

const QUAD: [f32; 8] = [-1.0, -1.0, 1.0, -1.0, -1.0, 1.0, 1.0, 1.0];

unsafe fn dlopen(name: &CStr) -> Ptr {
    libc::dlopen(name.as_ptr(), libc::RTLD_NOW | libc::RTLD_LOCAL)
}

/// A headless GL ES context on the streams thread that turns DMA-BUF frames into RGBA.
pub struct Gpu {
    egl: Egl,
    ext: EglExt,
    gl: Gl,
    display: Ptr,
    context: Ptr,
    program: u32,
    /// External texture the imported frame is bound to.
    source: u32,
    /// Framebuffer and its color texture, resized on demand.
    fbo: u32,
    target: u32,
    target_size: (u32, u32),
    /// Modifiers EGL can import, by DRM fourcc.
    formats: HashMap<u32, Vec<u64>>,
    /// Which display platform was used (for the log).
    platform: &'static str,
    /// Keeps the GBM device alive while EGL uses it.
    _gbm: Option<Gbm>,
}

impl Gpu {
    /// Opens a display and a context; the context stays current on this thread.
    pub fn open() -> Result<Self, String> {
        unsafe {
            let lib = dlopen(c"libEGL.so.1");
            if lib.is_null() {
                return Err("libEGL.so.1 not found".into());
            }
            let gles = dlopen(c"libGLESv2.so.2");
            let get_proc = libc::dlsym(lib, c"eglGetProcAddress".as_ptr());
            if get_proc.is_null() {
                return Err("eglGetProcAddress missing".into());
            }
            let get_proc: unsafe extern "C" fn(*const c_char) -> Ptr =
                std::mem::transmute(get_proc);
            let egl_sym = |n: &CStr| {
                let p = libc::dlsym(lib, n.as_ptr());
                if p.is_null() {
                    get_proc(n.as_ptr())
                } else {
                    p
                }
            };
            let egl = Egl::load(&egl_sym)?;
            let ext = EglExt::load(&|n: &CStr| get_proc(n.as_ptr()))?;
            // Core GL functions from libGLESv2 where it is there (not every
            // eglGetProcAddress returns them), else from EGL.
            let gl = Gl::load(&|n: &CStr| {
                let p = if gles.is_null() {
                    std::ptr::null_mut()
                } else {
                    libc::dlsym(gles, n.as_ptr())
                };
                if p.is_null() {
                    get_proc(n.as_ptr())
                } else {
                    p
                }
            })?;

            // GBM on the first render node (the streams have no main device to prefer),
            // else Mesa without a device.
            let mut gbm = None;
            let mut display = std::ptr::null_mut();
            let mut platform = "gbm";
            if let Ok(g) = Gbm::open(None) {
                display = (ext.eglGetPlatformDisplayEXT)(
                    EGL_PLATFORM_GBM_KHR,
                    g.raw_device(),
                    std::ptr::null(),
                );
                gbm = Some(g);
            }
            if display.is_null() {
                platform = "surfaceless";
                display = (ext.eglGetPlatformDisplayEXT)(
                    EGL_PLATFORM_SURFACELESS_MESA,
                    std::ptr::null_mut(),
                    std::ptr::null(),
                );
            }
            if display.is_null() {
                return Err("no EGL display (GBM or surfaceless)".into());
            }
            let (mut major, mut minor) = (0, 0);
            if (egl.eglInitialize)(display, &mut major, &mut minor) == 0 {
                return Err(format!("eglInitialize failed ({:#x})", (egl.eglGetError)()));
            }
            let fail = |msg: String| {
                (egl.eglTerminate)(display);
                Err(msg)
            };
            let exts = (egl.eglQueryString)(display, EGL_EXTENSIONS);
            let exts = if exts.is_null() {
                String::new()
            } else {
                CStr::from_ptr(exts).to_string_lossy().into_owned()
            };
            let has = |e: &str| exts.split_whitespace().any(|x| x == e);
            for need in [
                "EGL_EXT_image_dma_buf_import",
                "EGL_KHR_surfaceless_context",
            ] {
                if !has(need) {
                    return fail(format!("{need} missing"));
                }
            }
            if (egl.eglBindAPI)(EGL_OPENGL_ES_API) == 0 {
                return fail("eglBindAPI(GLES) failed".into());
            }
            let mut config = std::ptr::null_mut();
            if !has("EGL_KHR_no_config_context") {
                let attrs = [
                    EGL_RENDERABLE_TYPE,
                    EGL_OPENGL_ES2_BIT,
                    EGL_SURFACE_TYPE,
                    0,
                    EGL_NONE,
                ];
                let mut n = 0;
                if (egl.eglChooseConfig)(display, attrs.as_ptr(), &mut config, 1, &mut n) == 0
                    || n < 1
                {
                    return fail("no EGL config for GLES 2".into());
                }
            }
            let attrs = [EGL_CONTEXT_CLIENT_VERSION, 2, EGL_NONE];
            let context =
                (egl.eglCreateContext)(display, config, std::ptr::null_mut(), attrs.as_ptr());
            if context.is_null() {
                return fail(format!(
                    "eglCreateContext failed ({:#x})",
                    (egl.eglGetError)()
                ));
            }
            if (egl.eglMakeCurrent)(display, std::ptr::null_mut(), std::ptr::null_mut(), context)
                == 0
            {
                (egl.eglDestroyContext)(display, context);
                return fail("eglMakeCurrent failed".into());
            }
            let formats = if has("EGL_EXT_image_dma_buf_import_modifiers") {
                DmaQuery::load(&|n: &CStr| get_proc(n.as_ptr()))
                    .map(|q| query_formats(&q, display))
                    .unwrap_or_default()
            } else {
                HashMap::new()
            };
            let mut gpu = Gpu {
                egl,
                ext,
                gl,
                display,
                context,
                program: 0,
                source: 0,
                fbo: 0,
                target: 0,
                target_size: (0, 0),
                formats,
                platform,
                _gbm: gbm,
            };
            gpu.setup()?;
            Ok(gpu)
        }
    }

    /// Shader, external texture and framebuffer.
    unsafe fn setup(&mut self) -> Result<(), String> {
        let gl = &self.gl;
        let shader = |kind, src: &CStr| -> Result<u32, String> {
            let s = (gl.glCreateShader)(kind);
            let p = src.as_ptr();
            (gl.glShaderSource)(s, 1, &p, std::ptr::null());
            (gl.glCompileShader)(s);
            let mut ok = 0;
            (gl.glGetShaderiv)(s, GL_COMPILE_STATUS, &mut ok);
            if ok == 0 {
                let mut log = [0 as c_char; 512];
                let mut len = 0;
                (gl.glGetShaderInfoLog)(s, log.len() as i32, &mut len, log.as_mut_ptr());
                (gl.glDeleteShader)(s);
                let log = CStr::from_ptr(log.as_ptr()).to_string_lossy().into_owned();
                return Err(format!("shader: {}", log.trim()));
            }
            Ok(s)
        };
        let vs = shader(GL_VERTEX_SHADER, VERTEX)?;
        let fs = shader(GL_FRAGMENT_SHADER, FRAGMENT)?;
        let program = (gl.glCreateProgram)();
        (gl.glAttachShader)(program, vs);
        (gl.glAttachShader)(program, fs);
        (gl.glBindAttribLocation)(program, 0, c"pos".as_ptr());
        (gl.glLinkProgram)(program);
        (gl.glDeleteShader)(vs);
        (gl.glDeleteShader)(fs);
        let mut ok = 0;
        (gl.glGetProgramiv)(program, GL_LINK_STATUS, &mut ok);
        if ok == 0 {
            (gl.glDeleteProgram)(program);
            return Err("linking the shader failed".into());
        }
        self.program = program;
        (gl.glUseProgram)(program);
        (gl.glUniform1i)((gl.glGetUniformLocation)(program, c"tex".as_ptr()), 0);
        (gl.glGenTextures)(1, &mut self.source);
        (gl.glActiveTexture)(GL_TEXTURE0);
        (gl.glBindTexture)(GL_TEXTURE_EXTERNAL_OES, self.source);
        for (k, v) in [
            (GL_TEXTURE_MIN_FILTER, GL_LINEAR),
            (GL_TEXTURE_MAG_FILTER, GL_LINEAR),
            (GL_TEXTURE_WRAP_S, GL_CLAMP_TO_EDGE),
            (GL_TEXTURE_WRAP_T, GL_CLAMP_TO_EDGE),
        ] {
            (gl.glTexParameteri)(GL_TEXTURE_EXTERNAL_OES, k, v);
        }
        (gl.glGenTextures)(1, &mut self.target);
        (gl.glGenFramebuffers)(1, &mut self.fbo);
        (gl.glVertexAttribPointer)(0, 2, GL_FLOAT, 0, 0, QUAD.as_ptr().cast());
        (gl.glEnableVertexAttribArray)(0);
        match (gl.glGetError)() {
            0 => Ok(()),
            e => Err(format!("GL setup failed ({e:#x})")),
        }
    }

    /// Platform and number of importable formats, for the log.
    pub fn describe(&self) -> String {
        let n = RAW_FORMATS_KNOWN
            .iter()
            .filter(|&&p| self.modifiers(p).is_some())
            .count();
        format!("{}, {n} formats", self.platform)
    }

    /// Modifiers to offer for a format; `None` if EGL cannot import it. Without the
    /// modifier query, only implicit modifiers (`DRM_FORMAT_MOD_INVALID`) are offered.
    pub fn modifiers(&self, pix: Pix) -> Option<Vec<u64>> {
        let f = drm_fourcc(pix)?;
        if self.formats.is_empty() {
            return Some(vec![MOD_INVALID]);
        }
        self.formats.get(&f).filter(|m| !m.is_empty()).cloned()
    }

    /// Imports a DMA-BUF frame and reads it back as RGBA, scaled to fit `max`.
    pub fn read(
        &mut self,
        pix: Pix,
        size: (u32, u32),
        modifier: u64,
        planes: &[DmaPlane],
        max: (u32, u32),
    ) -> Result<Frame, String> {
        let fourcc = drm_fourcc(pix).ok_or("format without a DMA-BUF import")?;
        let (w, h) = size;
        if w == 0 || h == 0 || planes.is_empty() {
            return Err("empty DMA-BUF frame".into());
        }
        let mut attrs = vec![
            EGL_WIDTH,
            w as i32,
            EGL_HEIGHT,
            h as i32,
            EGL_LINUX_DRM_FOURCC_EXT,
            fourcc as i32,
        ];
        for (i, p) in planes.iter().take(3).enumerate() {
            attrs.extend([
                EGL_PLANE[i][0],
                p.fd,
                EGL_PLANE[i][1],
                p.offset as i32,
                EGL_PLANE[i][2],
                p.stride as i32,
            ]);
            if modifier != MOD_INVALID {
                attrs.extend([
                    EGL_PLANE_MODIFIER[i][0],
                    (modifier & 0xffff_ffff) as u32 as i32,
                    EGL_PLANE_MODIFIER[i][1],
                    (modifier >> 32) as u32 as i32,
                ]);
            }
        }
        if is_yuv(pix) {
            // The same conversion as the CPU path (BT.601, limited range).
            attrs.extend([
                EGL_YUV_COLOR_SPACE_HINT_EXT,
                EGL_ITU_REC601_EXT,
                EGL_SAMPLE_RANGE_HINT_EXT,
                EGL_YUV_NARROW_RANGE_EXT,
            ]);
        }
        attrs.push(EGL_NONE);
        unsafe {
            let image = (self.ext.eglCreateImageKHR)(
                self.display,
                std::ptr::null_mut(),
                EGL_LINUX_DMA_BUF_EXT,
                std::ptr::null_mut(),
                attrs.as_ptr(),
            );
            if image.is_null() {
                return Err(format!(
                    "importing the stream's GPU buffer failed (EGL {:#x})",
                    (self.egl.eglGetError)()
                ));
            }
            let frame = self.draw(image, fit(w, h, max));
            (self.ext.eglDestroyImageKHR)(self.display, image);
            frame
        }
    }

    /// Draws an EGL image into an `out`-sized RGBA frame.
    unsafe fn draw(&mut self, image: Ptr, out: (u32, u32)) -> Result<Frame, String> {
        let gl = &self.gl;
        let (w, h) = (out.0.max(1), out.1.max(1));
        (gl.glBindFramebuffer)(GL_FRAMEBUFFER, self.fbo);
        if self.target_size != (w, h) {
            (gl.glBindTexture)(GL_TEXTURE_2D, self.target);
            (gl.glTexImage2D)(
                GL_TEXTURE_2D,
                0,
                GL_RGBA as i32,
                w as i32,
                h as i32,
                0,
                GL_RGBA,
                GL_UNSIGNED_BYTE,
                std::ptr::null(),
            );
            (gl.glFramebufferTexture2D)(
                GL_FRAMEBUFFER,
                GL_COLOR_ATTACHMENT0,
                GL_TEXTURE_2D,
                self.target,
                0,
            );
            if (gl.glCheckFramebufferStatus)(GL_FRAMEBUFFER) != GL_FRAMEBUFFER_COMPLETE {
                self.target_size = (0, 0);
                return Err("framebuffer for the stream is incomplete".into());
            }
            self.target_size = (w, h);
        }
        (gl.glActiveTexture)(GL_TEXTURE0);
        (gl.glBindTexture)(GL_TEXTURE_EXTERNAL_OES, self.source);
        (self.ext.glEGLImageTargetTexture2DOES)(GL_TEXTURE_EXTERNAL_OES, image);
        (gl.glViewport)(0, 0, w as i32, h as i32);
        (gl.glUseProgram)(self.program);
        (gl.glDrawArrays)(GL_TRIANGLE_STRIP, 0, 4);
        let mut frame = SharedPixelBuffer::<Rgba8Pixel>::new(w, h);
        (gl.glPixelStorei)(GL_PACK_ALIGNMENT, 1);
        (gl.glReadPixels)(
            0,
            0,
            w as i32,
            h as i32,
            GL_RGBA,
            GL_UNSIGNED_BYTE,
            frame.make_mut_bytes().as_mut_ptr().cast(),
        );
        match (gl.glGetError)() {
            0 => Ok(frame),
            e => Err(format!(
                "drawing the stream's GPU buffer failed (GL {e:#x})"
            )),
        }
    }
}

impl Drop for Gpu {
    fn drop(&mut self) {
        unsafe {
            let gl = &self.gl;
            (gl.glDeleteFramebuffers)(1, &self.fbo);
            (gl.glDeleteTextures)(1, &self.target);
            (gl.glDeleteTextures)(1, &self.source);
            (gl.glDeleteProgram)(self.program);
            let none = std::ptr::null_mut();
            (self.egl.eglMakeCurrent)(self.display, none, none, none);
            (self.egl.eglDestroyContext)(self.display, self.context);
            (self.egl.eglTerminate)(self.display);
        }
    }
}

/// Formats EGL can import and their modifiers.
unsafe fn query_formats(q: &DmaQuery, display: Ptr) -> HashMap<u32, Vec<u64>> {
    let mut out = HashMap::new();
    let mut n = 0;
    if (q.eglQueryDmaBufFormatsEXT)(display, 0, std::ptr::null_mut(), &mut n) == 0 || n <= 0 {
        return out;
    }
    let mut formats = vec![0i32; n as usize];
    if (q.eglQueryDmaBufFormatsEXT)(display, n, formats.as_mut_ptr(), &mut n) == 0 {
        return out;
    }
    formats.truncate(n.max(0) as usize);
    for f in formats {
        let mut m = 0;
        let ok = (q.eglQueryDmaBufModifiersEXT)(
            display,
            f,
            0,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            &mut m,
        );
        let mut mods = Vec::new();
        if ok != 0 && m > 0 {
            mods = vec![0u64; m as usize];
            let mut ext = vec![0u32; m as usize];
            if (q.eglQueryDmaBufModifiersEXT)(
                display,
                f,
                m,
                mods.as_mut_ptr(),
                ext.as_mut_ptr(),
                &mut m,
            ) == 0
            {
                mods.clear();
            }
            mods.truncate(m.max(0) as usize);
        }
        // A format without explicit modifiers still imports with an implicit one.
        if mods.is_empty() {
            mods.push(MOD_INVALID);
        }
        out.insert(f as u32, mods);
    }
    out
}

#[cfg(test)]
impl Gpu {
    /// Draws an RGBA picture through the same path as a DMA-BUF frame (the picture
    /// becomes an EGL image of a GL texture instead of an imported buffer).
    fn draw_pixels(&mut self, w: u32, h: u32, rgba: &[u8], out: (u32, u32)) -> Frame {
        unsafe {
            let gl = &self.gl;
            let mut tex = 0;
            (gl.glGenTextures)(1, &mut tex);
            (gl.glBindTexture)(GL_TEXTURE_2D, tex);
            (gl.glTexParameteri)(GL_TEXTURE_2D, GL_TEXTURE_MIN_FILTER, GL_LINEAR);
            (gl.glTexImage2D)(
                GL_TEXTURE_2D,
                0,
                GL_RGBA as i32,
                w as i32,
                h as i32,
                0,
                GL_RGBA,
                GL_UNSIGNED_BYTE,
                rgba.as_ptr().cast(),
            );
            let image = (self.ext.eglCreateImageKHR)(
                self.display,
                self.context,
                EGL_GL_TEXTURE_2D_KHR,
                tex as usize as Ptr,
                [EGL_NONE].as_ptr(),
            );
            assert!(!image.is_null(), "EGL image of a texture");
            let f = self.draw(image, out).unwrap();
            (self.ext.eglDestroyImageKHR)(self.display, image);
            (self.gl.glDeleteTextures)(1, &tex);
            f
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fourccs() {
        assert_eq!(drm_fourcc(Pix::Bgrx), Some(0x3432_5258)); // DRM_FORMAT_XRGB8888
        assert_eq!(drm_fourcc(Pix::Nv12), Some(0x3231_564e));
        assert_eq!(drm_fourcc(Pix::Mjpg), None);
        assert!(is_yuv(Pix::I420) && !is_yuv(Pix::Rgba));
    }

    /// Needs Mesa (llvmpipe is enough); skipped where there is no EGL.
    #[test]
    fn draws_and_reads_back() {
        let mut gpu = match Gpu::open() {
            Ok(g) => g,
            Err(e) => {
                eprintln!("skipped, no EGL: {e}");
                return;
            }
        };
        // 4x2: left half red, right half blue, the first row's left pixel green.
        let mut px = Vec::new();
        for y in 0..2 {
            for x in 0..4 {
                px.extend_from_slice(match (x, y) {
                    (0, 0) => &[0, 255, 0, 255],
                    (0..=1, _) => &[255, 0, 0, 255],
                    _ => &[0, 0, 255, 255],
                });
            }
        }
        let f = gpu.draw_pixels(4, 2, &px, (4, 2));
        assert_eq!((f.width(), f.height()), (4, 2));
        // First row first, nothing mirrored.
        assert_eq!(&f.as_bytes()[0..4], &[0, 255, 0, 255]);
        assert_eq!(&f.as_bytes()[4..8], &[255, 0, 0, 255]);
        assert_eq!(&f.as_bytes()[12..16], &[0, 0, 255, 255]);
        assert_eq!(&f.as_bytes()[16..20], &[255, 0, 0, 255]);
        // Scaled down to 2x1: left red-ish, right blue.
        let f = gpu.draw_pixels(4, 2, &px, (2, 1));
        let b = f.as_bytes();
        assert!(b[0] > 100 && b[2] < 10, "left {:?}", &b[0..4]);
        assert_eq!(&b[4..8], &[0, 0, 255, 255]);
    }
}
