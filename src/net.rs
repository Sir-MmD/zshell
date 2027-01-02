//! The way to a server: straight, through a proxy, or over other SSH servers.

use crate::link::{Field, Outlet, Question};
use crate::secrets;
use crate::ssh::{self, Family, Fault, Server, Talk, Typed};
use std::net::SocketAddr;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::net::{TcpSocket, TcpStream};
use zeroize::Zeroizing;

pub trait Stream: AsyncRead + AsyncWrite + Unpin + Send {}
impl<T: AsyncRead + AsyncWrite + Unpin + Send> Stream for T {}
pub type Wire = Box<dyn Stream>;

#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub enum Kind { Socks4, Socks4a, #[default] Socks5, Http, Passthrough, Jump }

/// The kinds with their names and usual ports.
pub const KINDS: [(&str, Kind, u16); 6] = [
    ("SOCKS4", Kind::Socks4, 1080), ("SOCKS4A", Kind::Socks4a, 1080), ("SOCKS5", Kind::Socks5, 1080), ("HTTP 1.1", Kind::Http, 3128),
    ("SSH Passthrough", Kind::Passthrough, 22), ("Jump Host", Kind::Jump, 22),
];

/// The kind with this name.
pub fn kind(name: &str) -> Kind { KINDS.iter().find(|(n, ..)| *n == name).map_or(Kind::Socks5, |k| k.1) }

#[derive(Debug, Clone, PartialEq, Default)]
pub struct Proxy {
    pub name: String,
    /// Where its password is filed.
    pub uid: String,
    pub kind: Kind,
    pub host: String,
    pub port: u16,
    pub user: String,
}

#[derive(Debug, Clone, Default)]
pub struct Way {
    pub family: Family,
    pub tcp_keep_alive: bool,
    pub group_packets: bool,
    /// The last thing before the server, behind the SSH servers.
    pub proxy: Option<Proxy>,
    /// SSH servers on the way, the one reached first in front.
    pub through: Vec<ssh::Plan>,
}

/// A way with its SSH servers connected and its password known. It can open several lines.
pub struct Road {
    way: Way,
    hops: Vec<Arc<Server>>,
    secret: Option<Zeroizing<String>>,
    talk: Talk,
}

/// The addresses at both ends of a line, where they are known.
#[derive(Default, Clone)]
pub struct Ends {
    pub here: String,
    pub there: Option<std::net::IpAddr>,
}

impl Road {
    pub async fn build(way: Way, talk: &Talk, out: &Outlet, typed: &Arc<Mutex<Typed>>) -> Result<Road, Fault> {
        let hops = ssh::hops(&way.through, talk, out, typed).await?;
        let secret = proxy_secret(way.proxy.as_ref(), talk, out, typed).await?;
        Ok(Road { way, hops, secret, talk: talk.clone() })
    }

    pub async fn open(&self, host: &str, port: u16) -> Result<(Wire, Ends), Fault> {
        if let Some(server) = self.hops.last() {
            let secret = self.secret.as_deref().map(String::as_str);
            return Ok((Box::new(over(server, self.way.proxy.as_ref(), secret, host, port).await?), Ends::default()));
        }
        let (line, ends) = self.tcp(host, port).await?;
        Ok((Box::new(line), ends))
    }

    /// Whether lines start on this computer.
    pub fn is_direct(&self) -> bool { self.hops.is_empty() }

    pub async fn tcp(&self, host: &str, port: u16) -> Result<(TcpStream, Ends), Fault> {
        tcp(&self.way, self.secret.as_deref().map(String::as_str), host, port, &self.talk, None).await
    }

    pub fn describe(&self) -> String { describe(self.way.proxy.as_ref(), &self.way.through) }
}

/// The way to a server in words.
pub fn describe(proxy: Option<&Proxy>, through: &[ssh::Plan]) -> String {
    // What a jump host goes through itself comes right before it.
    let named = |p: &Proxy| format!("the proxy {}", p.name);
    let hops = through.iter().flat_map(|h| h.proxy.as_ref().map(named).into_iter().chain([h.name.clone()]));
    let all: Vec<String> = hops.chain(proxy.map(named)).collect();
    if all.is_empty() { "Direct".into() } else { all.join(", then ") }
}

/// Opens a line to `host` from an SSH server on the way, through the proxy behind it if there is one.
pub async fn over(server: &Server, proxy: Option<&Proxy>, secret: Option<&str>, host: &str, port: u16) -> Result<russh::ChannelStream<russh::client::Msg>, Fault> {
    let (to, at) = proxy.map_or((host, port), |p| (p.host.as_str(), p.port));
    let line = server.channel_open_direct_tcpip(to, at as u32, "127.0.0.1", 0).await;
    let mut line = line.map_err(|_| Fault::Network(format!("Could not reach {to} from there.")))?.into_stream();
    if let Some(p) = proxy { ask(&mut line, p, secret, host, port).await? }
    Ok(line)
}

