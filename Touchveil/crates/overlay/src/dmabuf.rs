//! Experimental zero-copy path of the mirror (`[mirror] dmabuf = true`): the compositor
//! copies the monitor into GPU buffers (DMA-BUF) instead of shared memory, and the overlay
//! draws them as OpenGL textures. The CPU neither copies nor converts pixels.
//!
//! - Capture thread: buffers come from GBM (libgbm, loaded at runtime so that building
//!   needs no extra package), linear, on the render node of the compositor's main GPU
//!   (linux-dmabuf feedback, version 4; otherwise the first render node), and are handed
//!   to the compositor through zwp_linux_dmabuf_v1. Of a ring of [`RING`] buffers, the
//!   compositor only gets those the event loop does not hold, so neither the picture on
//!   screen nor the one waiting for the next render is overwritten.
//! - Event loop: in Slint's rendering notifier (the GL context is current there) each
//!   buffer is imported once with EGL_EXT_image_dma_buf_import into a texture, which the
//!   picture shows as a borrowed OpenGL texture.
//!
//! Anything that fails here makes the mirror fall back to shared memory.

use std::collections::HashMap;
use std::ffi::{c_int, c_void, CStr};
use std::fs::File;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::sync::Arc;

/// Buffers per capture session: one on screen, one waiting for the renderer, one waiting
/// in the slot for the event loop, and one for the compositor to copy into.
pub const RING: usize = 4;

/// `gbm_bo_create` flags.
const GBM_BO_USE_RENDERING: u32 = 1 << 2;
const GBM_BO_USE_LINEAR: u32 = 1 << 4;
/// `DRM_FORMAT_MOD_INVALID`: no explicit modifier.
pub const MOD_INVALID: u64 = 0x00ff_ffff_ffff_ffff;

/// A captured frame in a GPU buffer, sent from the capture thread to the event loop.
#[derive(Clone, Debug)]
pub struct DmaFrame {
    /// The buffer's file descriptor (shared with the capture thread's buffer).
    pub fd: Arc<OwnedFd>,
    /// Identifies the buffer: the same key means the same memory, so its texture can be
    /// reused. A new capture session uses new keys.
    pub key: (u64, usize),
    pub width: u32,
    pub height: u32,
    pub stride: u32,
    pub offset: u32,
    pub modifier: u64,
    /// DRM fourcc.
    pub format: u32,
    /// Rows are stored bottom to top.
    pub y_invert: bool,
}

// ---------- libgbm, loaded at runtime ----------

type GbmCreateDevice = unsafe extern "C" fn(c_int) -> *mut c_void;
type GbmDeviceDestroy = unsafe extern "C" fn(*mut c_void);
type GbmBoCreate = unsafe extern "C" fn(*mut c_void, u32, u32, u32, u32) -> *mut c_void;
type GbmBoDestroy = unsafe extern "C" fn(*mut c_void);
type GbmBoGetFd = unsafe extern "C" fn(*mut c_void) -> c_int;
type GbmBoGetU32 = unsafe extern "C" fn(*mut c_void) -> u32;
type GbmBoGetOffset = unsafe extern "C" fn(*mut c_void, c_int) -> u32;
type GbmBoGetModifier = unsafe extern "C" fn(*mut c_void) -> u64;

unsafe fn sym<T: Copy>(lib: *mut c_void, name: &CStr) -> Result<T, String> {
    let p = libc::dlsym(lib, name.as_ptr());
    if p.is_null() {
        return Err(format!("{} missing", name.to_string_lossy()));
    }
    Ok(std::mem::transmute_copy::<*mut c_void, T>(&p))
}

/// GBM device on a DRM render node.
pub struct Gbm {
    _node: File,
    device: *mut c_void,
    destroy_device: GbmDeviceDestroy,
    bo_create: GbmBoCreate,
    bo_destroy: GbmBoDestroy,
    bo_get_fd: GbmBoGetFd,
    bo_get_stride: GbmBoGetU32,
    bo_get_plane_count: GbmBoGetU32,
    bo_get_offset: GbmBoGetOffset,
    bo_get_modifier: GbmBoGetModifier,
}

