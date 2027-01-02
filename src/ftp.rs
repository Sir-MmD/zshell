//! FTP, plain or inside TLS, with a small pool of connections so that several files can move at once.

use crate::link::{Outlet, Question, Way as Ask};
use crate::net::{Road, Stream, Way};
use crate::remote::{Done, Entry, Kind, Names, Raw, io_text};
use crate::secrets;
use crate::ssh::{Fault, Talk, Typed};
use russh::keys::ssh_key::sha2::{Digest, Sha256};
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpListener;
use tokio::sync::{OwnedSemaphorePermit, Semaphore};
use tokio_rustls::TlsConnector;
use tokio_rustls::rustls::{self, ClientConfig, DigitallySignedStruct, SignatureScheme, pki_types::{CertificateDer, ServerName, UnixTime}};
use zeroize::Zeroizing;

#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub enum Tls { #[default] IfPossible, Always, Never }

/// How the lists of a server are read.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub enum System { #[default] Auto, Unix, Windows, Other }

#[derive(Debug, Clone, Default)]
pub struct Plan {
    pub name: String,
    pub uid: String,
    pub host: String,
    pub port: u16,
    /// Empty to ask.
    pub user: String,
    pub password: Option<Zeroizing<String>>,
    pub tls: Tls,
    /// Accepted certificates, one "host:port fingerprint" on each line.
    pub trusted: std::path::PathBuf,
    pub way: Way,
    /// The server waits for the connections of transfers, and not this side.
    pub passive: bool,
    pub system: System,
    /// Only one connection for everything.
    pub alone: bool,
}

/// Accepts what the system trusts, and certificates the user accepted.
#[derive(Debug)]
struct Checker {
    usual: Arc<rustls::client::WebPkiServerVerifier>,
    accepted: Mutex<Vec<String>>,
    /// The last one that was refused, and why.
    refused: Mutex<Option<(String, String)>>,
}

/// Why a certificate is not trusted, for people.
fn reason(e: &rustls::Error) -> String {
    use rustls::CertificateError as C;
    match e {
        rustls::Error::InvalidCertificate(c) => match c {
            C::UnknownIssuer => "It was not signed by anybody this computer trusts.".into(),
            C::Expired | C::ExpiredContext { .. } => "It has expired.".into(),
            C::NotValidYet | C::NotValidYetContext { .. } => "It is not valid yet.".into(),
            C::NotValidForName | C::NotValidForNameContext { .. } => "It was made for a server with another name.".into(),
            C::Other(o) if format!("{o:?}").contains("CaUsedAsEndEntity") => "The server signed this certificate itself, so nobody else vouches for it.".into(),
            c => format!("It could not be checked: {c:?}."),
        },
        e => format!("It could not be checked: {e}."),
    }
}

impl rustls::client::danger::ServerCertVerifier for Checker {
    fn verify_server_cert(
        &self, cert: &CertificateDer<'_>, between: &[CertificateDer<'_>], name: &ServerName<'_>, ocsp: &[u8], now: UnixTime,
    ) -> Result<rustls::client::danger::ServerCertVerified, rustls::Error> {
        let print = Sha256::digest(cert.as_ref()).iter().map(|b| format!("{b:02X}")).collect::<Vec<_>>().join(":");
        if self.accepted.lock().unwrap().contains(&print) {
            return Ok(rustls::client::danger::ServerCertVerified::assertion());
        }
        self.usual.verify_server_cert(cert, between, name, ocsp, now).inspect_err(|e| *self.refused.lock().unwrap() = Some((print, reason(e))))
    }
    fn verify_tls12_signature(&self, m: &[u8], c: &CertificateDer<'_>, d: &DigitallySignedStruct) -> Result<rustls::client::danger::HandshakeSignatureValid, rustls::Error> {
        self.usual.verify_tls12_signature(m, c, d)
    }
    fn verify_tls13_signature(&self, m: &[u8], c: &CertificateDer<'_>, d: &DigitallySignedStruct) -> Result<rustls::client::danger::HandshakeSignatureValid, rustls::Error> {
        self.usual.verify_tls13_signature(m, c, d)
    }
    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> { self.usual.supported_verify_schemes() }
}

/// One control connection.
struct Control {
    line: BufReader<Box<dyn Stream>>,
    /// The address of the server, if the line goes there directly, and of this computer.
    peer: Option<std::net::IpAddr>,
    here: String,
    secure: bool,
    /// The right to use a connection, where there may be only one.
    pass: Option<OwnedSemaphorePermit>,
}

/// An answer of the server: its number and its text.
type Reply = (u16, String);

