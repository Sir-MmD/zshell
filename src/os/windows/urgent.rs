//! The urgent byte an rlogin server asks for the size of the window with.

use std::os::windows::io::AsRawSocket;
use std::time::Duration;
use windows_sys::Win32::Networking::WinSock::{MSG_OOB, SOCKET, recv};

/// Watches a connection for urgent bytes. It lives no longer than the connection.
pub struct Urgent(SOCKET);

impl Urgent {
    pub fn watch(stream: &tokio::net::TcpStream) -> Option<Urgent> { Some(Urgent(stream.as_raw_socket() as SOCKET)) }

    /// Whether the server has just asked.
    pub fn wanted(&self) -> bool {
        let mut byte = [0u8; 1];
        // SAFETY: the buffer is as long as it says. The socket never blocks, as tokio wants it.
        unsafe { recv(self.0, byte.as_mut_ptr(), 1, MSG_OOB) == 1 && byte[0] & 0x80 != 0 }
    }

    /// Windows does not wait for this, so it is a glance now and then.
    pub async fn again(&self) { tokio::time::sleep(Duration::from_millis(200)).await }
}