/// Proxies that did not take the last password. The next try asks for another one.
static REFUSED: Mutex<Vec<String>> = Mutex::new(vec![]);
const WRONG: &str = "The name or password of the proxy is wrong.";

/// Only the proxy's display name and endpoint belong in the connection log.
pub fn via(talk: &Talk, name: &str, host: &str, port: u16) {
    let endpoint = match host.parse::<std::net::IpAddr>() {
        Ok(ip) => SocketAddr::new(ip, port).to_string(),
        Err(_) => format!("{host}:{port}"),
    };
    talk(&format!("Connecting via {name:?} ({endpoint})..."));
}

/// Announce the proxy before it can ask for a password or fail to connect.
pub async fn proxy_secret(proxy: Option<&Proxy>, talk: &Talk, out: &Outlet, typed: &Arc<Mutex<Typed>>) -> Result<Option<Zeroizing<String>>, Fault> {
    let Some(proxy) = proxy else { return Ok(None) };
    via(talk, &proxy.name, &proxy.host, proxy.port);
    if proxy.user.is_empty() || matches!(proxy.kind, Kind::Socks4 | Kind::Socks4a) { return Ok(None) }
    let memory = format!("proxy {}", proxy.uid);
    let refused = REFUSED.lock().unwrap().contains(&proxy.uid);
    if !refused && let Some(known) = typed.lock().unwrap().known(&memory) { return Ok(Some(known)) }
    let saved = if refused { None } else { secrets::look_up(&proxy.uid, secrets::PASSWORD, out).await };
    let password = match saved {
        Some(p) => p,
        None => {
            let fields = vec![Field { label: "Password".into(), value: String::new(), secret: true }];
            let question = Question::Fields { title: "Proxy Password".into(), note: format!("{}The password of {} at the proxy {}.", if refused { "The proxy did not accept the last one. " } else { "" }, proxy.user, proxy.name), fields };
            let typed = out.ask(question).await.ok_or(Fault::Cancelled)?.texts.into_iter().next().unwrap_or_default();
            REFUSED.lock().unwrap().retain(|u| *u != proxy.uid);
            typed
        }
    };
    typed.lock().unwrap().learn(&memory, &password);
    Ok(Some(password))
}

/// Opens a line to `host`, through the proxy if there is one.
pub async fn tcp(way: &Way, secret: Option<&str>, host: &str, port: u16, talk: &Talk, hop: Option<&str>) -> Result<(TcpStream, Ends), Fault> {
    let Some(proxy) = &way.proxy else {
        let stream = dial(way, host, port, talk, hop).await?;
        let ip = |a: std::io::Result<SocketAddr>| a.map(|a| a.ip().to_canonical()).ok();
        let ends = Ends { here: ip(stream.local_addr()).map(|a| a.to_string()).unwrap_or_default(), there: ip(stream.peer_addr()) };
        return Ok((stream, ends));
    };
    let at = |e: Fault| Fault::Network(format!("The proxy {} cannot be used. {}", proxy.name, e.text()));
    let mut stream = dial(way, &proxy.host, proxy.port, talk, Some(&proxy.name)).await.map_err(at)?;
    let here = stream.local_addr().map(|a| a.ip().to_canonical().to_string()).unwrap_or_default();
    ask(&mut stream, proxy, secret, host, port).await?;
    Ok((stream, Ends { here, there: None }))
}

/// Asks a proxy for a line to `host`, and gives it 30 seconds.
async fn ask<S: Stream>(stream: &mut S, proxy: &Proxy, secret: Option<&str>, host: &str, port: u16) -> Result<(), Fault> {
    let work = pass(stream, proxy, secret.unwrap_or_default(), host, port);
    match tokio::time::timeout(Duration::from_secs(30), work).await {
        Ok(Ok(())) => Ok(()),
        Ok(Err(e)) => {
            if e == WRONG { REFUSED.lock().unwrap().push(proxy.uid.clone()) }
            Err(Fault::Network(format!("The proxy {} says no. {e}", proxy.name)))
        }
        Err(_) => Err(Fault::Network(format!("The proxy {} did not answer in time.", proxy.name))),
    }
}