fn lost(e: std::io::Error) -> String {
    match e.kind() {
        std::io::ErrorKind::UnexpectedEof | std::io::ErrorKind::ConnectionReset | std::io::ErrorKind::BrokenPipe => "The connection was lost.".into(),
        _ => io_text(e),
    }
}

/// The server's own words, without the number.
fn said(reply: &Reply) -> String { format!("{}.", reply.1.trim().trim_end_matches('.')) }

impl Control {
    async fn reply(&mut self) -> Done<Reply> {
        let work = async {
            let (mut code, mut text) = (None, String::new());
            loop {
                let mut line = Vec::new();
                // No honest answer has lines this long.
                if (&mut self.line).take(65_536).read_until(b'\n', &mut line).await.map_err(lost)? == 0 {
                    return Err("The server closed the connection.".to_string());
                }
                let line = String::from_utf8_lossy(&line).trim_end().to_string();
                let number = line.get(..3).and_then(|n| n.parse::<u16>().ok());
                let last = line.as_bytes().get(3) != Some(&b'-');
                if text.len() < 1_000_000 {
                    text.push_str(if number.is_some() { line.get(4..).unwrap_or_default() } else { &line });
                    text.push('\n');
                }
                code = code.or(number);
                match (code, number) {
                    (None, _) => return Err("The other side did not answer like an FTP server.".into()),
                    (Some(c), Some(n)) if c == n && last => return Ok((c, text)),
                    _ => {}
                }
            }
        };
        tokio::time::timeout(Duration::from_secs(60), work).await.map_err(|_| "The server did not answer in time.".to_string())?
    }

    async fn send(&mut self, command: &str, path: Option<&Raw>) -> Done<()> {
        let mut line = command.as_bytes().to_vec();
        if let Some(p) = path {
            line.push(b' ');
            line.extend(&p.0);
        }
        // A line break inside a name would start another command.
        if line.iter().any(|b| matches!(b, b'\r' | b'\n' | 0)) {
            return Err("FTP cannot handle this name.".into());
        }
        line.extend(b"\r\n");
        self.line.write_all(&line).await.map_err(lost)?;
        self.line.flush().await.map_err(lost)
    }

    async fn ask(&mut self, command: &str, path: Option<&Raw>) -> Done<Reply> {
        self.send(command, path).await?;
        self.reply().await
    }
}

pub struct Ftp {
    plan: Plan,
    tls: Arc<ClientConfig>,
    road: Road,
    idle: tokio::sync::Mutex<Vec<Control>>,
    /// What the server can do besides the basics.
    skills: Vec<String>,
    home: Raw,
    pub secure: bool,
    pub passive: AtomicBool,
    pub names: Names,
    gate: Option<Arc<Semaphore>>,
}

/// Connects and greets, with TLS if wanted. Not signed in yet.
async fn greet(plan: &Plan, road: &Road, tls: &Arc<ClientConfig>) -> Done<(Control, String)> {
    let (stream, ends) = road.open(&plan.host, plan.port).await.map_err(|f| f.text())?;
    let (peer, here) = (ends.there, ends.here);
    let mut c = Control { line: BufReader::new(stream), peer, here: here.clone(), secure: false, pass: None };
    let hello = c.reply().await?;
    if hello.0 != 220 {
        return Err(said(&hello));
    }
    if plan.tls != Tls::Never {
        let answer = c.ask("AUTH TLS", None).await?;
        if answer.0 == 234 {
            // Anything already received came without protection and must not count as part of the safe line.
            if !c.line.buffer().is_empty() {
                return Err("The server mixed plain text into the start of TLS.".into());
            }
            let stream = protect(tls, &plan.host, c.line.into_inner()).await?;
            c = Control { line: BufReader::new(stream), peer, here, secure: true, pass: None };
        } else if plan.tls == Tls::Always {
            return Err("The server does not offer TLS, which this session requires.".into());
        }
    }
    Ok((c, hello.1.trim().lines().last().unwrap_or_default().to_string()))
}

async fn protect(tls: &Arc<ClientConfig>, host: &str, stream: Box<dyn Stream>) -> Done<Box<dyn Stream>> {
    let name = ServerName::try_from(host.to_string()).map_err(|_| "This host name cannot be used with TLS.".to_string())?;
    let work = TlsConnector::from(tls.clone()).connect(name, stream);
    let done = tokio::time::timeout(Duration::from_secs(20), work).await.map_err(|_| "The server did not answer in time.".to_string())?;
    Ok(Box::new(done.map_err(|e| format!("TLS did not work: {e}."))?))
}

