//! Main loop: waits for the touchscreen, serves it and accepts overlay connections.

use crate::config::ConfigFile;
use crate::device::{build_mirror, build_virtual, find_devices, not_found_error, set_nonblocking};
use crate::filter::Filter;
use crate::router::{
    prepare_client, take_lines, Geo, MakeMirror, MirrorDevices, Router, POS_X, POS_Y, SLOT,
};
use evdev::Device;
use std::io::{self, ErrorKind, Read};
use std::os::fd::{AsRawFd, RawFd};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::PathBuf;
use std::time::{Duration, Instant};
use touchveil_common::gesture::Gestures;
use touchveil_common::ToDaemon;

/// Interval between two searches while no touchscreen is present.
const DEVICE_RETRY: Duration = Duration::from_secs(2);

/// The connection to the overlay. It outlives the touchscreen, and so does what the overlay
/// sent once and will not repeat.
#[derive(Default)]
pub(crate) struct Link {
    pub(crate) client: Option<UnixStream>,
    /// Start of a line whose end has not arrived yet.
    pub(crate) rbuf: Vec<u8>,
    /// The custom gestures.
    pub(crate) gestures: Gestures,
}

impl Link {
    fn new(client: Option<UnixStream>) -> Self {
        Self {
            client,
            ..Self::default()
        }
    }

    /// Reads what the overlay sent while there is no touchscreen.
    fn read(&mut self) {
        let mut buf = [0u8; 256];
        match self.client.as_mut().map(|c| c.read(&mut buf)) {
            Some(Ok(n)) if n > 0 => {
                for line in take_lines(&mut self.rbuf, &buf[..n]) {
                    // Nothing can be opened now, but the gestures count from the start.
                    if let Ok(ToDaemon::Gestures(g)) = line.parse() {
                        self.gestures = g;
                    }
                }
            }
            Some(_) => *self = Self::default(),
            None => {}
        }
    }
}

fn pollfd(fd: RawFd) -> libc::pollfd {
    libc::pollfd {
        fd,
        events: libc::POLLIN,
        revents: 0,
    }
}

/// `poll` with retry on EINTR. `timeout_ms` < 0 waits indefinitely.
fn poll(fds: &mut [libc::pollfd], timeout_ms: i32) -> io::Result<()> {
    loop {
        if unsafe { libc::poll(fds.as_mut_ptr(), fds.len() as libc::nfds_t, timeout_ms) } >= 0 {
            return Ok(());
        }
        let e = io::Error::last_os_error();
        if e.kind() != ErrorKind::Interrupted {
            return Err(e);
        }
    }
}

/// Waits for a matching touchscreen. Meanwhile overlay connections are accepted and
/// disconnects noticed, so the overlay is already connected when the device
/// shows up.
pub(crate) fn wait_for_device(
    filter: Option<&Filter>,
    device_cfg: Option<&str>,
    listener: &UnixListener,
    link: &mut Link,
) -> io::Result<(PathBuf, Device)> {
    let mut warned = false;
    loop {
        let mut found = find_devices(filter);
        if !found.is_empty() {
            if found.len() > 1 {
                let names: Vec<&str> = found.iter().map(|(_, d)| d.name().unwrap_or("?")).collect();
                eprintln!(
                    "Multiple touch devices ({}), using the first. Pick one with device = \"...\".",
                    names.join(", ")
                );
            }
            return Ok(found.remove(0));
        }
        if !warned {
            eprintln!(
                "{} Waiting for a touchscreen …",
                not_found_error(device_cfg)
            );
            warned = true;
        }

        let deadline = Instant::now() + DEVICE_RETRY;
        while let Some(left) = deadline.checked_duration_since(Instant::now()) {
            let mut fds = [
                pollfd(listener.as_raw_fd()),
                pollfd(link.client.as_ref().map_or(-1, |c| c.as_raw_fd())),
            ];
            poll(&mut fds, left.as_millis() as i32 + 1)?;
            if fds[1].revents & (libc::POLLIN | libc::POLLHUP) != 0 {
                link.read();
            }
            if fds[0].revents & libc::POLLIN != 0 {
                if let Ok((s, _)) = listener.accept() {
                    *link = Link::new(prepare_client(s));
                }
            }
        }
    }
}