// Only used from the capture thread.
unsafe impl Send for Gbm {}

/// A `dev_t` as linux-dmabuf feedback sends it (native byte order).
pub fn dev_t_from(bytes: &[u8]) -> Option<u64> {
    match bytes.len() {
        8 => Some(u64::from_ne_bytes(bytes.try_into().ok()?)),
        4 => Some(u64::from(u32::from_ne_bytes(bytes.try_into().ok()?))),
        _ => None,
    }
}

/// The render node of the GPU with device number `dev` (which may be its primary node,
/// e.g. /dev/dri/card1), found through sysfs.
fn render_node(dev: u64) -> Option<std::path::PathBuf> {
    let (major, minor) = (libc::major(dev), libc::minor(dev));
    let dir = format!("/sys/dev/char/{major}:{minor}/device/drm");
    std::fs::read_dir(dir)
        .ok()?
        .flatten()
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .find(|n| n.starts_with("renderD"))
        .map(|n| std::path::Path::new("/dev/dri").join(n))
}

/// Render nodes to try: the main GPU's first (if known), then the others in order.
fn node_order(
    mut nodes: Vec<std::path::PathBuf>,
    main: Option<std::path::PathBuf>,
) -> Vec<std::path::PathBuf> {
    nodes.sort();
    if let Some(m) = main {
        nodes.retain(|n| *n != m);
        nodes.insert(0, m);
    }
    nodes
}

impl Gbm {
    /// `main_device`: the compositor's main GPU, from linux-dmabuf feedback.
    pub fn open(main_device: Option<u64>) -> Result<Self, String> {
        let lib =
            unsafe { libc::dlopen(c"libgbm.so.1".as_ptr(), libc::RTLD_NOW | libc::RTLD_LOCAL) };
        if lib.is_null() {
            return Err("libgbm.so.1 not found".into());
        }
        unsafe {
            let create: GbmCreateDevice = sym(lib, c"gbm_create_device")?;
            let destroy_device = sym(lib, c"gbm_device_destroy")?;
            let nodes: Vec<_> = std::fs::read_dir("/dev/dri")
                .map_err(|e| format!("/dev/dri: {e}"))?
                .flatten()
                .map(|e| e.path())
                .filter(|p| {
                    p.file_name()
                        .is_some_and(|n| n.to_string_lossy().starts_with("renderD"))
                })
                .collect();
            let main = main_device.and_then(render_node);
            if main_device.is_some() && main.is_none() {
                eprintln!("Mirror: no render node found for the compositor's GPU, trying all.");
            }
            for path in node_order(nodes, main) {
                let Ok(node) = File::options().read(true).write(true).open(&path) else {
                    continue;
                };
                let device = create(node.as_raw_fd());
                if device.is_null() {
                    continue;
                }
                return Ok(Self {
                    _node: node,
                    device,
                    destroy_device,
                    bo_create: sym(lib, c"gbm_bo_create")?,
                    bo_destroy: sym(lib, c"gbm_bo_destroy")?,
                    bo_get_fd: sym(lib, c"gbm_bo_get_fd")?,
                    bo_get_stride: sym(lib, c"gbm_bo_get_stride")?,
                    bo_get_plane_count: sym(lib, c"gbm_bo_get_plane_count")?,
                    bo_get_offset: sym(lib, c"gbm_bo_get_offset")?,
                    bo_get_modifier: sym(lib, c"gbm_bo_get_modifier")?,
                });
            }
        }
        Err("no usable DRM render node".into())
    }

    /// The `gbm_device` pointer (e.g. for an EGL display on it).
    #[cfg_attr(not(feature = "streams"), allow(dead_code))]
    pub fn raw_device(&self) -> *mut c_void {
        self.device
    }