/// Signs in. The error tells if it was the password.
async fn enter(c: &mut Control, user: &str, password: &str) -> Result<(), (bool, String)> {
    let plain = |e: String| (false, e);
    let mut answer = c.ask("USER", Some(&user.into())).await.map_err(plain)?;
    if answer.0 == 331 {
        answer = c.ask("PASS", Some(&password.into())).await.map_err(plain)?;
    }
    if !matches!(answer.0, 230 | 202) {
        return Err((answer.0 == 530, said(&answer)));
    }
    if c.secure {
        let _ = c.ask("PBSZ 0", None).await.map_err(plain)?;
        let private = c.ask("PROT P", None).await.map_err(plain)?;
        if private.0 != 200 {
            return Err((false, "The server does not protect the files themselves.".into()));
        }
    }
    let _ = c.ask("TYPE I", None).await.map_err(plain)?;
    Ok(())
}

pub async fn connect(mut plan: Plan, talk: &Talk, out: &Outlet, typed: &Arc<Mutex<Typed>>) -> Result<Arc<Ftp>, Fault> {
    let road = Road::build(plan.way.clone(), talk, out, typed).await?;
    let text = |e: String| Fault::Network(e);
    let place = format!("{}:{}", plan.host, plan.port);
    let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
    let mut roots = rustls::RootCertStore::empty();
    roots.add_parsable_certificates(rustls_native_certs::load_native_certs().certs);
    let usual = rustls::client::WebPkiServerVerifier::builder_with_provider(Arc::new(roots), provider.clone()).build();
    let usual = usual.map_err(|_| Fault::Final("This system has no list of trusted certificates.".into()))?;
    let known = std::fs::read_to_string(&plan.trusted).unwrap_or_default();
    let on_file = known.lines().filter_map(|l| l.split_once(' ')).filter(|(p, _)| *p == place).map(|(_, f)| f.trim().to_string()).collect();
    let checker = Arc::new(Checker { usual, accepted: Mutex::new(on_file), refused: Mutex::default() });
    let tls = ClientConfig::builder_with_provider(provider).with_safe_default_protocol_versions().map_err(|e| Fault::Final(e.to_string()))?;
    let tls = Arc::new(tls.dangerous().with_custom_certificate_verifier(checker.clone()).with_no_client_auth());

    talk(&format!("Connecting to {place}..."));
    let (mut c, software) = match greet(&plan, &road, &tls).await {
        Ok(done) => done,
        Err(e) => {
            let Some((print, why)) = checker.refused.lock().unwrap().take() else { return Err(text(e)) };
            let known: Vec<String> = checker.accepted.lock().unwrap().clone();
            let question = Question::HostKey {
                host: place.clone(), kind: "TLS certificate".into(), print: print.clone(), md5: String::new(), art: why, before: known.first().cloned(),
            };
            let answer = out.ask(question).await.ok_or(Fault::Cancelled)?;
            checker.accepted.lock().unwrap().push(print.clone());
            if answer.keep {
                let old = std::fs::read_to_string(&plan.trusted).unwrap_or_default();
                let others: String = old.lines().filter(|l| l.split(' ').next() != Some(&place)).map(|l| format!("{l}\n")).collect();
                let _ = crate::store::write_file(&plan.trusted, &format!("{others}{place} {print}\n"));
            }
            greet(&plan, &road, &tls).await.map_err(text)?
        }
    };
    talk(if c.secure { "Connected, protected with TLS." } else { "Connected without protection. Passwords and files can be read on the way." });
    if plan.user.is_empty() {
        let question = Question::User { ssh: false, host: place.clone(), software: software.clone(), value: String::new() };
        let answer = out.ask(question).await.ok_or(Fault::Cancelled)?;
        plan.user = answer.texts.first().map(|t| t.trim().to_string()).unwrap_or_default();
        if answer.keep {
            out.tell(crate::link::News::User(plan.user.clone()));
        }
    }
    let mut saved = None;
    if plan.password.is_none() {
        plan.password = if plan.user == "anonymous" { Some(Zeroizing::new("guest@".into())) } else { secrets::look_up(&plan.uid, secrets::PASSWORD, out).await };
    }
    let mut note = String::new();
    loop {
        if let Some(password) = plan.password.clone() {
            match enter(&mut c, &plan.user, &password).await {
                Ok(()) => break,
                Err((true, e)) => {
                    talk(&e);
                    note = format!("The server did not accept this. {e}");
                    // Many servers hang up after a wrong password.
                    c = greet(&plan, &road, &tls).await.map_err(text)?.0;
                }
                Err((false, e)) => return Err(Fault::Final(e)),
            }
        }
        let question = Question::SignIn {
            ssh: false, host: place.clone(), user: plan.user.clone(), software: software.clone(), note: note.clone(),
            ways: vec![Ask::Password], first: Ask::Password, keys: vec![], key: 0,
        };
        let answer = out.ask(question).await.ok_or(Fault::Cancelled)?;
        plan.password = Some(answer.texts.into_iter().next().unwrap_or_default());
        saved = if answer.keep { plan.password.clone() } else { None };
    }
    if let Some(password) = saved.filter(|_| !plan.uid.is_empty()) {
        let (uid, name, out) = (plan.uid.clone(), plan.name.clone(), out.clone());
        tokio::spawn(async move {
            if let Err(e) = secrets::set(&uid, secrets::PASSWORD, &name, &password).await {
                out.tell(crate::link::News::Notice(format!("The password was not saved. {e}")));
            }
        });
    }
    talk(&format!("Signed in as {}.", plan.user));
    let skills = match c.ask("FEAT", None).await.map_err(text)? {
        (211, t) => t.lines().map(|l| l.trim().to_uppercase()).collect(),
        _ => Vec::new(),
    };
    if skills.iter().any(|s| s == "UTF8") {
        let _ = c.ask("OPTS UTF8 ON", None).await.map_err(text)?;
    }
    let home = c.ask("PWD", None).await.map_err(text)?;
    let home = quoted(&home.1).unwrap_or_else(|| "/".into());
    let secure = c.secure;
    let (passive, gate) = (AtomicBool::new(plan.passive), plan.alone.then(|| Arc::new(Semaphore::new(1))));
    Ok(Arc::new(Ftp { plan, tls, road, idle: tokio::sync::Mutex::new(vec![c]), skills, home: home.as_str().into(), secure, passive, names: Names::default(), gate }))
}

