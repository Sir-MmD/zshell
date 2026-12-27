//! Windows of programs on the server, shown on this desktop.
//!
//! The server gets a made-up cookie. The real one is put in its place here, so it never leaves this computer.

use std::io::{Error, ErrorKind};
use std::path::PathBuf;
use std::sync::OnceLock;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::net::TcpStream;

pub const PROTOCOL: &str = "MIT-MAGIC-COOKIE-1";

/// What the servers get to know. The same for as long as the program runs.
fn cookie() -> &'static [u8; 16] {
    static COOKIE: OnceLock<[u8; 16]> = OnceLock::new();
    COOKIE.get_or_init(|| std::array::from_fn(|_| rand::random()))
}
pub fn cookie_text() -> String { cookie().iter().map(|b| format!("{b:02x}")).collect() }

/// "host:display.screen". Without a host the display is on this computer.
#[derive(Debug, Clone, PartialEq)]
pub struct Display { host: String, number: u16, pub screen: u32 }

impl Display {
    pub fn parse(text: &str) -> Option<Display> {
        let (host, rest) = text.trim().rsplit_once(':')?;
        let (number, screen) = rest.split_once('.').unwrap_or((rest, "0"));
        Some(Display { host: host.trim_end_matches(':').trim_start_matches("unix/").into(), number: number.parse().ok().filter(|n| *n < 59_000)?, screen: screen.parse().ok()? })
    }

    fn is_here(&self) -> bool { self.host.is_empty() || self.host == "unix" }

    /// The socket of a display on this computer. XQuartz has a place of its own, which is the whole name.
    #[cfg(unix)]
    fn socket(&self) -> Option<PathBuf> {
        if self.host.starts_with('/') { Some(format!("{}:{}", self.host, self.number).into()) }
        else { self.is_here().then(|| format!("/tmp/.X11-unix/X{}", self.number).into()) }
    }
}

/// The real cookie of a display, from the file of xauth.
fn real_cookie(display: &Display) -> Option<Vec<u8>> {
    let path = std::env::var_os("XAUTHORITY").map(PathBuf::from).unwrap_or_else(|| crate::store::home().join(".Xauthority"));
    find_cookie(&std::fs::read(path).ok()?, display.number)
}

fn find_cookie(file: &[u8], number: u16) -> Option<Vec<u8>> {
    let mut rest = file;
    // Each entry: the kind of address, then the address, the display, the protocol and the cookie, all with their length.
    while rest.len() > 2 {
        rest = &rest[2..];
        let mut parts = [&rest[..0]; 4];
        for part in &mut parts {
            let len = usize::from(u16::from_be_bytes([*rest.first()?, *rest.get(1)?]));
            *part = rest.get(2..2 + len)?;
            rest = &rest[2 + len..];
        }
        let [_, display, protocol, cookie] = parts;
        if protocol == PROTOCOL.as_bytes() && (display.is_empty() || display == number.to_string().as_bytes()) { return Some(cookie.to_vec()) }
    }
    None
}

/// Connects one window of the server with the display.
pub async fn carry(display: Display, mut far: impl AsyncRead + AsyncWrite + Unpin) -> std::io::Result<()> {
    let first = opening(&mut far, real_cookie(&display).as_deref()).await?;
    #[cfg(unix)]
    let socket = display.socket();
    #[cfg(not(unix))]
    let socket = None::<PathBuf>;
    if let Some(_socket) = socket {
        #[cfg(unix)]
        {
            let mut near = tokio::net::UnixStream::connect(_socket).await?;
            near.write_all(&first).await?;
            tokio::io::copy_bidirectional(&mut near, &mut far).await?;
        }
    } else {
        let host = if display.is_here() { "127.0.0.1" } else { &display.host };
        let mut near = TcpStream::connect((host, 6000 + display.number)).await?;
        near.set_nodelay(true)?;
        near.write_all(&first).await?;
        tokio::io::copy_bidirectional(&mut near, &mut far).await?;
    }
    Ok(())
}

/// Reads the first message of an X program, checks its cookie and puts the real one in.
async fn opening(far: &mut (impl AsyncRead + Unpin), real: Option<&[u8]>) -> std::io::Result<Vec<u8>> {
    let mut head = [0; 12];
    far.read_exact(&mut head).await?;
    let little = match head[0] { b'l' => true, b'B' => false, _ => return Err(Error::new(ErrorKind::InvalidData, "This is not an X11 program.")) };
    let number = |a: u8, b: u8| usize::from(if little { u16::from_le_bytes([a, b]) } else { u16::from_be_bytes([a, b]) });
    let (name, data) = (number(head[6], head[7]), number(head[8], head[9]));
    let full = |n: usize| n.next_multiple_of(4);
    if name > 256 || data > 256 { return Err(Error::new(ErrorKind::InvalidData, "The X11 program sent something odd.")) }
    let mut rest = vec![0; full(name) + full(data)];
    far.read_exact(&mut rest).await?;
    if &rest[..name] != PROTOCOL.as_bytes() || &rest[full(name)..full(name) + data] != cookie() {
        return Err(Error::new(ErrorKind::PermissionDenied, "The X11 program has no permission."));
    }
    // Without a cookie of its own, the display decides by the user, as Xwayland does.
    let (name, data) = match real { Some(c) => (PROTOCOL.as_bytes(), c), None => (&[][..], &[][..]) };
    let size = |n: usize| if little { (n as u16).to_le_bytes() } else { (n as u16).to_be_bytes() };
    head[6..8].copy_from_slice(&size(name.len()));
    head[8..10].copy_from_slice(&size(data.len()));
    let mut out = head.to_vec();
    for part in [name, data] {
        out.extend(part);
        out.resize(out.len().next_multiple_of(4), 0);
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn displays_and_cookies() {
        let d = |host: &str, number, screen| Some(Display { host: host.into(), number, screen });
        assert_eq!([Display::parse(":0"), Display::parse("localhost:10.1"), Display::parse("unix:1"), Display::parse("none")], [d("", 0, 0), d("localhost", 10, 1), d("unix", 1, 0), None]);
        let entry = |display: &str, cookie: &[u8]| {
            let mut e = vec![1, 0];
            for part in [&b"box"[..], display.as_bytes(), PROTOCOL.as_bytes(), cookie] { e.extend((part.len() as u16).to_be_bytes()); e.extend(part) }
            e
        };
        let file = [entry("1", b"one"), entry("0", b"zero")].concat();
        assert_eq!((find_cookie(&file, 0), find_cookie(&file, 2)), (Some(b"zero".to_vec()), None));
        assert_eq!(find_cookie(&file[..20], 0), None);
    }

    #[tokio::test]
    async fn the_real_cookie_takes_the_place() {
        let mut first = vec![b'l', 0, 11, 0, 0, 0, 18, 0, 16, 0, 0, 0];
        first.extend(PROTOCOL.as_bytes());
        first.extend([0, 0]);
        let mut wrong = first.clone();
        first.extend(cookie());
        wrong.extend([7; 16]);
        let out = opening(&mut &first[..], Some(b"secret cookie 16")).await.unwrap();
        assert_eq!((out.len(), &out[32..]), (48, &b"secret cookie 16"[..]));
        assert_eq!(opening(&mut &first[..], None).await.unwrap(), [b'l', 0, 11, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
        assert_eq!(opening(&mut &wrong[..], None).await.unwrap_err().kind(), ErrorKind::PermissionDenied);
    }
}
