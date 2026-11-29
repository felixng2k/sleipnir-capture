use std::io;
use std::os::fd::AsRawFd;
use std::time::{Duration, Instant};

use x11rb::connection::Connection;
use x11rb::protocol::Event;
use x11rb::rust_connection::RustConnection;

use super::Result;

pub fn deadline() -> Instant {
    Instant::now() + Duration::from_secs(60)
}

pub fn next_event(conn: &RustConnection, deadline: Option<Instant>) -> Result<Option<Event>> {
    let Some(deadline) = deadline else {
        return Ok(Some(conn.wait_for_event()?));
    };
    let mut fd = libc::pollfd {
        fd: conn.stream().as_raw_fd(),
        events: libc::POLLIN,
        revents: 0,
    };
    loop {
        if Instant::now() >= deadline {
            return Ok(None);
        }
        if let Some(event) = conn.poll_for_event()? {
            return Ok(Some(event));
        }
        let milliseconds = deadline
            .saturating_duration_since(Instant::now())
            .as_millis() as i32
            + 1;
        // The X11 connection owns the descriptor throughout the wait.
        if unsafe { libc::poll(&mut fd, 1, milliseconds) } < 0 {
            let error = io::Error::last_os_error();
            if error.kind() != io::ErrorKind::Interrupted {
                return Err(error.into());
            }
        }
    }
}

pub fn trim() {
    // Only glibc exposes malloc_trim. Other allocators still receive the drops.
    #[cfg(target_env = "gnu")]
    unsafe {
        libc::malloc_trim(0);
    }
}
