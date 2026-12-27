//! The urgent byte an rlogin server asks for the size of the window with.

use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use tokio::io::Interest;
use tokio::io::unix::AsyncFd;

/// Watches a connection for urgent bytes.
pub struct Urgent(AsyncFd<OwnedFd>);

impl Urgent {
    pub fn watch(stream: &tokio::net::TcpStream) -> Option<Urgent> {
        // SAFETY: the copy is closed by its owner, and the stream is open during the call.
        let copy = unsafe { libc::fcntl(stream.as_raw_fd(), libc::F_DUPFD_CLOEXEC, 0) };
        #[cfg(target_os = "linux")]
        let what = Interest::PRIORITY;
        #[cfg(not(target_os = "linux"))]
        let what = Interest::READABLE;
        // SAFETY: the copy is open and belongs to nobody else, and the `AsyncFd` keeps it for as long as it is watched.
        (copy >= 0).then(|| unsafe { AsyncFd::register_with_interest(OwnedFd::from_raw_fd(copy), what) }.ok()).flatten().map(Urgent)
    }

    /// Whether the server has just asked.
    pub fn wanted(&self) -> bool {
        let mut byte = [0u8; 1];
        // SAFETY: the buffer is as long as it says, and the descriptor is open.
        let n = unsafe { libc::recv(self.0.get_ref().as_raw_fd(), byte.as_mut_ptr().cast(), 1, libc::MSG_OOB | libc::MSG_DONTWAIT) };
        n == 1 && byte[0] & 0x80 != 0
    }

    /// Until it is worth to look again.
    pub async fn again(&self) {
        #[cfg(target_os = "linux")]
        match self.0.ready(Interest::PRIORITY).await { Ok(mut r) => r.clear_ready(), Err(_) => std::future::pending().await }
        // Other systems do not tell, so it is a glance now and then.
        #[cfg(not(target_os = "linux"))]
        tokio::time::sleep(std::time::Duration::from_millis(200)).await
    }
}
