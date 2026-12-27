//! Tunnels: connections carried through an SSH session.

use std::fmt;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering::Relaxed};
use std::sync::{Arc, Mutex};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// A port here leads to an address the server can reach.
    Local,
    /// A port on the server leads to an address this computer can reach.
    Remote,
    /// A port here is a SOCKS proxy that goes out through the server.
    Socks,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Rule {
    pub kind: Kind,
    pub listen: (String, u16),
    pub target: (String, u16),
}

fn join((host, port): &(String, u16)) -> String {
    if host.contains(':') { format!("[{host}]:{port}") } else { format!("{host}:{port}") }
}

/// Reads "host:port" or just "port", which means this computer.
pub fn place(text: &str) -> Option<(String, u16)> {
    let text = text.trim();
    if let Ok(port) = text.parse() {
        return (port > 0).then(|| ("localhost".into(), port));
    }
    match crate::config::address(text)? {
        (None, host, Some(port)) => Some((host, port)),
        _ => None,
    }
}

impl Rule {
    /// Type, listening address and destination, for tables.
    pub fn cells(&self) -> [String; 3] {
        let kind = match self.kind { Kind::Local => "Local (Outgoing)", Kind::Remote => "Remote (Incoming)", Kind::Socks => "Dynamic (SOCKS4/5)" };
        [kind.into(), join(&self.listen), if self.kind == Kind::Socks { String::new() } else { join(&self.target) }]
    }
}

impl fmt::Display for Rule {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.kind {
            Kind::Local => write!(f, "Local: {} to {}", join(&self.listen), join(&self.target)),
            Kind::Remote => write!(f, "Remote: {} to {}", join(&self.listen), join(&self.target)),
            Kind::Socks => write!(f, "SOCKS: {}", join(&self.listen)),
        }
    }
}

impl std::str::FromStr for Rule {
    type Err = ();
    fn from_str(text: &str) -> Result<Rule, ()> {
        let (kind, rest) = text.split_once(": ").ok_or(())?;
        let (kind, listen, target) = match (kind, rest.split_once(" to ")) {
            ("Local", Some((l, t))) => (Kind::Local, l, place(t).ok_or(())?),
            ("Remote", Some((l, t))) => (Kind::Remote, l, place(t).ok_or(())?),
            ("SOCKS", None) => (Kind::Socks, rest, (String::new(), 0)),
            _ => return Err(()),
        };
        Ok(Rule { kind, listen: place(listen).ok_or(())?, target })
    }
}

/// A tunnel of an open session, with counters for the panel.
pub struct Live {
    pub rule: Rule,
    pub wanted: std::sync::atomic::AtomicBool,
    pub open: AtomicU32,
    pub bytes: AtomicU64,
    pub problem: Mutex<Option<String>>,
    /// Wants to hear about each connection.
    pub talk: Mutex<Option<crate::ssh::Talk>>,
}

impl std::fmt::Debug for Live {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result { write!(f, "Live({})", self.rule) }
}

impl Live {
    pub fn new(rule: Rule, wanted: bool) -> Arc<Live> {
        Arc::new(Live { rule, wanted: wanted.into(), open: 0.into(), bytes: 0.into(), problem: Mutex::new(None), talk: Mutex::new(None) })
    }
    pub fn set_problem(&self, text: Option<String>) {
        *self.problem.lock().unwrap() = text;
    }
    /// One line for the panel.
    pub fn status(&self) -> String {
        if let Some(problem) = &*self.problem.lock().unwrap() {
            return problem.clone();
        }
        let (open, bytes) = (self.open.load(Relaxed), self.bytes.load(Relaxed));
        match (open, bytes) {
            (0, 0) => "Waiting for a connection".into(),
            (0, b) => format!("{} carried", size(b)),
            (n, b) => format!("{n} open, {} carried", size(b)),
        }
    }

    /// Moves bytes both ways until both sides are done.
    pub async fn carry(&self, a: impl AsyncRead + AsyncWrite, b: impl AsyncRead + AsyncWrite) {
        self.open.fetch_add(1, Relaxed);
        // Counts down even when the session ends and this is dropped halfway.
        struct Open<'a>(&'a AtomicU32);
        impl Drop for Open<'_> {
            fn drop(&mut self) { self.0.fetch_sub(1, Relaxed); }
        }
        let _open = Open(&self.open);
        let say = |what: &str| if let Some(talk) = self.talk.lock().unwrap().clone() { talk(&format!("Tunnel {}: {what}.", self.rule)) };
        say("a connection opens");
        let ((ar, aw), (br, bw)) = (tokio::io::split(a), tokio::io::split(b));
        tokio::join!(self.pump(ar, bw), self.pump(br, aw));
        say("a connection closes");
    }

    async fn pump(&self, mut from: impl AsyncRead + Unpin, mut to: impl AsyncWrite + Unpin) {
        let mut buffer = vec![0; 32 * 1024];
        while let Ok(n @ 1..) = from.read(&mut buffer).await {
            if to.write_all(&buffer[..n]).await.is_err() {
                break;
            }
            self.bytes.fetch_add(n as u64, Relaxed);
        }
        let _ = to.shutdown().await;
    }
}