    /// A linear single-plane buffer the compositor can render into.
    /// The returned buffer must be dropped before the device.
    pub fn buffer(&self, width: u32, height: u32, format: u32) -> Result<GbmBuffer, String> {
        unsafe {
            let bo = (self.bo_create)(
                self.device,
                width,
                height,
                format,
                GBM_BO_USE_RENDERING | GBM_BO_USE_LINEAR,
            );
            if bo.is_null() {
                return Err(format!(
                    "gbm_bo_create {width}x{height} format {format:#x} failed"
                ));
            }
            let buf = GbmBuffer {
                bo,
                destroy: self.bo_destroy,
                get_fd: self.bo_get_fd,
                get_stride: self.bo_get_stride,
                get_offset: self.bo_get_offset,
                get_modifier: self.bo_get_modifier,
            };
            if (self.bo_get_plane_count)(bo) != 1 {
                return Err("buffer with more than one plane".into());
            }
            Ok(buf)
        }
    }
}

impl Drop for Gbm {
    fn drop(&mut self) {
        unsafe { (self.destroy_device)(self.device) };
    }
}

/// A GBM buffer object; must not outlive its [`Gbm`].
pub struct GbmBuffer {
    bo: *mut c_void,
    destroy: GbmBoDestroy,
    get_fd: GbmBoGetFd,
    get_stride: GbmBoGetU32,
    get_offset: GbmBoGetOffset,
    get_modifier: GbmBoGetModifier,
}

// Only used from the capture thread.
unsafe impl Send for GbmBuffer {}

impl GbmBuffer {
    /// File descriptor, stride, offset and modifier of the buffer's plane.
    pub fn export(&self) -> Result<(OwnedFd, u32, u32, u64), String> {
        unsafe {
            let fd = (self.get_fd)(self.bo);
            if fd < 0 {
                return Err("gbm_bo_get_fd failed".into());
            }
            Ok((
                OwnedFd::from_raw_fd(fd),
                (self.get_stride)(self.bo),
                (self.get_offset)(self.bo, 0),
                (self.get_modifier)(self.bo),
            ))
        }
    }
}

impl Drop for GbmBuffer {
    fn drop(&mut self) {
        unsafe { (self.destroy)(self.bo) };
    }
}

// ---------- EGL / GL import on the event loop ----------

type Display = *mut c_void;
type EglImage = *mut c_void;
type GetCurrentDisplay = unsafe extern "C" fn() -> Display;
type CreateImage =
    unsafe extern "C" fn(Display, *mut c_void, u32, *mut c_void, *const i32) -> EglImage;
type DestroyImage = unsafe extern "C" fn(Display, EglImage) -> u32;
type ImageTargetTexture = unsafe extern "C" fn(u32, EglImage);
type GenTextures = unsafe extern "C" fn(i32, *mut u32);
type DeleteTextures = unsafe extern "C" fn(i32, *const u32);
type BindTexture = unsafe extern "C" fn(u32, u32);
type TexParameteri = unsafe extern "C" fn(u32, u32, i32);
type GetIntegerv = unsafe extern "C" fn(u32, *mut i32);