/// Asks a proxy for a line to `host`.
async fn pass<S: Stream>(s: &mut S, proxy: &Proxy, secret: &str, host: &str, port: u16) -> Result<(), String> {
    let cut = |e: std::io::Error| match e.kind() { std::io::ErrorKind::UnexpectedEof => "It closed the connection.".to_string(), _ => format!("{e}.") };
    let [high, low] = port.to_be_bytes();
    match proxy.kind {
        Kind::Socks4 | Kind::Socks4a => {
            let ip = if proxy.kind == Kind::Socks4a && host.parse::<std::net::Ipv4Addr>().is_err() {
                [0, 0, 0, 1]
            } else {
                let mut found = tokio::net::lookup_host((host, port)).await.map_err(|_| format!("No address was found for {host}."))?;
                found.find_map(|a| match a { SocketAddr::V4(a) => Some(a.ip().octets()), _ => None }).ok_or("SOCKS4 only knows IPv4 addresses.")?
            };
            let mut ask = vec![4, 1, high, low];
            ask.extend(ip);
            ask.extend(proxy.user.as_bytes());
            ask.push(0);
            if ip == [0, 0, 0, 1] { ask.extend(host.as_bytes()); ask.push(0) }
            s.write_all(&ask).await.map_err(cut)?;
            let mut answer = [0; 8];
            s.read_exact(&mut answer).await.map_err(cut)?;
            match answer[1] {
                90 => Ok(()),
                92 | 93 => Err("It wants to know who you are.".into()),
                _ => Err(format!("It could not reach {host}.")),
            }
        }
        Kind::Socks5 => {
            let named = !proxy.user.is_empty();
            s.write_all(if named { &[5, 2, 0, 2] } else { &[5, 1, 0] }).await.map_err(cut)?;
            let mut two = [0; 2];
            s.read_exact(&mut two).await.map_err(cut)?;
            match two {
                [5, 0] => {}
                [5, 2] if named => {
                    let part = |t: &str| -> Result<Vec<u8>, String> { Ok([&[u8::try_from(t.len()).map_err(|_| "The name or password is too long.")?], t.as_bytes()].concat()) };
                    s.write_all(&[vec![1], part(&proxy.user)?, part(secret)?].concat()).await.map_err(cut)?;
                    s.read_exact(&mut two).await.map_err(cut)?;
                    if two[1] != 0 { return Err(WRONG.into()) }
                }
                [5, _] => return Err("It wants another way to sign in.".into()),
                _ => return Err("It does not speak SOCKS5.".into()),
            }
            let mut ask = vec![5, 1, 0];
            match host.parse::<std::net::IpAddr>() {
                Ok(std::net::IpAddr::V4(a)) => { ask.push(1); ask.extend(a.octets()) }
                Ok(std::net::IpAddr::V6(a)) => { ask.push(4); ask.extend(a.octets()) }
                Err(_) => { ask.extend([3, u8::try_from(host.len()).map_err(|_| "The host name is too long.")?]); ask.extend(host.as_bytes()) }
            }
            ask.extend([high, low]);
            s.write_all(&ask).await.map_err(cut)?;
            let mut head = [0; 4];
            s.read_exact(&mut head).await.map_err(cut)?;
            if head[1] != 0 {
                return Err(match head[1] {
                    2 => "Its rules do not allow this.".into(),
                    3 | 4 => format!("It could not reach {host}."),
                    5 => "The connection was refused.".into(),
                    6 => "The server did not answer in time.".into(),
                    n => format!("Error {n}."),
                });
            }
            let rest = match head[3] { 1 => 4, 4 => 16, _ => s.read_u8().await.map_err(cut)? as usize } + 2;
            s.read_exact(&mut vec![0; rest]).await.map_err(cut)?;
            Ok(())
        }
        Kind::Http => {
            let place = if host.contains(':') { format!("[{host}]:{port}") } else { format!("{host}:{port}") };
            let who = if proxy.user.is_empty() { String::new() } else { format!("Proxy-Authorization: Basic {}\r\n", base64(format!("{}:{secret}", proxy.user).as_bytes())) };
            s.write_all(format!("CONNECT {place} HTTP/1.1\r\nHost: {place}\r\n{who}\r\n").as_bytes()).await.map_err(cut)?;
            // Byte by byte: what follows the answer belongs to the server behind the proxy.
            let mut answer = vec![];
            while !answer.ends_with(b"\r\n\r\n") {
                answer.push(s.read_u8().await.map_err(cut)?);
                if answer.len() > 32_768 { return Err("It does not speak HTTP.".into()) }
            }
            let line = String::from_utf8_lossy(&answer).lines().next().unwrap_or_default().to_string();
            match line.split(' ').nth(1).unwrap_or_default() {
                n if n.starts_with('2') && line.starts_with("HTTP/") => Ok(()),
                "407" => Err(WRONG.into()),
                _ => Err(format!("{}.", line.split_once(' ').map_or(line.as_str(), |l| l.1))),
            }
        }
        // These are SSH servers, which `plan` puts in their place.
        Kind::Passthrough | Kind::Jump => Err("It is no proxy of this kind.".into()),
    }
}