/// The path in an answer such as `257 "/home" is the current folder`. Quotes inside are doubled.
fn quoted(text: &str) -> Option<String> {
    let rest = &text[text.find('"')? + 1..];
    let mut out = String::new();
    let mut chars = rest.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '"' {
            if chars.peek() != Some(&'"') {
                return Some(out);
            }
            chars.next();
        }
        out.push(c);
    }
    None
}

impl Ftp {
    /// What let us in, to do it again after the connection was lost.
    pub fn password(&self) -> Option<Zeroizing<String>> { self.plan.password.clone() }

    fn can(&self, skill: &str) -> bool { self.skills.iter().any(|s| s.starts_with(skill)) }

    /// A free connection, or a new one.
    async fn take(&self) -> Done<Control> {
        let pass = match &self.gate { Some(g) => g.clone().acquire_owned().await.ok(), None => None };
        loop {
            let Some(mut c) = self.idle.lock().await.pop() else { break };
            // Servers hang up on connections that wait too long.
            if matches!(c.ask("NOOP", None).await, Ok((code, _)) if code < 400) {
                c.pass = pass;
                return Ok(c);
            }
        }
        let (mut c, _) = greet(&self.plan, &self.road, &self.tls).await?;
        // Never fall back to a line without protection when the first one had it.
        if self.secure && !c.secure {
            return Err("The server does not offer TLS any more.".into());
        }
        let password = self.plan.password.clone().unwrap_or_default();
        enter(&mut c, &self.plan.user, &password).await.map_err(|(_, e)| e)?;
        c.pass = pass;
        Ok(c)
    }

    async fn give(&self, mut c: Control) {
        let _pass = c.pass.take();
        self.idle.lock().await.push(c);
    }

    /// Whether everything goes over one connection, so that nothing can be read and written at once.
    pub fn is_alone(&self) -> bool { self.gate.is_some() }

    /// Any command, sent as it is while in this folder. The connection is not used again, as nobody knows what it did.
    pub async fn command(&self, text: &str, folder: &Raw) -> Done<String> {
        let mut c = self.take().await?;
        let _ = c.ask("CWD", Some(folder)).await?;
        let (code, words) = c.ask(text, None).await?;
        Ok(format!("{code} {}", words.trim_end()))
    }

    async fn ask(&self, command: &str, path: Option<&Raw>) -> Done<Reply> {
        let mut c = self.take().await?;
        let reply = c.ask(command, path).await?;
        self.give(c).await;
        Ok(reply)
    }

    pub async fn simple(&self, command: &str, path: &Raw) -> Done<()> {
        let reply = self.ask(command, Some(path)).await?;
        if reply.0 < 300 { Ok(()) } else { Err(said(&reply)) }
    }

