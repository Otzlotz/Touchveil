//! Reading the GPU surface's tiled buffers for consumers that only take shared memory.
//!
//! The CPU cannot make sense of a tiled buffer, so the PipeWire thread keeps a headless
//! OpenGL ES context of its own, on the GPU the buffers come from: each ring buffer is
//! imported once as the color attachment of a framebuffer and read with `glReadPixels`.
//! libEGL and libGLESv2 are loaded at runtime, and only when a tiled buffer has to be read.

use crate::gpu::{sym, Bo, Gbm, FOURCC_ABGR8888};
use std::ffi::{c_char, c_int, c_void, CStr};
use std::os::fd::AsRawFd;

type Ptr = *mut c_void;

const EGL_NONE: i32 = 0x3038;
const EGL_EXTENSIONS: i32 = 0x3055;
const EGL_OPENGL_ES_API: u32 = 0x30A0;
const EGL_CONTEXT_CLIENT_VERSION: i32 = 0x3098;
const EGL_PLATFORM_GBM_KHR: u32 = 0x31D7;
const EGL_LINUX_DMA_BUF_EXT: u32 = 0x3270;
const EGL_WIDTH: i32 = 0x3057;
const EGL_HEIGHT: i32 = 0x3056;
const EGL_LINUX_DRM_FOURCC_EXT: i32 = 0x3271;
const EGL_DMA_BUF_PLANE0_FD_EXT: i32 = 0x3272;
const EGL_DMA_BUF_PLANE0_OFFSET_EXT: i32 = 0x3273;
const EGL_DMA_BUF_PLANE0_PITCH_EXT: i32 = 0x3274;
const EGL_DMA_BUF_PLANE0_MODIFIER_LO_EXT: i32 = 0x3443;
const EGL_DMA_BUF_PLANE0_MODIFIER_HI_EXT: i32 = 0x3444;

const GL_TEXTURE_2D: u32 = 0x0DE1;
const GL_FRAMEBUFFER: u32 = 0x8D40;
const GL_COLOR_ATTACHMENT0: u32 = 0x8CE0;
const GL_FRAMEBUFFER_COMPLETE: u32 = 0x8CD5;
const GL_RGBA: u32 = 0x1908;
const GL_UNSIGNED_BYTE: u32 = 0x1401;

struct Egl {
    get_error: unsafe extern "C" fn() -> i32,
    terminate: unsafe extern "C" fn(Ptr) -> u32,
    destroy_context: unsafe extern "C" fn(Ptr, Ptr) -> u32,
    make_current: unsafe extern "C" fn(Ptr, Ptr, Ptr, Ptr) -> u32,
    release_thread: unsafe extern "C" fn() -> u32,
    create_image: unsafe extern "C" fn(Ptr, Ptr, u32, Ptr, *const i32) -> Ptr,
    destroy_image: unsafe extern "C" fn(Ptr, Ptr) -> u32,
}

struct Gl {
    get_error: unsafe extern "C" fn() -> u32,
    gen_textures: unsafe extern "C" fn(i32, *mut u32),
    bind_texture: unsafe extern "C" fn(u32, u32),
    image_target_texture: unsafe extern "C" fn(u32, Ptr),
    gen_framebuffers: unsafe extern "C" fn(i32, *mut u32),
    bind_framebuffer: unsafe extern "C" fn(u32, u32),
    framebuffer_texture: unsafe extern "C" fn(u32, u32, u32, u32, i32),
    check_framebuffer: unsafe extern "C" fn(u32) -> u32,
    read_pixels: unsafe extern "C" fn(i32, i32, i32, i32, u32, u32, Ptr),
}

unsafe fn open_lib(name: &CStr) -> Result<Ptr, String> {
    let lib = libc::dlopen(name.as_ptr(), libc::RTLD_NOW | libc::RTLD_LOCAL);
    if lib.is_null() {
        return Err(format!("{} not found", name.to_string_lossy()));
    }
    Ok(lib)
}

/// Its context is current on the thread that opened it; used and dropped only there.
pub struct Reader {
    egl: Egl,
    gl: Gl,
    display: Ptr,
    context: Ptr,
    /// The framebuffer over each ring buffer, made when it is first read.
    framebuffers: Vec<Option<u32>>,
    /// EGL uses its device: dropped after the display is gone.
    _gbm: Gbm,
}

