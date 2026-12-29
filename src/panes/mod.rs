pub mod cava;
pub mod clock;
pub mod fastfetch;
pub mod pipes;

/// Outcome of polling `STDIN_FILENO` with `libc::poll`, catching PTY closure (`POLLHUP`/`POLLERR`)
/// immediately without entering `crossterm::event::poll()`'s closed-PTY busy-spin on Linux `mio`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StdinPoll {
    Ready,
    Timeout,
    Interrupted,
    Closed,
}

#[must_use]
#[allow(unsafe_code, clippy::cast_possible_truncation)]
pub fn poll_stdin(timeout_ms: u64) -> StdinPoll {
    let clamped = i32::try_from(timeout_ms.min(i32::MAX as u64)).unwrap_or(i32::MAX);
    let mut pfd = libc::pollfd {
        fd: libc::STDIN_FILENO,
        events: libc::POLLIN,
        revents: 0,
    };
    // SAFETY: `pfd` is a valid initialized `pollfd` struct with `nfds = 1`.
    let rc = unsafe { libc::poll(&raw mut pfd, 1, clamped) };
    if rc < 0 {
        let err = std::io::Error::last_os_error();
        if err.kind() == std::io::ErrorKind::Interrupted {
            return StdinPoll::Interrupted;
        }
        return StdinPoll::Closed;
    }
    if rc == 0 {
        return StdinPoll::Timeout;
    }
    if (pfd.revents & (libc::POLLHUP | libc::POLLERR | libc::POLLNVAL)) != 0 {
        return StdinPoll::Closed;
    }
    if (pfd.revents & libc::POLLIN) != 0 {
        return StdinPoll::Ready;
    }
    StdinPoll::Timeout
}
