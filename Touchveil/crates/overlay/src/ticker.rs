//! Clock for displays, only while the overlay is open.

use crate::app::Msg;
use layer_shika::calloop::channel::Sender;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

/// Interval at which displays are checked (only while the overlay is open).
pub const TICK: Duration = Duration::from_millis(200);

/// Sends `Msg::Tick` while the overlay is open and otherwise sleeps without CPU load.
pub struct Ticker {
    running: Arc<AtomicBool>,
    thread: std::thread::Thread,
}

impl Ticker {
    pub fn new(tx: Sender<Msg>) -> Self {
        let running = Arc::new(AtomicBool::new(false));
        let r = running.clone();
        let handle = std::thread::spawn(move || loop {
            if r.load(Ordering::Relaxed) {
                std::thread::sleep(TICK);
                if r.load(Ordering::Relaxed) && tx.send(Msg::Tick).is_err() {
                    return;
                }
            } else {
                std::thread::park();
            }
        });
        Self {
            running,
            thread: handle.thread().clone(),
        }
    }
    pub fn start(&self) {
        self.running.store(true, Ordering::Relaxed);
        self.thread.unpark();
    }
    pub fn stop(&self) {
        self.running.store(false, Ordering::Relaxed);
    }
}

/// Frame interval of the fog wall.
pub const FRAME: Duration = Duration::from_millis(16);

/// Sends a frame message (`Msg::FogFrame`, `Msg::MotionFrame`) about 60 times a second
/// while running, otherwise sleeps.
/// At most one frame is waiting in the channel: a slow event loop skips frames instead
/// of piling them up.
pub struct FrameClock {
    running: Arc<AtomicBool>,
    pending: Arc<AtomicBool>,
    thread: std::thread::Thread,
}

impl FrameClock {
    pub fn new(tx: Sender<Msg>, msg: fn() -> Msg) -> Self {
        let running = Arc::new(AtomicBool::new(false));
        let pending = Arc::new(AtomicBool::new(false));
        let (r, p) = (running.clone(), pending.clone());
        let handle = std::thread::spawn(move || loop {
            if r.load(Ordering::Relaxed) {
                std::thread::sleep(FRAME);
                if r.load(Ordering::Relaxed)
                    && !p.swap(true, Ordering::AcqRel)
                    && tx.send(msg()).is_err()
                {
                    return;
                }
            } else {
                std::thread::park();
            }
        });
        Self {
            running,
            pending,
            thread: handle.thread().clone(),
        }
    }
    pub fn start(&self) {
        if !self.running.swap(true, Ordering::Relaxed) {
            self.thread.unpark();
        }
    }
    pub fn stop(&self) {
        self.running.store(false, Ordering::Relaxed);
    }
    /// The frame was handled; the next one may be sent.
    pub fn done(&self) {
        self.pending.store(false, Ordering::Release);
    }
}