impl Reader {
    /// For a ring of `buffers` buffers from [`Gbm::open`]'s GPU.
    pub fn open(buffers: usize) -> Result<Self, String> {
        let gbm = Gbm::open()?;
        unsafe {
            let lib = open_lib(c"libEGL.so.1")?;
            let gles = open_lib(c"libGLESv2.so.2")?;
            type GetProc = unsafe extern "C" fn(*const c_char) -> Ptr;
            let get_proc: GetProc = sym(lib, c"eglGetProcAddress")?;
            let ext = |name: &CStr| {
                let p = get_proc(name.as_ptr());
                if p.is_null() {
                    Err(format!("{} missing", name.to_string_lossy()))
                } else {
                    Ok(p)
                }
            };
            type GetDisplay = unsafe extern "C" fn(u32, Ptr, *const i32) -> Ptr;
            let get_display =
                std::mem::transmute::<Ptr, GetDisplay>(ext(c"eglGetPlatformDisplayEXT")?);
            let initialize: unsafe extern "C" fn(Ptr, *mut c_int, *mut c_int) -> u32 =
                sym(lib, c"eglInitialize")?;
            let query_string: unsafe extern "C" fn(Ptr, i32) -> *const c_char =
                sym(lib, c"eglQueryString")?;
            let bind_api: unsafe extern "C" fn(u32) -> u32 = sym(lib, c"eglBindAPI")?;
            let create_context: unsafe extern "C" fn(Ptr, Ptr, Ptr, *const i32) -> Ptr =
                sym(lib, c"eglCreateContext")?;
            let egl = Egl {
                get_error: sym(lib, c"eglGetError")?,
                terminate: sym(lib, c"eglTerminate")?,
                destroy_context: sym(lib, c"eglDestroyContext")?,
                make_current: sym(lib, c"eglMakeCurrent")?,
                release_thread: sym(lib, c"eglReleaseThread")?,
                create_image: std::mem::transmute::<
                    Ptr,
                    unsafe extern "C" fn(Ptr, Ptr, u32, Ptr, *const i32) -> Ptr,
                >(ext(c"eglCreateImageKHR")?),
                destroy_image: std::mem::transmute::<Ptr, unsafe extern "C" fn(Ptr, Ptr) -> u32>(
                    ext(c"eglDestroyImageKHR")?,
                ),
            };
            let gl = Gl {
                get_error: sym(gles, c"glGetError")?,
                gen_textures: sym(gles, c"glGenTextures")?,
                bind_texture: sym(gles, c"glBindTexture")?,
                image_target_texture: std::mem::transmute::<Ptr, unsafe extern "C" fn(u32, Ptr)>(
                    ext(c"glEGLImageTargetTexture2DOES")?,
                ),
                gen_framebuffers: sym(gles, c"glGenFramebuffers")?,
                bind_framebuffer: sym(gles, c"glBindFramebuffer")?,
                framebuffer_texture: sym(gles, c"glFramebufferTexture2D")?,
                check_framebuffer: sym(gles, c"glCheckFramebufferStatus")?,
                read_pixels: sym(gles, c"glReadPixels")?,
            };

            // A display of its own (the GBM device is), so ending it does not touch the
            // program's.
            let none = std::ptr::null_mut();
            let display = get_display(EGL_PLATFORM_GBM_KHR, gbm.raw_device(), std::ptr::null());
            if display.is_null() || initialize(display, &mut 0, &mut 0) == 0 {
                return Err(format!("no EGL display ({:#x})", (egl.get_error)()));
            }
            // From here on, dropping cleans up.
            let mut reader = Self {
                egl,
                gl,
                display,
                context: none,
                framebuffers: vec![None; buffers],
                _gbm: gbm,
            };
            let exts = query_string(display, EGL_EXTENSIONS);
            let exts = if exts.is_null() {
                String::new()
            } else {
                CStr::from_ptr(exts).to_string_lossy().into_owned()
            };
            for need in [
                "EGL_EXT_image_dma_buf_import_modifiers",
                "EGL_KHR_no_config_context",
                "EGL_KHR_surfaceless_context",
            ] {
                if !exts.split_whitespace().any(|e| e == need) {
                    return Err(format!("{need} missing"));
                }
            }
            let attrs = [EGL_CONTEXT_CLIENT_VERSION, 2, EGL_NONE];
            if bind_api(EGL_OPENGL_ES_API) != 0 {
                reader.context = create_context(display, none, none, attrs.as_ptr());
            }
            if reader.context.is_null()
                || (reader.egl.make_current)(display, none, none, reader.context) == 0
            {
                return Err(format!("no GL context ({:#x})", (reader.egl.get_error)()));
            }
            Ok(reader)
        }
    }

    /// Reads ring buffer `i` as tightly packed RGBA rows, the first row first. `out` holds
    /// `width * height * 4` bytes.
    pub fn read(
        &mut self,
        i: usize,
        bo: &Bo,
        (width, height): (u32, u32),
        out: &mut [u8],
    ) -> Result<(), String> {
        if out.len() < width as usize * height as usize * 4 {
            return Err("buffer too small".into());
        }
        unsafe {
            self.bind(i, bo, (width, height))?;
            // Rows of 4-byte pixels fit the default pack alignment of 4.
            (self.gl.read_pixels)(
                0,
                0,
                width as i32,
                height as i32,
                GL_RGBA,
                GL_UNSIGNED_BYTE,
                out.as_mut_ptr().cast(),
            );
            match (self.gl.get_error)() {
                0 => Ok(()),
                e => Err(format!("glReadPixels failed ({e:#x})")),
            }
        }
    }