const EGL_LINUX_DMA_BUF_EXT: u32 = 0x3270;
const EGL_WIDTH: i32 = 0x3057;
const EGL_HEIGHT: i32 = 0x3056;
const EGL_NONE: i32 = 0x3038;
const EGL_LINUX_DRM_FOURCC_EXT: i32 = 0x3271;
const EGL_DMA_BUF_PLANE0_FD_EXT: i32 = 0x3272;
const EGL_DMA_BUF_PLANE0_OFFSET_EXT: i32 = 0x3273;
const EGL_DMA_BUF_PLANE0_PITCH_EXT: i32 = 0x3274;
const EGL_DMA_BUF_PLANE0_MODIFIER_LO_EXT: i32 = 0x3443;
const EGL_DMA_BUF_PLANE0_MODIFIER_HI_EXT: i32 = 0x3444;
const GL_TEXTURE_2D: u32 = 0x0DE1;
const GL_TEXTURE_BINDING_2D: u32 = 0x8069;
const GL_TEXTURE_MIN_FILTER: u32 = 0x2801;
const GL_TEXTURE_MAG_FILTER: u32 = 0x2800;
const GL_TEXTURE_WRAP_S: u32 = 0x2802;
const GL_TEXTURE_WRAP_T: u32 = 0x2803;
const GL_LINEAR: i32 = 0x2601;
const GL_CLAMP_TO_EDGE: i32 = 0x812F;

struct Gl {
    display: Display,
    create_image: CreateImage,
    destroy_image: DestroyImage,
    target_texture: ImageTargetTexture,
    gen_textures: GenTextures,
    delete_textures: DeleteTextures,
    bind_texture: BindTexture,
    tex_parameteri: TexParameteri,
    get_integerv: GetIntegerv,
}

impl Gl {
    /// Loads the functions; the GL context must be current.
    fn load(get: &dyn Fn(&CStr) -> *const c_void) -> Result<Self, String> {
        unsafe fn f<T: Copy>(
            get: &dyn Fn(&CStr) -> *const c_void,
            name: &CStr,
        ) -> Result<T, String> {
            let p = get(name);
            if p.is_null() {
                return Err(format!("{} missing", name.to_string_lossy()));
            }
            Ok(std::mem::transmute_copy::<*const c_void, T>(&p))
        }
        unsafe {
            // eglGetCurrentDisplay is core EGL; not every eglGetProcAddress returns it.
            let egl = libc::dlopen(c"libEGL.so.1".as_ptr(), libc::RTLD_NOW | libc::RTLD_LOCAL);
            let current: GetCurrentDisplay = if egl.is_null() {
                f(get, c"eglGetCurrentDisplay")?
            } else {
                sym(egl, c"eglGetCurrentDisplay").or_else(|_| f(get, c"eglGetCurrentDisplay"))?
            };
            let display = current();
            if display.is_null() {
                return Err("no current EGL display".into());
            }
            Ok(Self {
                display,
                create_image: f(get, c"eglCreateImageKHR")?,
                destroy_image: f(get, c"eglDestroyImageKHR")?,
                target_texture: f(get, c"glEGLImageTargetTexture2DOES")?,
                gen_textures: f(get, c"glGenTextures")?,
                delete_textures: f(get, c"glDeleteTextures")?,
                bind_texture: f(get, c"glBindTexture")?,
                tex_parameteri: f(get, c"glTexParameteri")?,
                get_integerv: f(get, c"glGetIntegerv")?,
            })
        }
    }
}

/// Textures of the buffers seen so far, keyed like [`DmaFrame::key`].
#[derive(Default)]
pub struct Importer {
    gl: Option<Gl>,
    textures: HashMap<(u64, usize), (EglImage, u32)>,
    session: u64,
}