    /// Waits for a call of the server, in active mode.
    async fn listen(&self, c: &mut Control) -> Done<TcpListener> {
        let listener = TcpListener::bind((c.here.as_str(), 0)).await.map_err(io_text)?;
        let port = listener.local_addr().map_err(io_text)?.port();
        let kind = if c.here.contains(':') { 2 } else { 1 };
        let mut answer = c.ask(&format!("EPRT |{kind}|{}|{port}|", c.here), None).await?;
        if answer.0 >= 300 && kind == 1 {
            answer = c.ask(&format!("PORT {},{},{}", c.here.replace('.', ","), port >> 8, port & 255), None).await?;
        }
        if answer.0 >= 300 { return Err(said(&answer)) }
        Ok(listener)
    }

    /// Starts a transfer with this command.
    async fn data(self: &Arc<Self>, command: &str, path: &Raw, from: u64) -> Done<Data> {
        let c = self.take().await?;
        self.data_on(c, command, path, from).await
    }

    async fn data_on(self: &Arc<Self>, mut c: Control, command: &str, path: &Raw, from: u64) -> Done<Data> {
        // A server can only call back when nothing stands between both computers.
        let listener = match (self.passive.load(Relaxed), c.peer) { (false, Some(_)) if self.plan.way.proxy.is_none() => Some(self.listen(&mut c).await?), _ => None };
        let mut port = None;
        let long = if listener.is_some() { (0, String::new()) } else { c.ask("EPSV", None).await? };
        if long.0 == 229 {
            port = long.1.split('|').nth(3).and_then(|p| p.parse::<u16>().ok());
        }
        if port.is_none() && listener.is_none() {
            let short = c.ask("PASV", None).await?;
            if short.0 != 227 {
                return Err(said(&short));
            }
            let digits: Vec<u16> = short.1.split(|ch: char| !ch.is_ascii_digit()).filter_map(|n| n.parse().ok()).collect();
            port = digits.windows(6).last().map(|w| w[4].wrapping_mul(256).wrapping_add(w[5]));
        }
        let port = port.filter(|p| *p > 0);
        if listener.is_none() && port.is_none() { return Err("The server gave no port for the transfer.".into()) }
        if from > 0 {
            let rest = c.ask(&format!("REST {from}"), None).await?;
            if rest.0 != 350 {
                return Err("The server cannot continue a file.".into());
            }
        }
        // Always to the server itself: the address in its answer could send us somewhere else.
        let host = c.peer.map_or(self.plan.host.clone(), |p| p.to_string());
        let stream = match (&listener, port) { (None, Some(port)) => Some(self.road.open(&host, port).await.map_err(|f| f.text())?.0), _ => None };
        c.send(command, (!path.0.is_empty()).then_some(path)).await?;
        let begun = c.reply().await?;
        if begun.0 >= 200 {
            let words = said(&begun);
            self.give(c).await;
            return Err(words);
        }
        let stream: Box<dyn Stream> = match (stream, listener) {
            (Some(s), _) => s,
            (None, Some(l)) => {
                let come = async { loop {
                    let (s, from) = l.accept().await.map_err(io_text)?;
                    // Anybody else could slip in a file of their own.
                    if Some(from.ip().to_canonical()) == c.peer { return Ok::<_, String>(s) }
                }};
                let late = "The server did not call back. Active mode does not work through most routers. Passive mode does.";
                Box::new(tokio::time::timeout(Duration::from_secs(20), come).await.map_err(|_| late.to_string())??)
            }
            _ => return Err("The server gave no port for the transfer.".into()),
        };
        let stream = if c.secure { protect(&self.tls, &self.plan.host, stream).await? } else { stream };
        Ok(Data { stream: Some(stream), control: Some(c), ftp: self.clone() })
    }

    pub async fn read(self: &Arc<Self>, path: &Raw, from: u64) -> Done<Data> { self.data("RETR", path, from).await }
    pub async fn write(self: &Arc<Self>, path: &Raw, from: u64) -> Done<Data> { self.data("STOR", path, from).await }

