//! GPU buffers for GPU surfaces: a small ring of RGBA DMA-BUFs that the program renders
//! into (e.g. as an OpenGL framebuffer) and the PipeWire thread passes on.
//!
//! The buffers come from GBM (libgbm, loaded at runtime, so programs that only send
//! RGBA from the CPU need no GPU library) on a DRM render node: `TOUCHVEIL_RENDER_NODE`,
//! or else the first one. Linear where the GPU can render into such buffers: every GPU can
//! import them, and the CPU can read them when the consumer only takes shared memory.
//! NVIDIA's driver cannot; there they are tiled, with the modifier the driver picks, and
//! `readback.rs` reads them.
//!
//! `TOUCHVEIL_SDK_DMABUF=memfd` uses plain memory files instead; only for tests with
//! Mesa's software renderer, which imports them like DMA-BUFs.

use std::ffi::{c_int, c_void, CStr};
use std::fs::File;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::path::PathBuf;

/// Buffers per GPU surface: one the program renders into, one on screen, one waiting,
/// one spare.
pub const RING: usize = 4;

/// `DRM_FORMAT_ABGR8888`: bytes R, G, B, A in memory (PipeWire's RGBA, OpenGL's
/// GL_RGBA8).
pub const FOURCC_ABGR8888: u32 = u32::from_le_bytes(*b"AB24");
/// `DRM_FORMAT_MOD_LINEAR`.
pub const MOD_LINEAR: u64 = 0;
/// `DRM_FORMAT_MOD_INVALID`: no explicit modifier.
const MOD_INVALID: u64 = 0x00ff_ffff_ffff_ffff;

/// `gbm_bo_create` flags.
const GBM_BO_USE_RENDERING: u32 = 1 << 2;
const GBM_BO_USE_LINEAR: u32 = 1 << 4;

/// One buffer of the ring.
pub struct Bo {
    pub fd: OwnedFd,
    pub stride: u32,
    pub offset: u32,
    /// Bytes from the start of the file to the end of the picture (tiled: of the file).
    pub size: usize,
    pub modifier: u64,
}

/// Makes the ring for `width` × `height`.
pub fn ring(width: u32, height: u32) -> Result<Vec<Bo>, String> {
    if std::env::var("TOUCHVEIL_SDK_DMABUF").is_ok_and(|v| v == "memfd") {
        return (0..RING).map(|_| memfd_bo(width, height)).collect();
    }
    let gbm = Gbm::open()?;
    (0..RING).map(|_| gbm.bo(width, height)).collect()
}

fn memfd_bo(width: u32, height: u32) -> Result<Bo, String> {
    // Rows aligned as GPUs like them.
    let stride = (width * 4).next_multiple_of(256);
    let size = stride as usize * height as usize;
    let fd = unsafe { libc::memfd_create(c"touchveil-buffer".as_ptr(), libc::MFD_CLOEXEC) };
    if fd < 0 {
        return Err(format!("memfd_create: {}", std::io::Error::last_os_error()));
    }
    let fd = unsafe { OwnedFd::from_raw_fd(fd) };
    File::from(fd.try_clone().map_err(|e| e.to_string())?)
        .set_len(size as u64)
        .map_err(|e| e.to_string())?;
    Ok(Bo {
        fd,
        stride,
        offset: 0,
        size,
        modifier: MOD_LINEAR,
    })
}

// ---------- libgbm, loaded at runtime ----------

type CreateDevice = unsafe extern "C" fn(c_int) -> *mut c_void;
type DeviceDestroy = unsafe extern "C" fn(*mut c_void);
type BoCreate = unsafe extern "C" fn(*mut c_void, u32, u32, u32, u32) -> *mut c_void;
type BoDestroy = unsafe extern "C" fn(*mut c_void);
type BoGetFd = unsafe extern "C" fn(*mut c_void) -> c_int;
type BoGetU32 = unsafe extern "C" fn(*mut c_void) -> u32;
type BoGetOffset = unsafe extern "C" fn(*mut c_void, c_int) -> u32;
type BoGetModifier = unsafe extern "C" fn(*mut c_void) -> u64;

pub unsafe fn sym<T: Copy>(lib: *mut c_void, name: &CStr) -> Result<T, String> {
    let p = libc::dlsym(lib, name.as_ptr());
    if p.is_null() {
        return Err(format!("{} missing", name.to_string_lossy()));
    }
    Ok(std::mem::transmute_copy::<*mut c_void, T>(&p))
}

/// A GBM device; the buffers it made stay valid after it is gone (their DMA-BUF file
/// descriptors keep them).
pub struct Gbm {
    _node: File,
    device: *mut c_void,
    destroy_device: DeviceDestroy,
    bo_create: BoCreate,
    bo_destroy: BoDestroy,
    bo_get_fd: BoGetFd,
    bo_get_stride: BoGetU32,
    bo_get_plane_count: BoGetU32,
    bo_get_offset: BoGetOffset,
    bo_get_modifier: BoGetModifier,
}

/// `TOUCHVEIL_RENDER_NODE`, or the render nodes in /dev/dri in order.
fn render_nodes() -> Result<Vec<PathBuf>, String> {
    if let Some(node) = std::env::var_os("TOUCHVEIL_RENDER_NODE") {
        return Ok(vec![node.into()]);
    }
    let mut nodes: Vec<PathBuf> = std::fs::read_dir("/dev/dri")
        .map_err(|e| format!("no GPU (/dev/dri: {e})"))?
        .flatten()
        .map(|e| e.path())
        .filter(|p| {
            p.file_name()
                .is_some_and(|n| n.to_string_lossy().starts_with("renderD"))
        })
        .collect();
    nodes.sort();
    Ok(nodes)
}

