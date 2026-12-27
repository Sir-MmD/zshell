//! The line between a script and this program: a pair of sockets, one of which the script inherits.

use std::os::fd::AsRawFd;
use std::os::unix::net::UnixStream;
use tokio::process::Command;

pub struct Bridge { ours: UnixStream, theirs: UnixStream }

impl Bridge {
    pub async fn new() -> std::io::Result<Bridge> {
        let (ours, theirs) = UnixStream::pair()?;
        ours.set_nonblocking(true)?;
        Ok(Bridge { ours, theirs })
    }

    /// Hands the other end to the program that is about to start.
    pub fn lend(&self, command: &mut Command) {
        let handle = self.theirs.as_raw_fd();
        command.env("ZSHELL_SCRIPT", handle.to_string());
        // SAFETY: only `fcntl` runs between fork and exec, which is allowed there.
        unsafe { command.pre_exec(move || if libc::fcntl(handle, libc::F_SETFD, 0) < 0 { Err(std::io::Error::last_os_error()) } else { Ok(()) }) };
    }

    /// The line, once the program runs.
    pub async fn open(self) -> std::io::Result<tokio::net::UnixStream> {
        drop(self.theirs);
        tokio::net::UnixStream::from_std(self.ours)
    }
}