    pub async fn list(self: &Arc<Self>, path: &Raw) -> Done<Vec<Entry>> {
        let system = self.plan.system;
        let modern = system == System::Auto && (self.can("MLST") || self.can("MLSD"));
        let mut data = if modern { self.data("MLSD", path, 0).await? } else {
            // Asking for a path with spaces or a dash at its start does not work everywhere, so go there first.
            let mut c = self.take().await?;
            let there = c.ask("CWD", Some(path)).await?;
            if there.0 != 250 {
                return Err(said(&there));
            }
            // On this very connection: only it is in that folder.
            self.data_on(c, "LIST -a", &Raw::default(), 0).await?
        };
        let mut all = Vec::new();
        while let Some(piece) = data.next().await? {
            all.extend(piece);
            if all.len() > 256 << 20 {
                return Err("This list is too long.".into());
            }
        }
        let year = crate::clock::now().year as i64;
        let lines = all.split(|b| *b == b'\n').map(|l| l.strip_suffix(b"\r").unwrap_or(l));
        let found = lines.filter_map(|l| if modern { machine_line(l) } else { listed(system, l, year) });
        // A server must not be able to name files outside of the folder it was asked about.
        let mut found: Vec<Entry> = found.filter(|e| e.name.is_name()).collect();
        // The list does not tell where links lead. Those one can go into are folders.
        if found.iter().any(|e| e.kind == Kind::Link) {
            let mut c = self.take().await?;
            for e in found.iter_mut().filter(|e| e.kind == Kind::Link).take(100) {
                if c.ask("CWD", Some(&path.join(&e.name))).await?.0 == 250 { e.kind = Kind::LinkToFolder }
            }
            self.give(c).await;
        }
        Ok(found)
    }

    pub async fn real(self: &Arc<Self>, path: &Raw) -> Done<Raw> {
        let path = if path.0.starts_with(b"/") { path.clone() } else { self.home.join(path) };
        let mut c = self.take().await?;
        let there = c.ask("CWD", Some(&path)).await?;
        let place = c.ask("PWD", None).await?;
        self.give(c).await;
        if there.0 != 250 {
            return Err(said(&there));
        }
        Ok(quoted(&place.1).map(Raw::from).unwrap_or(path))
    }

    pub async fn home(self: &Arc<Self>) -> Done<Raw> { Ok(self.home.clone()) }

    pub async fn stat(self: &Arc<Self>, path: &Raw) -> Done<Option<Entry>> {
        if self.can("MLST") {
            let reply = self.ask("MLST", Some(path)).await?;
            let line = reply.1.lines().find(|l| l.contains('=') && l.contains(';')).map(str::trim_start);
            return Ok(line.filter(|_| reply.0 < 300).and_then(|l| machine_line(l.as_bytes())).map(|e| Entry { name: path.name(), ..e }));
        }
        let name = path.name();
        Ok(self.list(&path.parent()).await?.into_iter().find(|e| e.name == name))
    }

    pub async fn rename(&self, from: &Raw, to: &Raw) -> Done<()> {
        let mut c = self.take().await?;
        let mut reply = c.ask("RNFR", Some(from)).await?;
        if reply.0 == 350 {
            reply = c.ask("RNTO", Some(to)).await?;
        }
        self.give(c).await;
        if reply.0 < 300 { Ok(()) } else { Err(said(&reply)) }
    }

    pub async fn set_time(&self, path: &Raw, modified: i64) -> Done<()> {
        if !self.can("MFMT") {
            return Err("The server cannot do this.".into());
        }
        let (y, m, d) = civil(modified.div_euclid(86_400));
        let s = modified.rem_euclid(86_400);
        self.simple(&format!("MFMT {y:04}{m:02}{d:02}{:02}{:02}{:02}", s / 3600, s / 60 % 60, s % 60), path).await
    }
}

/// The open line of one transfer.
pub struct Data {
    stream: Option<Box<dyn Stream>>,
    control: Option<Control>,
    ftp: Arc<Ftp>,
}

impl Data {
    pub async fn next(&mut self) -> Done<Option<Vec<u8>>> {
        let Some(stream) = &mut self.stream else { return Ok(None) };
        let mut piece = Vec::with_capacity(65_536);
        match stream.read_buf(&mut piece).await {
            Ok(_) => {}
            // Many servers forget the polite end of TLS. The answer below tells if all went well.
            Err(e) if e.kind() == std::io::ErrorKind::UnexpectedEof => piece.clear(),
            Err(e) => return Err(lost(e)),
        }
        if !piece.is_empty() {
            return Ok(Some(piece));
        }
        self.finish().await?;
        Ok(None)
    }

    pub async fn put(&mut self, piece: &[u8]) -> Done<()> {
        let Some(stream) = &mut self.stream else { return Err("The connection was lost.".into()) };
        stream.write_all(piece).await.map_err(lost)
    }