pub fn size(bytes: u64) -> String {
    match bytes {
        0..1000 => format!("{bytes} B"),
        1000..1_000_000 => format!("{:.1} kB", bytes as f64 / 1e3),
        1_000_000..1_000_000_000 => format!("{:.1} MB", bytes as f64 / 1e6),
        _ => format!("{:.2} GB", bytes as f64 / 1e9),
    }
}

/// Reads what a SOCKS client asks for: where to connect, and how to answer it.
pub async fn socks_request<S: AsyncRead + AsyncWrite + Unpin>(s: &mut S) -> std::io::Result<(String, u16, SocksReply)> {
    let bad = |t: &str| std::io::Error::new(std::io::ErrorKind::InvalidData, t.to_string());
    match s.read_u8().await? {
        5 => {
            let mut methods = vec![0; s.read_u8().await? as usize];
            s.read_exact(&mut methods).await?;
            if !methods.contains(&0) {
                s.write_all(&[5, 0xff]).await?;
                return Err(bad("the client wants a password"));
            }
            s.write_all(&[5, 0]).await?;
            let mut head = [0; 4];
            s.read_exact(&mut head).await?;
            let host = match head[3] {
                1 => { let mut a = [0; 4]; s.read_exact(&mut a).await?; std::net::Ipv4Addr::from(a).to_string() }
                4 => { let mut a = [0; 16]; s.read_exact(&mut a).await?; std::net::Ipv6Addr::from(a).to_string() }
                3 => {
                    let mut name = vec![0; s.read_u8().await? as usize];
                    s.read_exact(&mut name).await?;
                    String::from_utf8(name).map_err(|_| bad("the name is not text"))?
                }
                _ => return Err(bad("unknown kind of address")),
            };
            let port = s.read_u16().await?;
            if head[1] != 1 {
                s.write_all(&[5, 7, 0, 1, 0, 0, 0, 0, 0, 0]).await?;
                return Err(bad("only plain connections are supported"));
            }
            Ok((host, port, SocksReply::V5))
        }
        4 => {
            let command = s.read_u8().await?;
            let port = s.read_u16().await?;
            let mut a = [0; 4];
            s.read_exact(&mut a).await?;
            read_name(s).await?;
            // 0.0.0.x means a name follows (SOCKS 4a).
            let host = if a[..3] == [0, 0, 0] && a[3] != 0 { read_name(s).await? } else { std::net::Ipv4Addr::from(a).to_string() };
            if command != 1 {
                return Err(bad("only plain connections are supported"));
            }
            Ok((host, port, SocksReply::V4))
        }
        _ => Err(bad("this is not SOCKS")),
    }
}

async fn read_name<S: AsyncRead + Unpin>(s: &mut S) -> std::io::Result<String> {
    let mut out = Vec::new();
    loop {
        match s.read_u8().await? {
            0 => return Ok(String::from_utf8_lossy(&out).into_owned()),
            _ if out.len() > 255 => return Err(std::io::ErrorKind::InvalidData.into()),
            b => out.push(b),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum SocksReply { V4, V5 }

impl SocksReply {
    pub fn bytes(self, fine: bool) -> &'static [u8] {
        match (self, fine) {
            (SocksReply::V5, true) => &[5, 0, 0, 1, 0, 0, 0, 0, 0, 0],
            (SocksReply::V5, false) => &[5, 5, 0, 1, 0, 0, 0, 0, 0, 0],
            (SocksReply::V4, true) => &[0, 90, 0, 0, 0, 0, 0, 0],
            (SocksReply::V4, false) => &[0, 91, 0, 0, 0, 0, 0, 0],
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rules_as_text() {
        for text in ["Local: localhost:5432 to db:5432", "Remote: [::1]:9000 to localhost:3000", "SOCKS: 0.0.0.0:1080"] {
            assert_eq!(text.parse::<Rule>().unwrap().to_string(), text);
        }
        for text in ["", "Local: x", "Local: localhost:0 to a:1", "SOCKS: a:b", "Other: 1 to 2"] {
            assert!(text.parse::<Rule>().is_err(), "{text}");
        }
        assert_eq!(place("8080"), Some(("localhost".into(), 8080)));
        assert_eq!(place("me@host:1"), None);
    }

    #[tokio::test]
    async fn speaks_socks() {
        let (mut client, mut server) = tokio::io::duplex(256);
        client.write_all(b"\x05\x01\x00\x05\x01\x00\x03\x04host\x01\xbb").await.unwrap();
        assert_eq!(socks_request(&mut server).await.unwrap(), ("host".into(), 443, SocksReply::V5));
        let (mut client, mut server) = tokio::io::duplex(256);
        client.write_all(b"\x04\x01\x00\x50\x00\x00\x00\x01me\x00host\x00").await.unwrap();
        assert_eq!(socks_request(&mut server).await.unwrap(), ("host".into(), 80, SocksReply::V4));
    }
}
