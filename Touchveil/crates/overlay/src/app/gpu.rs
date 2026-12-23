//! Shows GPU frames of the mirror (DMA-BUF): they are imported as OpenGL textures in
//! Slint's rendering notifier, the only place where the GL context is known to be current.

use super::Msg;
use crate::dmabuf::{DmaFrame, Importer};
use layer_shika::calloop::channel::Sender;
use layer_shika::slint::{
    BorrowedOpenGLTextureBuilder, BorrowedOpenGLTextureOrigin, ComponentHandle, GraphicsAPI,
    RenderingState,
};
use layer_shika::slint_interpreter::{ComponentInstance, Value};
use std::cell::RefCell;
use std::num::NonZeroU32;
use std::rc::Rc;

#[derive(Default)]
struct State {
    /// Newest GPU frame, shown at the next render.
    pending: Option<DmaFrame>,
    /// The frame on screen. Holding it keeps its buffer from being captured into (the
    /// capture thread only reuses buffers nobody else holds).
    shown: Option<DmaFrame>,
    importer: Importer,
    /// Free all textures at the next render (mirror closed).
    clear: bool,
}

/// Handle in the overlay; the notifier holds the other end.
#[derive(Clone, Default)]
pub struct Gpu(Rc<RefCell<State>>);

impl Gpu {
    /// Installs the rendering notifier. `false` if the renderer has none (then the GPU
    /// path cannot be used).
    pub fn install(&self, ui: &ComponentInstance, tx: Sender<Msg>) -> bool {
        let state = self.0.clone();
        let weak = ui.as_weak();
        let result = ui.window().set_rendering_notifier(move |rs, api| {
            let GraphicsAPI::NativeOpenGL { get_proc_address } = api else {
                return;
            };
            match rs {
                RenderingState::BeforeRendering => {}
                // The GL context is gone; its textures with it.
                RenderingState::RenderingTeardown => {
                    *state.borrow_mut() = State::default();
                    return;
                }
                _ => return,
            }
            let mut s = state.borrow_mut();
            if std::mem::take(&mut s.clear) {
                s.importer.clear();
            }
            let Some(frame) = s.pending.take() else {
                return;
            };
            let tex = s.importer.texture(&frame, get_proc_address);
            if tex.is_ok() {
                s.shown = Some(frame.clone());
            }
            drop(s);
            let image = match tex.map(NonZeroU32::new) {
                Ok(Some(tex)) => {
                    let origin = if frame.y_invert {
                        BorrowedOpenGLTextureOrigin::BottomLeft
                    } else {
                        BorrowedOpenGLTextureOrigin::TopLeft
                    };
                    // Safety: the texture lives in the importer until the next capture
                    // session or until the mirror closes; both replace this image first.
                    unsafe {
                        BorrowedOpenGLTextureBuilder::new_gl_2d_rgba_texture(
                            tex,
                            (frame.width, frame.height).into(),
                        )
                        .origin(origin)
                        .build()
                    }
                }
                Ok(None) => return,
                Err(e) => {
                    let _ = tx.send(Msg::MirrorGpuFailed(e));
                    return;
                }
            };
            if let Some(ui) = weak.upgrade() {
                let _ = ui.set_property("mirror-image", Value::Image(image));
                let _ = ui.set_property("mirror-has-frame", Value::Bool(true));
            }
        });
        if let Err(e) = result {
            eprintln!("Mirror: no rendering notifier ({e:?}), DMA-BUF is off.");
            return false;
        }
        true
    }

    /// Shows `frame` at the next render.
    pub fn show(&self, frame: DmaFrame) {
        self.0.borrow_mut().pending = Some(frame);
    }

    /// The mirror closed: forget the pending frame, free the textures at the next render.
    pub fn reset(&self) {
        let mut s = self.0.borrow_mut();
        s.pending = None;
        s.shown = None;
        s.clear = true;
    }
}