    pub async fn finish(&mut self) -> Done<()> {
        // Keep the read half open until the server confirms the transfer. Closing a socket
        // with unread TLS records can reset it while the server is still reading our upload.
        let mut data = self.stream.take();
        if let Some(stream) = data.as_mut() {
            stream.flush().await.map_err(lost)?;
            let _ = stream.shutdown().await;
        }
        let Some(mut c) = self.control.take() else { return Ok(()) };
        let reply = c.reply().await?;
        drop(data);
        self.ftp.give(c).await;
        if reply.0 < 300 { Ok(()) } else { Err(said(&reply)) }
    }
}

/// "type=file;size=12;modify=20260102030405;UNIX.mode=0644; name"
fn machine_line(line: &[u8]) -> Option<Entry> {
    let gap = line.iter().position(|b| *b == b' ')?;
    let (facts, name) = (std::str::from_utf8(&line[..gap]).ok()?, &line[gap + 1..]);
    let mut e = Entry { name: Raw(name.to_vec()), kind: Kind::File, size: 0, modified: 0, mode: None, owner: String::new() };
    let (mut user, mut group) = (String::new(), String::new());
    for (key, value) in facts.split(';').filter_map(|f| f.split_once('=')) {
        match key.to_ascii_lowercase().as_str() {
            "type" => e.kind = match value.to_ascii_lowercase().as_str() {
                "dir" => Kind::Folder,
                "cdir" | "pdir" => return None,
                "file" => Kind::File,
                t if t.starts_with("os.unix=slink") || t.starts_with("os.unix=symlink") => Kind::Link,
                _ => Kind::Other,
            },
            "size" => e.size = value.parse().unwrap_or_default(),
            "modify" => e.modified = moment(value).unwrap_or_default(),
            "unix.mode" => e.mode = u32::from_str_radix(value, 8).ok().map(|m| m & 0o7777),
            "unix.ownername" => user = value.into(),
            "unix.owner" | "unix.uid" if user.is_empty() => user = value.into(),
            "unix.groupname" => group = value.into(),
            "unix.group" | "unix.gid" if group.is_empty() => group = value.into(),
            _ => {}
        }
    }
    e.owner = format!("{user} {group}").trim().into();
    Some(e)
}

/// "20260102030405" as seconds since 1970.
fn moment(text: &str) -> Option<i64> {
    let n = |r: std::ops::Range<usize>| text.get(r)?.parse::<i64>().ok();
    Some(days(n(0..4)?, n(4..6)?, n(6..8)?) * 86_400 + n(8..10)? * 3600 + n(10..12)? * 60 + n(12..14)?)
}

/// Days since 1970 of a date, and back.
fn days(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let year = y - era * 400;
    let day = (153 * ((m + 9) % 12) + 2) / 5 + d - 1;
    era * 146_097 + year * 365 + year / 4 - year / 100 + day - 719_468
}
pub fn civil(z: i64) -> (i64, i64, i64) {
    let z = z + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let m = (mp + 2) % 12 + 1;
    (yoe + era * 400 + (m <= 2) as i64, m, doy - (153 * mp + 2) / 5 + 1)
}

/// A line of a list, from a server of this kind.
fn listed(system: System, line: &[u8], year: i64) -> Option<Entry> {
    let windows = line.first().is_some_and(u8::is_ascii_digit);
    match system {
        System::Unix if windows => None,
        System::Windows if !windows => None,
        // At least the names, wherever nobody knows the rest.
        System::Other => human_line(line, year).or_else(|| (!line.is_empty() && !line.starts_with(b"total ")).then(|| Entry {
            name: Raw(line.to_vec()), kind: Kind::File, size: 0, modified: 0, mode: None, owner: String::new(),
        })),
        _ => human_line(line, year),
    }
}