    /// Binds the framebuffer over ring buffer `i`.
    unsafe fn bind(&mut self, i: usize, bo: &Bo, size: (u32, u32)) -> Result<(), String> {
        let gl = &self.gl;
        if let Some(fbo) = self.framebuffers[i] {
            (gl.bind_framebuffer)(GL_FRAMEBUFFER, fbo);
            return Ok(());
        }
        let attrs = [
            EGL_WIDTH,
            size.0 as i32,
            EGL_HEIGHT,
            size.1 as i32,
            EGL_LINUX_DRM_FOURCC_EXT,
            FOURCC_ABGR8888 as i32,
            EGL_DMA_BUF_PLANE0_FD_EXT,
            bo.fd.as_raw_fd(),
            EGL_DMA_BUF_PLANE0_OFFSET_EXT,
            bo.offset as i32,
            EGL_DMA_BUF_PLANE0_PITCH_EXT,
            bo.stride as i32,
            EGL_DMA_BUF_PLANE0_MODIFIER_LO_EXT,
            bo.modifier as u32 as i32,
            EGL_DMA_BUF_PLANE0_MODIFIER_HI_EXT,
            (bo.modifier >> 32) as u32 as i32,
            EGL_NONE,
        ];
        let none = std::ptr::null_mut();
        let image = (self.egl.create_image)(
            self.display,
            none,
            EGL_LINUX_DMA_BUF_EXT,
            none,
            attrs.as_ptr(),
        );
        if image.is_null() {
            let e = (self.egl.get_error)();
            return Err(format!("importing the GPU buffer failed ({e:#x})"));
        }
        let (mut texture, mut fbo) = (0, 0);
        (gl.gen_textures)(1, &mut texture);
        (gl.bind_texture)(GL_TEXTURE_2D, texture);
        (gl.image_target_texture)(GL_TEXTURE_2D, image);
        // The texture keeps the buffer.
        (self.egl.destroy_image)(self.display, image);
        (gl.gen_framebuffers)(1, &mut fbo);
        (gl.bind_framebuffer)(GL_FRAMEBUFFER, fbo);
        (gl.framebuffer_texture)(
            GL_FRAMEBUFFER,
            GL_COLOR_ATTACHMENT0,
            GL_TEXTURE_2D,
            texture,
            0,
        );
        if (gl.check_framebuffer)(GL_FRAMEBUFFER) != GL_FRAMEBUFFER_COMPLETE {
            return Err("the GPU buffer cannot be read (framebuffer incomplete)".into());
        }
        self.framebuffers[i] = Some(fbo);
        Ok(())
    }
}

impl Drop for Reader {
    fn drop(&mut self) {
        let none = std::ptr::null_mut();
        unsafe {
            // The context's textures and framebuffers go with it.
            (self.egl.make_current)(self.display, none, none, none);
            if !self.context.is_null() {
                (self.egl.destroy_context)(self.display, self.context);
            }
            (self.egl.terminate)(self.display);
            (self.egl.release_thread)();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gpu;

    /// Draws into a tiled buffer and reads it back. Only where the GPU cannot render into
    /// linear buffers (NVIDIA); skipped elsewhere.
    #[test]
    fn reads_tiled_buffers() {
        let (w, h) = (333, 77); // a stride that is not width * 4
        let ring = match Gbm::open().and_then(|g| g.bo(w, h).map(|b| vec![b])) {
            Ok(r) if r[0].modifier != gpu::MOD_LINEAR => r,
            Ok(_) => return eprintln!("skipped, this GPU renders into linear buffers"),
            Err(e) => return eprintln!("skipped, no GPU: {e}"),
        };
        let mut reader = Reader::open(1).unwrap();
        unsafe {
            reader.bind(0, &ring[0], (w, h)).unwrap();
            let gles = open_lib(c"libGLESv2.so.2").unwrap();
            let enable: unsafe extern "C" fn(u32) = sym(gles, c"glEnable").unwrap();
            let scissor: unsafe extern "C" fn(i32, i32, i32, i32) =
                sym(gles, c"glScissor").unwrap();
            let color: unsafe extern "C" fn(f32, f32, f32, f32) =
                sym(gles, c"glClearColor").unwrap();
            let clear: unsafe extern "C" fn(u32) = sym(gles, c"glClear").unwrap();
            enable(0x0C11); // GL_SCISSOR_TEST
            for (x, y, r, g) in [(0, 0, 1., 0.), (100, 0, 0., 1.), (0, 40, 1., 1.)] {
                scissor(x, y, w as i32, h as i32);
                color(r, g, 0., 1.);
                clear(0x4000); // GL_COLOR_BUFFER_BIT
            }
        }
        let mut out = vec![0; (w * h * 4) as usize];
        reader.read(0, &ring[0], (w, h), &mut out).unwrap();
        for y in 0..h {
            for x in 0..w {
                let want = match (x, y) {
                    (_, 40..) => [255, 255, 0, 255],
                    (100.., _) => [0, 255, 0, 255],
                    _ => [255, 0, 0, 255],
                };
                let at = ((y * w + x) * 4) as usize;
                assert_eq!(out[at..at + 4], want, "pixel {x}, {y}");
            }
        }
        assert!(reader.read(0, &ring[0], (w, h), &mut out[1..]).is_err());
    }
}