pub fn base64(data: &[u8]) -> String {
    use base64::Engine;
    base64::engine::general_purpose::STANDARD.encode(data)
}

/// Opens a line without any proxy.
async fn dial(way: &Way, host: &str, port: u16, talk: &Talk, via: Option<&str>) -> Result<TcpStream, Fault> {
    let found = tokio::net::lookup_host((host, port)).await;
    let addresses: Vec<_> = found
        .map_err(|_| Fault::Network(format!("No address was found for {host}.")))?
        .filter(|a| match way.family { Family::Any => true, Family::V4 => a.is_ipv4(), Family::V6 => a.is_ipv6() })
        .collect();
    let mut problem = Fault::Network(format!("{host} has no address of the chosen family."));
    // Use the actual attempts, including DNS fallback. A jump host resolves its own targets.
    let resolved = via.filter(|_| host.parse::<std::net::IpAddr>().is_err());
    for address in addresses {
        if let Some(name) = resolved { talk(&format!("Trying {name:?} at {address}...")); }
        let attempt = async {
            let socket = if address.is_ipv4() { TcpSocket::new_v4()? } else { TcpSocket::new_v6()? };
            socket.set_keepalive(way.tcp_keep_alive)?;
            let stream = socket.connect(address).await?;
            stream.set_nodelay(!way.group_packets)?;
            Ok::<_, std::io::Error>(stream)
        };
        match tokio::time::timeout(Duration::from_secs(15), attempt).await {
            Ok(Ok(stream)) => return Ok(stream),
            Ok(Err(e)) => problem = Fault::Network(ssh::io_text(&e)),
            Err(_) => problem = Fault::Network("The server did not answer in time.".into()),
        }
    }
    Err(problem)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn proxy_endpoint_quotes_the_name_and_brackets_ipv6() {
        let log: Talk = Arc::new(|line| assert_eq!(line, "Connecting via \"Office \\\"East\\\"\" ([2001:db8::1]:1080)..."));
        via(&log, "Office \"East\"", "2001:db8::1", 1080);
    }

    /// Plays a proxy: expects `asked` and answers with `answer`, step by step.
    async fn talk(proxy: Proxy, host: &str, steps: Vec<(Vec<u8>, Vec<u8>)>) -> Result<(), String> {
        let (mut near, mut far) = tokio::io::duplex(4096);
        let server = tokio::spawn(async move {
            for (asked, answer) in steps {
                let mut got = vec![0; asked.len()];
                far.read_exact(&mut got).await.unwrap();
                assert_eq!(got, asked);
                far.write_all(&answer).await.unwrap();
            }
            far
        });
        let done = pass(&mut near, &proxy, "pw", host, 22).await;
        server.await.unwrap();
        done
    }

    #[tokio::test]
    async fn proxies_are_asked_the_right_way() {
        let p = |kind, user: &str| Proxy { kind, user: user.into(), ..Default::default() };
        talk(p(Kind::Socks4a, "me"), "far", vec![(b"\x04\x01\0\x16\0\0\0\x01me\0far\0".to_vec(), vec![0, 90, 0, 0, 0, 0, 0, 0])]).await.unwrap();
        talk(p(Kind::Socks4, ""), "10.0.0.7", vec![(b"\x04\x01\0\x16\x0a\0\0\x07\0".to_vec(), vec![0, 90, 0, 0, 0, 0, 0, 0])]).await.unwrap();
        let ok = b"\x05\0\0\x01\0\0\0\0\0\0".to_vec();
        talk(p(Kind::Socks5, ""), "far", vec![(vec![5, 1, 0], vec![5, 0]), (b"\x05\x01\0\x03\x03far\0\x16".to_vec(), ok.clone())]).await.unwrap();
        let signed = vec![(vec![5, 2, 0, 2], vec![5, 2]), (b"\x01\x02me\x02pw".to_vec(), vec![1, 1])];
        assert!(talk(p(Kind::Socks5, "me"), "far", signed).await.unwrap_err().contains("password"));
        let ask = b"CONNECT far:22 HTTP/1.1\r\nHost: far:22\r\nProxy-Authorization: Basic bWU6cHc=\r\n\r\n".to_vec();
        talk(p(Kind::Http, "me"), "far", vec![(ask.clone(), b"HTTP/1.1 200 OK\r\nX: y\r\n\r\n".to_vec())]).await.unwrap();
        assert_eq!(talk(p(Kind::Http, "me"), "far", vec![(ask, b"HTTP/1.0 403 Forbidden\r\n\r\n".to_vec())]).await.unwrap_err(), "403 Forbidden.");
        assert_eq!((base64(b"a"), base64(b"abc")), ("YQ==".into(), "YWJj".into()));
    }
}