/// A line made for people: like `ls -l`, or like DIR on Windows servers.
pub fn human_line(line: &[u8], year: i64) -> Option<Entry> {
    // Splits off words, and keeps the name with all of its spaces.
    let word = |from: usize| {
        let start = from + line.get(from..)?.iter().position(|b| *b != b' ')?;
        let end = line[start..].iter().position(|b| *b == b' ').map_or(line.len(), |n| start + n);
        Some((std::str::from_utf8(&line[start..end]).ok()?, end))
    };
    let first = word(0)?.0;
    let months = ["jan", "feb", "mar", "apr", "may", "jun", "jul", "aug", "sep", "oct", "nov", "dec"];
    if first.as_bytes()[0].is_ascii_digit() {
        // "01-02-26  03:04PM  <DIR>  name"
        let (date, at) = word(0)?;
        let (time, at) = word(at)?;
        let (size, at) = word(at)?;
        let d: Vec<i64> = date.split('-').filter_map(|p| p.parse().ok()).collect();
        let [month, day, y] = d[..] else { return None };
        let y = if y < 70 { y + 2000 } else if y < 100 { y + 1900 } else { y };
        let (h, m) = time.get(..5)?.split_once(':')?;
        let h: i64 = h.parse().ok()?;
        let h = match (time.get(5..), h) { (Some("PM"), h) if h < 12 => h + 12, (Some("AM"), 12) => 0, (_, h) => h };
        let start = at + line[at..].iter().position(|b| *b != b' ')?;
        let folder = size == "<DIR>";
        return Some(Entry {
            name: Raw(line[start..].to_vec()), kind: if folder { Kind::Folder } else { Kind::File }, size: size.parse().unwrap_or_default(),
            modified: days(y, month, day) * 86_400 + h * 3600 + m.parse::<i64>().ok()? * 60, mode: None, owner: String::new(),
        });
    }
    if first.len() < 10 {
        return None;
    }
    let (_, at) = word(0)?;
    let (_, at) = word(at)?;
    let (user, at) = word(at)?;
    let (group, at) = word(at)?;
    let (size, at) = word(at)?;
    let (month, at) = word(at)?;
    let (day, at) = word(at)?;
    let (when, at) = word(at)?;
    let month = months.iter().position(|m| month.eq_ignore_ascii_case(m))? as i64 + 1;
    let day: i64 = day.parse().ok()?;
    let modified = match when.split_once(':') {
        Some((h, m)) => {
            // Without a year it is within the last twelve months.
            let seconds = h.parse::<i64>().ok()? * 3600 + m.parse::<i64>().ok()? * 60;
            let this = days(year, month, day) * 86_400 + seconds;
            if this > crate::clock::seconds() + 86_400 { days(year - 1, month, day) * 86_400 + seconds } else { this }
        }
        None => days(when.parse().ok()?, month, day) * 86_400,
    };
    let kind = match first.as_bytes()[0] { b'd' => Kind::Folder, b'-' => Kind::File, b'l' => Kind::Link, _ => Kind::Other };
    let mut name = line.get(at + 1..)?;
    if kind == Kind::Link && let Some(arrow) = name.windows(4).position(|w| w == b" -> ") {
        name = &name[..arrow];
    }
    let mode = first.as_bytes()[1..10].iter().fold(0, |m, b| m << 1 | (*b != b'-' && !b.is_ascii_uppercase()) as u32);
    Some(Entry { name: Raw(name.to_vec()), kind, size: size.parse().unwrap_or_default(), modified, mode: Some(mode), owner: format!("{user} {group}") })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lists_of_all_kinds() {
        let e = machine_line(b"type=file;size=12;modify=20260102030405;UNIX.mode=0644; my file.txt").unwrap();
        assert_eq!((e.name.to_string(), e.kind, e.size, e.mode), ("my file.txt".into(), Kind::File, 12, Some(0o644)));
        assert_eq!(e.modified, 1_767_323_045);
        assert!(machine_line(b"type=cdir;modify=20260102030405; /srv").is_none());
        let e = human_line(b"drwxr-xr-x   2 web  staff     4096 Mar  5  2021 two  words", 2026).unwrap();
        assert_eq!((e.name.to_string(), e.kind, e.mode, e.owner.as_str()), ("two  words".into(), Kind::Folder, Some(0o755), "web staff"));
        assert_eq!(e.modified, 1_614_902_400);
        let e = human_line(b"lrwxrwxrwx 1 a b 3 Jan 01 10:20 www -> srv", 2020).unwrap();
        assert_eq!((e.name.to_string(), e.kind), ("www".into(), Kind::Link));
        let e = human_line(b"01-31-26  02:05PM       <DIR>          New Folder", 2026).unwrap();
        assert_eq!((e.name.to_string(), e.kind, e.modified), ("New Folder".into(), Kind::Folder, 1_769_868_300));
        assert!(human_line(b"total 12", 2026).is_none());
        let windows = b"01-31-26  02:05PM       <DIR>          New Folder";
        assert!(listed(System::Unix, windows, 2026).is_none() && listed(System::Windows, windows, 2026).is_some());
        assert_eq!(listed(System::Other, b"just a name", 2026).unwrap().name.to_string(), "just a name");
        for day in [-1000, 0, 59, 60, 11_016, 20_000] {
            let (y, m, d) = civil(day);
            assert_eq!(days(y, m, d), day);
        }
        assert_eq!(quoted("\"/a \"\"b\"\"\" is here").as_deref(), Some("/a \"b\""));
    }
}