impl Importer {
    /// Texture with the frame's buffer; imports it on first sight. Must run with the GL
    /// context current (in the rendering notifier).
    pub fn texture(
        &mut self,
        frame: &DmaFrame,
        get: &dyn Fn(&CStr) -> *const c_void,
    ) -> Result<u32, String> {
        if self.gl.is_none() {
            self.gl = Some(Gl::load(get)?);
        }
        if frame.key.0 != self.session {
            self.clear();
            self.session = frame.key.0;
        }
        if let Some(&(_, tex)) = self.textures.get(&frame.key) {
            return Ok(tex);
        }
        let gl = self.gl.as_ref().unwrap();
        let mut attrs = vec![
            EGL_WIDTH,
            frame.width as i32,
            EGL_HEIGHT,
            frame.height as i32,
            EGL_LINUX_DRM_FOURCC_EXT,
            frame.format as i32,
            EGL_DMA_BUF_PLANE0_FD_EXT,
            frame.fd.as_raw_fd(),
            EGL_DMA_BUF_PLANE0_OFFSET_EXT,
            frame.offset as i32,
            EGL_DMA_BUF_PLANE0_PITCH_EXT,
            frame.stride as i32,
        ];
        if frame.modifier != MOD_INVALID {
            attrs.extend([
                EGL_DMA_BUF_PLANE0_MODIFIER_LO_EXT,
                (frame.modifier & 0xffff_ffff) as u32 as i32,
                EGL_DMA_BUF_PLANE0_MODIFIER_HI_EXT,
                (frame.modifier >> 32) as u32 as i32,
            ]);
        }
        attrs.push(EGL_NONE);
        unsafe {
            let image = (gl.create_image)(
                gl.display,
                std::ptr::null_mut(),
                EGL_LINUX_DMA_BUF_EXT,
                std::ptr::null_mut(),
                attrs.as_ptr(),
            );
            if image.is_null() {
                return Err("eglCreateImageKHR failed for the mirror's buffer".into());
            }
            let mut old = 0;
            (gl.get_integerv)(GL_TEXTURE_BINDING_2D, &mut old);
            let mut tex = 0;
            (gl.gen_textures)(1, &mut tex);
            (gl.bind_texture)(GL_TEXTURE_2D, tex);
            (gl.tex_parameteri)(GL_TEXTURE_2D, GL_TEXTURE_MIN_FILTER, GL_LINEAR);
            (gl.tex_parameteri)(GL_TEXTURE_2D, GL_TEXTURE_MAG_FILTER, GL_LINEAR);
            (gl.tex_parameteri)(GL_TEXTURE_2D, GL_TEXTURE_WRAP_S, GL_CLAMP_TO_EDGE);
            (gl.tex_parameteri)(GL_TEXTURE_2D, GL_TEXTURE_WRAP_T, GL_CLAMP_TO_EDGE);
            (gl.target_texture)(GL_TEXTURE_2D, image);
            // femtovg keeps its own idea of the bound texture.
            (gl.bind_texture)(GL_TEXTURE_2D, old as u32);
            if tex == 0 {
                (gl.destroy_image)(gl.display, image);
                return Err("glGenTextures failed".into());
            }
            self.textures.insert(frame.key, (image, tex));
            Ok(tex)
        }
    }

    /// Frees all textures (new capture session, or the mirror closed).
    pub fn clear(&mut self) {
        let Some(gl) = &self.gl else {
            self.textures.clear();
            return;
        };
        for (_, (image, tex)) in self.textures.drain() {
            unsafe {
                (gl.delete_textures)(1, &tex);
                (gl.destroy_image)(gl.display, image);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn main_gpu_first() {
        use std::path::PathBuf;
        let p = |s: &str| PathBuf::from(s);
        let nodes = vec![p("/dev/dri/renderD129"), p("/dev/dri/renderD128")];
        assert_eq!(
            node_order(nodes.clone(), None),
            [p("/dev/dri/renderD128"), p("/dev/dri/renderD129")]
        );
        assert_eq!(
            node_order(nodes, Some(p("/dev/dri/renderD129"))),
            [p("/dev/dri/renderD129"), p("/dev/dri/renderD128")]
        );
        assert_eq!(dev_t_from(&0xe280u64.to_ne_bytes()), Some(0xe280));
        assert_eq!(dev_t_from(&[1, 2]), None);
    }

    #[test]
    fn modifier_halves() {
        let m: u64 = 0x0100_0000_0000_0002;
        assert_eq!((m & 0xffff_ffff) as u32, 2);
        assert_eq!((m >> 32) as u32, 0x0100_0000);
        assert_ne!(m, MOD_INVALID);
    }
}