/// Serves a touchscreen until it is disconnected (`Ok`). An error is fatal.
pub(crate) fn serve(
    file: &mut ConfigFile,
    mut dev: Device,
    listener: &UnixListener,
    link: &mut Link,
) -> io::Result<()> {
    let abs = dev.get_abs_state()?;
    let (ax, ay) = (abs[POS_X as usize], abs[POS_Y as usize]);
    let nslots = (abs[SLOT as usize].maximum + 1).max(1) as usize;
    let cur = abs[SLOT as usize].value.clamp(0, nslots as i32 - 1) as usize;
    let geo = Geo {
        x: (ax.minimum, ax.maximum),
        y: (ay.minimum, ay.maximum),
        rotate: file.cfg.rotate,
    };

    let vdev = build_virtual(&dev)?;
    let make: MakeMirror<_> = Box::new(move |output: &str| build_mirror(output, nslots));
    set_nonblocking(dev.as_raw_fd())?;
    dev.grab()?; // from here on only this program sees the original events

    let mut d = Router::new(
        file.cfg.clone(),
        geo,
        vdev,
        MirrorDevices::new(make),
        nslots,
        cur,
        std::mem::take(link),
    );

    let lost = loop {
        let mut fds = [
            pollfd(dev.as_raw_fd()),
            pollfd(listener.as_raw_fd()),
            pollfd(d.client.as_ref().map_or(-1, |c| c.as_raw_fd())), // -1: ignored
        ];
        let timeout = d.next_deadline().map_or(-1, |t| t.as_millis() as i32 + 1);
        poll(&mut fds, timeout)?;

        // Device unplugged: without this check poll reports the error endlessly (100 % CPU).
        if fds[0].revents & (libc::POLLERR | libc::POLLHUP | libc::POLLNVAL) != 0 {
            break io::Error::new(ErrorKind::BrokenPipe, "device reports an error");
        }
        if fds[0].revents & libc::POLLIN != 0 {
            match dev.fetch_events() {
                Ok(events) => {
                    for ev in events {
                        d.handle(ev)?;
                    }
                }
                Err(e) if e.kind() == ErrorKind::WouldBlock => {}
                Err(e) => break e,
            }
        }
        if fds[1].revents & libc::POLLIN != 0 {
            match listener.accept() {
                Ok((s, _)) => {
                    d.set_client(s);
                    d.emit()?;
                }
                Err(e) if e.kind() == ErrorKind::WouldBlock => {}
                Err(e) => return Err(e),
            }
        }
        if fds[2].revents & (libc::POLLIN | libc::POLLHUP) != 0 {
            d.read_client();
        }
        if d.wants_config() && file.refresh() {
            d.set_config(file.cfg.clone());
        }
        d.check_timeouts(Instant::now())?;
    };

    eprintln!("Touch device disconnected ({lost}).");
    // Whatever the fingers were doing ends: an open overlay closes, a panel that was being
    // pulled in goes back.
    d.reset();
    *link = d.into_link();
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    #[test]
    fn gestures_sent_without_a_touchscreen_are_kept() {
        let (a, mut overlay) = UnixStream::pair().unwrap();
        let mut link = Link::new(prepare_client(a));
        // In pieces, and longer than one read.
        let line = format!(
            "gestures 60{}\n",
            " swipe,3,left,right,0.1500,500,0.0000".repeat(9)
        );
        let (first, rest) = line.split_at(100);
        overlay.write_all(first.as_bytes()).unwrap();
        link.read();
        assert!(link.gestures.shapes.is_empty());
        overlay.write_all(rest.as_bytes()).unwrap();
        link.read();
        assert_eq!(link.gestures.shapes.len(), 9);
        // The overlay is gone: so are its gestures.
        drop(overlay);
        link.read();
        assert!(link.client.is_none() && link.gestures.shapes.is_empty());
    }
}