impl Gbm {
    pub fn open() -> Result<Self, String> {
        let lib =
            unsafe { libc::dlopen(c"libgbm.so.1".as_ptr(), libc::RTLD_NOW | libc::RTLD_LOCAL) };
        if lib.is_null() {
            return Err("libgbm.so.1 not found (GPU surfaces need it)".into());
        }
        unsafe {
            let create: CreateDevice = sym(lib, c"gbm_create_device")?;
            for path in render_nodes()? {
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
                    destroy_device: sym(lib, c"gbm_device_destroy")?,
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

    /// The `gbm_device`, valid as long as `self`.
    pub fn raw_device(&self) -> *mut c_void {
        self.device
    }

    /// An RGBA buffer to render into: linear, or tiled if the GPU cannot do that.
    pub fn bo(&self, width: u32, height: u32) -> Result<Bo, String> {
        unsafe {
            let create =
                |usage| (self.bo_create)(self.device, width, height, FOURCC_ABGR8888, usage);
            let mut bo = create(GBM_BO_USE_RENDERING | GBM_BO_USE_LINEAR);
            let linear = !bo.is_null();
            if !linear {
                bo = create(GBM_BO_USE_RENDERING);
            }
            if bo.is_null() {
                return Err(format!("gbm_bo_create {width}x{height} failed"));
            }
            let out = (|| {
                if (self.bo_get_plane_count)(bo) != 1 {
                    return Err("GPU buffer with more than one plane".to_string());
                }
                let fd = (self.bo_get_fd)(bo);
                if fd < 0 {
                    return Err("gbm_bo_get_fd failed".into());
                }
                let fd = OwnedFd::from_raw_fd(fd);
                let stride = (self.bo_get_stride)(bo);
                let offset = (self.bo_get_offset)(bo, 0);
                let modifier = match (self.bo_get_modifier)(bo) {
                    MOD_INVALID if linear => MOD_LINEAR,
                    MOD_INVALID => return Err("tiled GPU buffer of an unknown layout".into()),
                    m => m,
                };
                let mut size = offset as usize + stride as usize * height as usize;
                if modifier != MOD_LINEAR {
                    // Tiles reach beyond the last row.
                    let end = libc::lseek(fd.as_raw_fd(), 0, libc::SEEK_END);
                    size = size.max(usize::try_from(end).unwrap_or(0));
                }
                Ok(Bo {
                    fd,
                    stride,
                    offset,
                    size,
                    modifier,
                })
            })();
            (self.bo_destroy)(bo);
            out
        }
    }
}

impl Drop for Gbm {
    fn drop(&mut self) {
        unsafe { (self.destroy_device)(self.device) };
    }
}

// ---------- reading a buffer on the CPU ----------

/// `DMA_BUF_IOCTL_SYNC` and its flags (linux/dma-buf.h).
const DMA_BUF_IOCTL_SYNC: libc::c_ulong = 0x4008_6200;
const DMA_BUF_SYNC_READ: u64 = 1;
const DMA_BUF_SYNC_START: u64 = 0;
const DMA_BUF_SYNC_END: u64 = 4;

/// A linear buffer mapped for reading (for consumers that only take shared memory).
pub struct Map {
    ptr: *mut c_void,
    len: usize,
    fd: c_int,
}

impl Map {
    pub fn new(bo: &Bo) -> Result<Self, String> {
        let ptr = unsafe {
            libc::mmap(
                std::ptr::null_mut(),
                bo.size,
                libc::PROT_READ,
                libc::MAP_SHARED,
                bo.fd.as_raw_fd(),
                0,
            )
        };
        if ptr == libc::MAP_FAILED {
            return Err(format!(
                "mapping a GPU buffer: {}",
                std::io::Error::last_os_error()
            ));
        }
        Ok(Self {
            ptr,
            len: bo.size,
            fd: bo.fd.as_raw_fd(),
        })
    }

    /// Runs `f` on the bytes, between the DMA-BUF's CPU access brackets (memory files
    /// do not have them, which is fine).
    pub fn read<T>(&self, f: impl FnOnce(&[u8]) -> T) -> T {
        let sync = |flags: u64| unsafe {
            libc::ioctl(self.fd, DMA_BUF_IOCTL_SYNC, &flags as *const u64);
        };
        sync(DMA_BUF_SYNC_START | DMA_BUF_SYNC_READ);
        let out = f(unsafe { std::slice::from_raw_parts(self.ptr.cast::<u8>(), self.len) });
        sync(DMA_BUF_SYNC_END | DMA_BUF_SYNC_READ);
        out
    }
}

impl Drop for Map {
    fn drop(&mut self) {
        unsafe { libc::munmap(self.ptr, self.len) };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn memfd_ring() {
        std::env::set_var("TOUCHVEIL_SDK_DMABUF", "memfd");
        let ring = ring(100, 20).unwrap();
        assert_eq!(ring.len(), RING);
        let bo = &ring[0];
        assert_eq!((bo.stride, bo.offset, bo.modifier), (512, 0, MOD_LINEAR));
        assert_eq!(bo.size, 512 * 20);
        let map = Map::new(bo).unwrap();
        assert_eq!(map.read(|b| b.len()), 512 * 20);
    }

    #[test]
    fn fourcc() {
        assert_eq!(FOURCC_ABGR8888, 0x3432_4241);
    }
}
