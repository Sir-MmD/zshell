//! One SSH session: reaching the server, checking its key, signing in, the shell and its tunnels.

use crate::known::{self, Verdict};
use crate::link::{self, Details, Field, News, Outlet, Question, State, Way as Ask};
use crate::net::{self, Proxy, Way};
use crate::screen::{Screen, ToLink};
use crate::secrets;
use crate::tunnel::{self, Kind, Live, Rule};
use crate::x11::{self, Display};
use crate::{card, gss, os, trace};
use russh::client::{self, AuthResult, DisconnectReason, Handle, KeyboardInteractiveAuthResponse, Msg};
use russh::keys::agent::AgentIdentity;
use russh::keys::{HashAlg, PrivateKey, PrivateKeyWithHashAlg, PublicKey, PublicKeyOrCertificate, ssh_key};
use russh::{Channel, ChannelMsg, Disconnect, MethodKind, Pty, client::ChannelOpenHandle};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, Weak};
use std::time::{Duration, Instant};
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::mpsc::{UnboundedReceiver, unbounded_channel};
use zeroize::Zeroizing;

#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub enum Family {
    #[default]
    Any,
    V4,
    V6,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Method {
    Agent,
    Key,
    /// A key on a smart card.
    Card,
    Interactive,
    Password,
    Kerberos,
}

/// The server a passthrough connects to.
#[derive(Debug, Clone, PartialEq)]
pub struct Onward {
    pub host: String,
    pub port: u16,
    pub user: String,
    /// SSH, TELNET or RLOGIN.
    pub protocol: String,
    /// Where its password is filed.
    pub uid: String,
}

#[derive(Debug, Clone, Default)]
pub struct Plan {
    pub name: String,
    /// Where saved passwords are filed. Empty when the session is not saved.
    pub uid: String,
    pub host: String,
    pub port: u16,
    /// Empty to ask.
    pub user: String,
    pub family: Family,
    pub methods: Vec<Method>,
    /// Keys to try, in order.
    pub keys: Vec<PathBuf>,
    /// The user chose these keys, so the agent may offer no others.
    pub only_these_keys: bool,
    pub certificate: Option<PathBuf>,
    pub trust_new_hosts: bool,
    pub forward_agent: bool,
    pub compress: bool,
    pub no_shell: bool,
    pub command: String,
    /// Where the shell starts. Empty for the home folder.
    pub folder: String,
    pub term: String,
    pub backspace: u8,
    pub ciphers: Vec<String>,
    pub macs: Vec<String>,
    pub exchanges: Vec<String>,
    pub host_keys: Vec<String>,
    pub strict: bool,
    /// Jump hosts, the one reached first in front.
    pub through: Vec<Plan>,
    /// A proxy right before this server, behind its jump hosts.
    pub proxy: Option<Proxy>,
    /// This server is only a passthrough, and connects to that one by itself.
    pub onward: Option<Onward>,
    pub tunnels: Vec<(Rule, bool)>,
    pub keep_alive: Option<Duration>,
    pub tcp_keep_alive: bool,
    pub group_packets: bool,
    /// Text to send after a quiet time.
    pub idle: Option<(String, Duration)>,
    pub retry: Option<Duration>,
    /// Stop trying after this long.
    pub give_up: Option<Duration>,
    pub talk: bool,
    /// Tells about every connection through a tunnel, and about every window.
    pub talk_tunnels: bool,
    pub talk_packets: bool,
    /// Where windows of programs on the server appear.
    pub display: Option<Display>,
    /// The PKCS#11 library of a smart card.
    pub card: PathBuf,
    /// Pass the Kerberos ticket on.
    pub delegate: bool,
    /// Texts to wait for after signing in, each with its answer.
    pub steps: Vec<(String, String)>,
}

/// Why something did not work, in words for the user.
#[derive(Debug)]
pub enum Fault {
    /// Trying again may help.
    Network(String),
    /// Trying again changes nothing.
    Final(String),
    Cancelled,
    Ssh(russh::Error),
}

impl From<russh::Error> for Fault {
    fn from(e: russh::Error) -> Self { Fault::Ssh(e) }
}

impl Fault {
    pub fn text(&self) -> String {
        use russh::Error as E;
        match self {
            Fault::Network(t) | Fault::Final(t) => t.clone(),
            Fault::Cancelled => "Cancelled.".into(),
            Fault::Ssh(E::NoCommonAlgo { kind, theirs, .. }) => {
                let kind = match format!("{kind:?}").as_str() {
                    "Kex" => "key exchange",
                    "Key" => "host key type",
                    "Mac" => "integrity check",
                    "Compression" => "compression",
                    _ => "cipher",
                };
                // Some entries are signals between programs and not something to choose.
                let real = |n: &&String| !n.starts_with("ext-info-") && !n.starts_with("kex-strict-");
                let offers: Vec<&str> = theirs.iter().filter(real).map(String::as_str).collect();
                format!("No {kind} in common with the server. It offers: {}. Choose what to allow in the session properties under SSH, Security.", offers.join(", "))
            }
            Fault::Ssh(E::Version) => "The other side did not answer like an SSH server.".into(),
            Fault::Ssh(E::UnknownKey) => "The host key was not accepted.".into(),
            Fault::Ssh(E::HUP | E::Disconnect | E::SendError | E::RecvError) => "The server closed the connection.".into(),
            Fault::Ssh(E::KeepaliveTimeout) => "The server stopped answering.".into(),
            Fault::Ssh(E::IO(e)) => io_text(e),
            Fault::Ssh(e) => format!("{e}."),
        }
    }
    fn may_pass(&self) -> bool {
        use russh::Error as E;
        matches!(
            self,
            Fault::Network(_) | Fault::Ssh(E::HUP | E::Disconnect | E::SendError | E::RecvError | E::KeepaliveTimeout | E::IO(_))
        )
    }
}

pub fn io_text(e: &std::io::Error) -> String {
    use std::io::ErrorKind as K;
    match e.kind() {
        K::ConnectionRefused => "The connection was refused. Is a server running on this port?".into(),
        K::ConnectionReset | K::BrokenPipe | K::UnexpectedEof => "The connection was cut.".into(),
        K::TimedOut => "The server did not answer in time.".into(),
        K::HostUnreachable | K::NetworkUnreachable => "The server cannot be reached from this network.".into(),
        _ => format!("{e}."),
    }
}

/// Answers given while connecting, so a reconnect does not ask again.
#[derive(Default)]
pub struct Typed {
    secrets: HashMap<String, Zeroizing<String>>,
    /// Host keys accepted for now only.
    once: Vec<(String, u16, String)>,
    /// A password typed beside an address, before anything is known about the server.
    pub given: Option<Zeroizing<String>>,
}

impl Typed {
    pub fn known(&self, name: &str) -> Option<Zeroizing<String>> { self.secrets.get(name).cloned() }
    pub fn learn(&mut self, name: &str, secret: &Zeroizing<String>) { self.secrets.insert(name.into(), secret.clone()); }
    pub fn with_password(password: &str) -> Typed { Typed { given: Some(Zeroizing::new(password.into())), ..Default::default() } }
}

pub type Server = Handle<Client>;
/// Shows a line of the connection's story, in a terminal or a log.
pub type Talk = Arc<dyn Fn(&str) + Send + Sync>;

/// Receives what the server does on its own.
pub struct Client {
    host: String,
    port: u16,
    trust_new: bool,
    strict: bool,
    out: Outlet,
    talk: Talk,
    typed: Arc<Mutex<Typed>>,
    details: Arc<Mutex<Details>>,
    reason: Arc<Mutex<Option<String>>>,
    /// Set once the server's key arrives. Until then a silent server is given up on.
    alive: Arc<AtomicBool>,
    forward_agent: bool,
    remotes: Arc<Mutex<HashMap<u32, Arc<Live>>>>,
    display: Option<Display>,
    talk_windows: bool,
    talk_packets: bool,
    watching: Option<trace::Watching>,
}

impl client::Handler for Client {
    type Error = Fault;

    async fn check_server_key(&mut self, presented: &PublicKeyOrCertificate) -> Result<bool, Fault> {
        self.alive.store(true, Ordering::Relaxed);
        if self.talk_packets && self.watching.is_none() { self.watching = trace::watch(self.talk.clone()) }
        // Certificates are never asked for, so one here is not something to trust.
        let PublicKeyOrCertificate::PublicKey { key, .. } = presented else { return Ok(false) };
        let print = key.fingerprint(HashAlg::Sha256).to_string();
        let kind = known::kind_name(key.algorithm().as_str());
        self.details.lock().unwrap().host_key = format!("{kind} {print}");
        let before = match known::check(&known::read_all(), &self.host, self.port, key) {
            Verdict::Known => return Ok(true),
            Verdict::Revoked => return Err(Fault::Final("This host key was revoked. Do not connect to this server.".into())),
            Verdict::Changed(before) => Some(before),
            Verdict::Unknown => None,
        };
        let id = (self.host.clone(), self.port, print.clone());
        if self.typed.lock().unwrap().once.contains(&id) {
            return Ok(true);
        }
        let save = |replace| known::trust(&self.host, self.port, key, replace).map_err(Fault::Final);
        if before.is_none() && self.trust_new {
            save(false)?;
            (self.talk)(&format!("New host key saved: {kind} {print}"));
            return Ok(true);
        }
        let host = if self.port == 22 { self.host.clone() } else { format!("{}, port {}", self.host, self.port) };
        let changed = before.is_some();
        let md5 = key.to_bytes().map(|b| md5::compute(b).0.map(|b| format!("{b:02x}")).join(":")).unwrap_or_default();
        let art = key.fingerprint(HashAlg::Sha256).to_randomart(&kind);
        match self.out.ask(Question::HostKey { host, kind, print, md5, art, before }).await {
            Some(answer) if answer.keep => save(changed).map(|()| true),
            Some(_) => {
                self.typed.lock().unwrap().once.push(id);
                Ok(true)
            }
            None => Err(Fault::Cancelled),
        }
    }

    async fn auth_banner(&mut self, banner: &str, _: &mut client::Session) -> Result<(), Fault> {
        banner.trim_end().lines().for_each(|l| (self.talk)(l));
        Ok(())
    }

    async fn kex_done(&mut self, _: Option<&[u8]>, names: &russh::Names, session: &mut client::Session) -> Result<(), Fault> {
        if self.strict && !names.strict_kex() {
            return Err(Fault::Final("This server lacks strict key exchange, which this session requires.".into()));
        }
        let mut d = self.details.lock().unwrap();
        d.cipher = names.client_cipher.as_ref().trim_end_matches("@openssh.com").into();
        let software: String = String::from_utf8_lossy(session.remote_sshid()).chars().filter(|c| !c.is_control()).collect();
        d.software = software.trim_start_matches("SSH-2.0-").into();
        d.exchange = names.kex.as_ref().trim_end_matches("@openssh.com").into();
        Ok(())
    }

    async fn server_channel_open_forwarded_tcpip(
        &mut self, channel: Channel<Msg>, _: &str, port: u32, _: &str, _: u32, reply: ChannelOpenHandle, _: &mut client::Session,
    ) -> Result<(), Fault> {
        let live = self.remotes.lock().unwrap().get(&port).cloned();
        let Some(live) = live.filter(|l| l.wanted.load(Ordering::Relaxed)) else { return Ok(()) };
        tokio::spawn(async move {
            let (host, port) = &live.rule.target;
            match TcpStream::connect((host.as_str(), *port)).await {
                Ok(stream) => {
                    reply.accept().await;
                    live.carry(stream, channel.into_stream()).await;
                }
                Err(_) => reply.reject(russh::ChannelOpenFailure::ConnectFailed).await,
            }
        });
        Ok(())
    }

    async fn server_channel_open_x11(
        &mut self, channel: Channel<Msg>, from: &str, _: u32, reply: ChannelOpenHandle, _: &mut client::Session,
    ) -> Result<(), Fault> {
        let Some(display) = self.display.clone() else { return Ok(()) };
        let (talk, from) = (self.talk_windows.then(|| self.talk.clone()), from.to_string());
        tokio::spawn(async move {
            reply.accept().await;
            if let Some(talk) = &talk { talk(&format!("An X11 program connects from {from}.")) }
            let end = x11::carry(display, channel.into_stream()).await;
            if let Some(talk) = talk { talk(&end.map_or_else(|e| format!("X11: {}", io_text(&e)), |()| "An X11 program has ended.".into())) }
        });
        Ok(())
    }

    async fn server_channel_open_agent_forward(
        &mut self, channel: Channel<Msg>, reply: ChannelOpenHandle, _: &mut client::Session,
    ) -> Result<(), Fault> {
        // Dropping the reply refuses the request.
        if self.forward_agent {
            tokio::spawn(async move {
                if let Some(mut agent) = os::agent::line().await {
                    reply.accept().await;
                    let _ = tokio::io::copy_bidirectional(&mut agent, &mut channel.into_stream()).await;
                }
            });
        }
        Ok(())
    }

    async fn disconnected(&mut self, reason: DisconnectReason<Fault>) -> Result<(), Fault> {
        let (text, result) = match reason {
            DisconnectReason::ReceivedDisconnect(info) if info.message.is_empty() => ("The server closed the connection.".into(), Ok(())),
            DisconnectReason::ReceivedDisconnect(info) => (format!("The server says: {}", info.message), Ok(())),
            DisconnectReason::Error(e) => (e.text(), Err(e)),
        };
        self.reason.lock().unwrap().get_or_insert(text);
        result
    }
}

enum End {
    Closed,
    Again,
    /// Ended by the user.
    Stopped,
    Exited(Option<u32>),
    Lost(String),
}

/// Runs a session until its pane closes, with reconnects in between.
/// `open` is a connection of another pane, on which this one starts a channel of its own.
pub async fn run(
    shared: Arc<Mutex<Plan>>, typed: Arc<Mutex<Typed>>, mut given: Option<Arc<Base>>, screen: Arc<Screen>, mut rx: UnboundedReceiver<ToLink>, out: Outlet,
) {
    // The other pane has the tunnels open already.
    let first = given.is_none();
    let lives: Vec<Arc<Live>> = shared.lock().unwrap().tunnels.iter().map(|(rule, on)| Live::new(rule.clone(), *on && first)).collect();
    let lives = Arc::new(Mutex::new(lives));
    out.tell(News::Tunnels(lives.lock().unwrap().clone()));
    let mut lost_at: Option<Instant> = None;
    loop {
        // Settings may have changed since the last try.
        let plan = shared.lock().unwrap().clone();
        out.tell(News::State(State::Connecting));
        let opened = {
            let work = open(&plan, given.take(), &screen, &out, &typed);
            tokio::pin!(work);
            loop {
                tokio::select! {
                    done = &mut work => break done,
                    message = rx.recv() => match message {
                        None | Some(ToLink::Hangup) => return,
                        Some(ToLink::Disconnect) => break Err(Fault::Cancelled),
                        Some(_) => {}
                    },
                }
            }
        };
        let (reason, passing) = match opened {
            Ok(link) => {
                lost_at = None;
                out.tell(News::State(State::Open));
                screen.expect(plan.steps.clone());
                let end = converse(link, &plan, &screen, &mut rx, &out, &lives).await;
                out.tell(News::Server(Weak::new()));
                match end {
                    End::Closed => return,
                    End::Again => continue,
                    End::Stopped => {
                        screen.say("Connection closed. Press Enter to connect again.", false);
                        out.tell(News::State(State::Ended(None)));
                        if link::again(&mut rx, None).await { continue } else { return }
                    }
                    End::Exited(code) => {
                        let with = code.filter(|c| *c != 0).map(|c| format!(" with code {c}")).unwrap_or_default();
                        screen.say(&format!("The session ended{with}. Press Enter to connect again."), false);
                        out.tell(News::State(State::Ended(code)));
                        if link::again(&mut rx, None).await { continue } else { return }
                    }
                    End::Lost(reason) => {
                        lost_at = Some(Instant::now());
                        (reason, true)
                    }
                }
            }
            Err(fault) => (fault.text(), fault.may_pass()),
        };
        out.tell(News::State(State::Lost));
        // Only a connection that once worked is tried again by itself.
        let tired = |since: Instant| plan.give_up.is_some_and(|g| since.elapsed() >= g);
        let wait = plan.retry.filter(|_| passing && lost_at.is_some_and(|at| !tired(at)));
        match wait {
            Some(wait) => screen.say(&format!("{reason} Trying again in {} seconds. Press Enter to try now.", wait.as_secs()), true),
            None => screen.say(&format!("{reason} Press Enter to try again."), true),
        }
        if !link::again(&mut rx, wait).await {
            return;
        }
    }
}

/// A server that let us in.
pub struct Base {
    pub server: Arc<Server>,
    /// Jump hosts must stay connected for as long as the server.
    hops: Vec<Arc<Server>>,
    pub details: Details,
    pub reason: Arc<Mutex<Option<String>>>,
    remotes: Arc<Mutex<HashMap<u32, Arc<Live>>>>,
}

impl Base {
    /// Says goodbye, unless somebody else still uses this connection.
    pub async fn leave(self: &Arc<Self>) {
        if Arc::strong_count(self) > 1 {
            return;
        }
        for server in std::iter::once(&self.server).chain(self.hops.iter().rev()) {
            let _ = server.disconnect(Disconnect::ByApplication, "", "en").await;
        }
    }
}

struct Link {
    base: Arc<Base>,
    channel: Option<Channel<Msg>>,
}

/// Signs in to one jump host after the other.
pub async fn hops(through: &[Plan], talk: &Talk, out: &Outlet, typed: &Arc<Mutex<Typed>>) -> Result<Vec<Arc<Server>>, Fault> {
    let mut hops: Vec<Arc<Server>> = Vec::new();
    for hop in through {
        net::via(talk, &hop.name, &hop.host, hop.port);
        let (server, ..) = reach(hop, hops.last(), talk, out, typed, true).await.map_err(|e| match e {
            Fault::Cancelled => e,
            e if e.may_pass() => Fault::Network(format!("{}: {}", hop.name, e.text())),
            e => Fault::Final(format!("{}: {}", hop.name, e.text())),
        })?;
        hops.push(Arc::new(server));
    }
    Ok(hops)
}

/// Reaches the server, over jump hosts if there are any, and signs in.
pub async fn connect(plan: &Plan, talk: &Talk, out: &Outlet, typed: &Arc<Mutex<Typed>>) -> Result<Base, Fault> {
    if let Some(to) = &plan.onward {
        talk(&format!("Connecting to {}:{}...", to.host, to.port));
    } else {
        talk(&format!("Connecting to {}:{}...", plan.host, plan.port));
    }
    let hops = Box::pin(hops(&plan.through, talk, out, typed)).await?;
    if plan.onward.is_some() { net::via(talk, &plan.name, &plan.host, plan.port); }
    {
        // Only now, so that no jump host gets to see it.
        let mut typed = typed.lock().unwrap();
        if let Some(p) = typed.given.take() { typed.secrets.insert(given_memory(plan), p); }
    }
    let (server, details, reason, remotes) = reach(plan, hops.last(), talk, out, typed, false).await?;
    let mut details = details.lock().unwrap().clone();
    details.route = net::describe(plan.proxy.as_ref(), &plan.through);
    if plan.talk {
        talk(&format!("Host key {}. Key exchange {}, cipher {}. Signed in with {}.", details.host_key, details.exchange, details.cipher, details.sign_in));
    }
    out.tell(News::Details(details.clone()));
    Ok(Base { server: Arc::new(server), hops, details, reason, remotes })
}

async fn open(plan: &Plan, given: Option<Arc<Base>>, screen: &Arc<Screen>, out: &Outlet, typed: &Arc<Mutex<Typed>>) -> Result<Link, Fault> {
    let talk: Talk = { let screen = screen.clone(); Arc::new(move |text| screen.greet(text)) };
    let base = match given {
        Some(base) => {
            out.tell(News::Details(base.details.clone()));
            base
        }
        None => Arc::new(connect(plan, &talk, out, typed).await?),
    };
    let channel = if plan.no_shell { None } else { Some(shell(plan, &base.server, screen, out).await?) };
    talk("Connection established.");
    Ok(Link { base, channel })
}

async fn shell(plan: &Plan, server: &Server, screen: &Screen, out: &Outlet) -> Result<Channel<Msg>, Fault> {
    let channel = server.channel_open_session().await?;
    if plan.forward_agent {
        channel.agent_forward(false).await?;
    }
    if let Some(display) = &plan.display {
        channel.request_x11(false, false, x11::PROTOCOL, x11::cookie_text(), display.screen).await?;
    }
    let size = screen.size();
    let modes = [
        (Pty::VERASE, plan.backspace as u32),
        (Pty::IUTF8, 1),
        (Pty::TTY_OP_ISPEED, 38400),
        (Pty::TTY_OP_OSPEED, 38400),
    ];
    let (w, h) = (size.cols as u32 * size.cell_w as u32, size.rows as u32 * size.cell_h as u32);
    channel.request_pty(false, &plan.term, size.cols as u32, size.rows as u32, w, h, &modes).await?;
    // Servers take these only when their settings allow it.
    for name in ["LANG", "LC_CTYPE", "LC_ALL"] {
        if let Ok(value) = std::env::var(name) {
            channel.set_env(false, name, value).await?;
        }
    }
    if let Some(to) = &plan.onward {
        // A script on the passthrough reads these and connects to the server they name.
        let password = secrets::look_up(&to.uid, secrets::PASSWORD, out).await;
        let port = to.port.to_string();
        let words = [("HOSTNAME", Some(to.host.as_str())), ("PORT", Some(&port)), ("USERNAME", Some(&to.user)), ("PASSWORD", password.as_deref().map(String::as_str)), ("PROTOCOL", Some(&to.protocol))];
        for (name, value) in words {
            if let Some(value) = value { channel.set_env(false, format!("XSHELL_{name}"), value).await? }
        }
    }
    if plan.command.is_empty() && !plan.folder.is_empty() {
        // These words mean the same in every common shell.
        let command = format!("cd '{}'; exec $SHELL -l", plan.folder.replace('\'', "'\\''"));
        channel.exec(false, command).await?
    } else if plan.command.is_empty() { channel.request_shell(false).await? } else { channel.exec(false, plan.command.as_str()).await? }
    Ok(channel)
}

type Reached = (Server, Arc<Mutex<Details>>, Arc<Mutex<Option<String>>>, Arc<Mutex<HashMap<u32, Arc<Live>>>>);

/// Connects to one server, directly or through `via`, and signs in.
async fn reach(
    plan: &Plan, via: Option<&Arc<Server>>, talk: &Talk, out: &Outlet, typed: &Arc<Mutex<Typed>>, hop: bool,
) -> Result<Reached, Fault> {
    let alive = Arc::new(AtomicBool::new(false));
    let handler = Client {
        host: plan.host.clone(),
        port: plan.port,
        trust_new: plan.trust_new_hosts,
        strict: plan.strict,
        out: out.clone(),
        talk: talk.clone(),
        typed: typed.clone(),
        details: Default::default(),
        reason: Default::default(),
        alive: alive.clone(),
        forward_agent: plan.forward_agent && !hop,
        remotes: Default::default(),
        display: plan.display.clone().filter(|_| !hop),
        talk_windows: plan.talk_tunnels,
        talk_packets: plan.talk_packets,
        watching: None,
    };
    let (details, reason, remotes) = (handler.details.clone(), handler.reason.clone(), handler.remotes.clone());
    let config = Arc::new(config(plan));
    let password = net::proxy_secret(plan.proxy.as_ref(), talk, out, typed).await?;
    let secret = password.as_deref().map(String::as_str);
    let connected = match via {
        None => {
            let way = Way { family: plan.family, tcp_keep_alive: plan.tcp_keep_alive, group_packets: plan.group_packets, proxy: plan.proxy.clone(), through: vec![] };
            let name = (hop || plan.onward.is_some()).then_some(plan.name.as_str());
            let (stream, ends) = net::tcp(&way, secret, &plan.host, plan.port, talk, name).await?;
            {
                let mut d = details.lock().unwrap();
                (d.here, d.there) = (ends.here, ends.there.map(|a| a.to_string()).unwrap_or_default());
            }
            greet(config, stream, handler, alive).await
        }
        Some(server) => {
            let line = net::over(server, plan.proxy.as_ref(), secret, &plan.host, plan.port).await?;
            greet(config, line, handler, alive).await
        }
    };
    drop(password);
    let told = |fault: Fault| match (&fault, reason.lock().unwrap().clone()) {
        // The server's own words say more than "connection closed".
        (Fault::Ssh(russh::Error::HUP | russh::Error::Disconnect | russh::Error::SendError | russh::Error::RecvError), Some(t)) => Fault::Network(t),
        _ => fault,
    };
    let mut server = connected.map_err(told)?;
    let told = |fault: Fault| match (&fault, reason.lock().unwrap().clone()) {
        (Fault::Ssh(russh::Error::HUP | russh::Error::Disconnect | russh::Error::SendError | russh::Error::RecvError), Some(t)) => Fault::Final(t),
        _ => fault,
    };
    let software = details.lock().unwrap().software.clone();
    let how = sign_in(plan, &mut server, &software, out, typed).await.map_err(told)?;
    details.lock().unwrap().sign_in = how;
    Ok((server, details, reason, remotes))
}

async fn greet<S>(config: Arc<client::Config>, stream: S, handler: Client, alive: Arc<AtomicBool>) -> Result<Server, Fault>
where
    S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
{
    let work = client::connect_stream(config, stream, handler);
    let silence = async {
        tokio::time::sleep(Duration::from_secs(30)).await;
        // From here on the user may be reading a question, which has no time limit.
        if alive.load(Ordering::Relaxed) {
            std::future::pending::<()>().await;
        }
    };
    tokio::select! {
        done = work => done,
        () = silence => Err(Fault::Network("The server accepted the connection but stayed silent.".into())),
    }
}

/// Full protocol names for the short ones shown in the settings.
fn full(name: &str) -> String {
    match name {
        "chacha20-poly1305" | "aes256-gcm" | "aes128-gcm" => format!("{name}@openssh.com"),
        n if n.ends_with("-etm") => format!("{n}@openssh.com"),
        n => n.into(),
    }
}

fn config(plan: &Plan) -> client::Config {
    let mut preferred = russh::Preferred::default();
    let names = |list: &[String]| list.iter().map(|n| full(n)).collect::<Vec<_>>();
    let ciphers: Vec<russh::cipher::Name> = names(&plan.ciphers).iter().filter_map(|n| n.as_str().try_into().ok()).collect();
    let macs: Vec<russh::mac::Name> = names(&plan.macs).iter().filter_map(|n| n.as_str().try_into().ok()).collect();
    let mut exchanges: Vec<russh::kex::Name> = Vec::new();
    for name in &plan.exchanges {
        // Older servers know these two only under their first names.
        let old = match name.as_str() {
            "sntrup761x25519-sha512" => Some("sntrup761x25519-sha512@openssh.com"),
            "curve25519-sha256" => Some("curve25519-sha256@libssh.org"),
            _ => None,
        };
        exchanges.extend([Some(name.as_str()), old].into_iter().flatten().filter_map(|n| russh::kex::Name::try_from(n).ok()));
    }
    // An empty list would mean no connection at all, so the defaults stay.
    if !ciphers.is_empty() { preferred.cipher = ciphers.into(); }
    if !macs.is_empty() { preferred.mac = macs.into(); }
    if !exchanges.is_empty() {
        exchanges.push(russh::kex::EXTENSION_SUPPORT_AS_CLIENT);
        exchanges.push(russh::kex::EXTENSION_OPENSSH_STRICT_KEX_AS_CLIENT);
        preferred.kex = exchanges.into();
    }
    // Ask first for the key types on file, or a second key would look like a new server.
    let on_file = known::types(&known::read_all(), &plan.host, plan.port);
    let on_file = |name: &str| on_file.iter().any(|f| f == name || (f == "ssh-rsa" && name.starts_with("rsa-sha2-")));
    // Only the order changes. Types that are not ticked stay out.
    let (first, rest): (Vec<_>, Vec<_>) = plan.host_keys.iter().partition(|n| on_file(n));
    let kinds: Vec<ssh_key::Algorithm> = first.into_iter().chain(rest).filter_map(|n| n.parse().ok()).collect();
    if !kinds.is_empty() { preferred.key = kinds.into(); }
    use russh::compression::{NONE, ZLIB, ZLIB_LEGACY};
    preferred.compression = if plan.compress { vec![ZLIB_LEGACY, ZLIB, NONE].into() } else { vec![NONE].into() };
    let mut config = client::Config::default();
    config.preferred = preferred;
    config.keepalive_interval = plan.keep_alive;
    config.keepalive_max = 3;
    config.inactivity_timeout = None;
    // A larger window keeps distant servers fast.
    config.window_size = 4 * 1024 * 1024;
    config.nodelay = !plan.group_packets;
    config
}

// --- signing in

enum Outcome {
    In(String),
    /// Refused, with the ways the server still accepts. True when this step was one of several.
    Next(Vec<MethodKind>, bool),
    /// Nothing was tried.
    Skipped,
}

impl From<(AuthResult, String)> for Outcome {
    fn from((result, how): (AuthResult, String)) -> Self {
        match result {
            AuthResult::Success => Outcome::In(how),
            AuthResult::Failure { remaining_methods, partial_success } => Outcome::Next(remaining_methods.to_vec(), partial_success),
        }
    }
}

async fn sign_in(plan: &Plan, server: &mut Server, software: &str, out: &Outlet, typed: &Arc<Mutex<Typed>>) -> Result<String, Fault> {
    let place = format!("{}:{}", plan.host, plan.port);
    let mut user = plan.user.clone();
    if user.is_empty() {
        let memory = format!("user {place}");
        let known = typed.lock().unwrap().secrets.get(&memory).map(|u| u.to_string());
        user = match known {
            Some(u) => u,
            None => {
                let question = Question::User { ssh: true, host: place.clone(), software: software.into(), value: std::env::var("USER").unwrap_or_default() };
                let answer = out.ask(question).await.ok_or(Fault::Cancelled)?;
                let name = answer.texts.first().map(|t| t.trim().to_string()).unwrap_or_default();
                if answer.keep {
                    out.tell(News::User(name.clone()));
                }
                name
            }
        };
        typed.lock().unwrap().secrets.insert(memory, Zeroizing::new(user.clone()));
    }
    let user = user.trim().to_string();
    if user.is_empty() {
        return Err(Fault::Final("A user name is needed to sign in.".into()));
    }
    // Some servers let everyone in. All others answer with the ways they accept.
    let mut allowed = match server.authenticate_none(user.as_str()).await? {
        AuthResult::Success => return Ok("no password".into()),
        AuthResult::Failure { remaining_methods, .. } => remaining_methods.to_vec(),
    };
    let first = allowed.clone();
    let mut wanted = None;
    'steps: loop {
        // First everything that needs no question.
        for method in &plan.methods {
            let (key, typing, password) = (MethodKind::PublicKey, MethodKind::KeyboardInteractive, MethodKind::Password);
            let outcome = match method {
                Method::Agent if allowed.contains(&key) => with_agent(plan, server, &user).await?,
                Method::Key if allowed.contains(&key) => with_keys(plan, server, &user, out, typed, &mut wanted).await?,
                Method::Card if allowed.contains(&key) => with_card(plan, server, &user, out, typed).await?,
                Method::Kerberos if allowed.contains(&MethodKind::GssapiWithMic) => with_ticket(plan, server, &user, out).await?,
                Method::Password if allowed.contains(&password) || allowed.contains(&typing) => match saved(plan, &user, typed, out).await {
                    Some(p) => with_password(plan, server, &user, &p, &allowed, out, typed).await?,
                    None => continue,
                },
                _ => continue,
            };
            match outcome {
                Outcome::In(how) => return Ok(how),
                // One of several steps worked. Start over with what is still wanted.
                Outcome::Next(rest, true) => { allowed = rest; continue 'steps; }
                Outcome::Next(rest, false) if !rest.is_empty() => allowed = rest,
                _ => {}
            }
        }
        // Then one window for the rest, until it works or the user gives up.
        let mut note = String::new();
        let mut way = None;
        loop {
            let mut ways = Vec::new();
            if allowed.contains(&MethodKind::Password) || allowed.contains(&MethodKind::KeyboardInteractive) { ways.push(Ask::Password) }
            if allowed.contains(&MethodKind::PublicKey) { ways.push(Ask::Key) }
            if allowed.contains(&MethodKind::KeyboardInteractive) { ways.push(Ask::Questions) }
            if ways.is_empty() {
                let names: Vec<&str> = first.iter().map(|m| match m {
                    MethodKind::GssapiWithMic => "Kerberos",
                    MethodKind::HostBased => "a trusted computer",
                    MethodKind::PublicKey => "a key",
                    MethodKind::Password => "a password",
                    MethodKind::KeyboardInteractive => "typed answers",
                    MethodKind::None => "nothing",
                }).collect();
                return Err(Fault::Final(format!("Signing in as {user} did not work. The server accepts {}.", names.join(" or "))));
            }
            let mut keys = plan.keys.clone();
            keys.extend(crate::keys::list().into_iter().filter(|k| !plan.keys.contains(k)));
            let key = wanted.as_ref().and_then(|w| keys.iter().position(|k| k == w)).unwrap_or(0);
            let listed = plan.methods.iter().find_map(|m| match m {
                Method::Password => Some(Ask::Password),
                Method::Interactive => Some(Ask::Questions),
                Method::Key if plan.only_these_keys => Some(Ask::Key),
                _ => None,
            });
            let start = way.or(wanted.as_ref().map(|_| Ask::Key)).or(listed).filter(|w| ways.contains(w)).unwrap_or(ways[0]);
            let question = Question::SignIn { ssh: true, host: place.clone(), user: user.clone(), software: software.into(), note: note.clone(), ways, first: start, keys, key };
            let answer = out.ask(question).await.ok_or(Fault::Cancelled)?;
            let secret = answer.texts.into_iter().next().unwrap_or_default();
            way = Some(answer.way);
            let outcome = match answer.way {
                Ask::Password => {
                    let outcome = with_password(plan, server, &user, &secret, &allowed, out, typed).await?;
                    if answer.keep && matches!(outcome, Outcome::In(_) | Outcome::Next(_, true)) {
                        remember(plan, secrets::PASSWORD, &secret, out);
                    }
                    note = "The server did not accept this password.".into();
                    outcome
                }
                Ask::Questions => {
                    note = "The server did not accept these answers.".into();
                    with_questions(plan, server, &user, None, out, typed).await?
                }
                Ask::Key => {
                    let Some(path) = answer.key else { note = "Choose a key first.".into(); continue };
                    wanted = Some(path.clone());
                    match unlock(&path, Some(&secret)).await {
                        Ok(key) => {
                            let outcome = with_key(plan, server, &user, &path, key).await?;
                            if !secret.is_empty() && matches!(outcome, Outcome::In(_) | Outcome::Next(_, true)) {
                                typed.lock().unwrap().secrets.insert(key_memory(&path), secret.clone());
                                if answer.keep && !plan.uid.is_empty() && let Err(e) = remember_key(plan, &path, &secret).await {
                                    out.tell(News::SaveFailed(e));
                                }
                            }
                            note = "The server does not know this key. Its public half has to be in ~/.ssh/authorized_keys there.".into();
                            outcome
                        }
                        Err(problem) => { note = problem; continue }
                    }
                }
            };
            match outcome {
                Outcome::In(how) => return Ok(how),
                Outcome::Next(rest, true) => { allowed = rest; continue 'steps; }
                Outcome::Next(rest, false) if !rest.is_empty() => allowed = rest,
                _ => {}
            }
        }
    }
}

fn given_memory(plan: &Plan) -> String { format!("password for {}:{}", plan.host, plan.port) }

fn key_memory(path: &Path) -> String { format!("key {}", path.display()) }

// The prompt also offers keys outside the session's automatic list. Keep the choice
// and passphrase in one local credential so replacing or forgetting it affects both.
// A NUL cannot appear in a file name. Older credentials contain just the passphrase.
const KEY_RECORD: &str = "zshell-key-1\0";

fn key_record(path: &Path, phrase: &str) -> Result<Zeroizing<String>, String> {
    let path = path.to_str().ok_or("The key file name is not valid UTF-8.")?;
    Ok(Zeroizing::new(format!("{KEY_RECORD}{path}\0{phrase}")))
}

fn saved_key(record: &str) -> (Option<&Path>, &str) {
    match record.strip_prefix(KEY_RECORD).and_then(|r| r.split_once('\0')) {
        Some((path, phrase)) => (Some(Path::new(path)), phrase),
        None => (None, record),
    }
}

async fn remember_key(plan: &Plan, path: &Path, phrase: &str) -> Result<(), String> {
    if plan.only_these_keys && !plan.keys.iter().any(|p| p == path) {
        return Err("Select this key in the session's authentication settings first.".into());
    }
    let record = key_record(path, phrase)?;
    secrets::set(&plan.uid, secrets::KEY_PASSWORD, &plan.name, &record).await
}

fn key_paths(plan: &Plan, preferred: Option<&Path>) -> Vec<PathBuf> {
    let mut keys = plan.keys.clone();
    if let Some(path) = preferred {
        if let Some(i) = keys.iter().position(|p| p == path) {
            keys[..=i].rotate_right(1);
        } else if !plan.only_these_keys && path.is_absolute() {
            keys.insert(0, path.to_owned());
        }
    }
    keys
}

/// The password for this server, typed before or saved.
async fn saved(plan: &Plan, user: &str, typed: &Arc<Mutex<Typed>>, out: &Outlet) -> Option<Zeroizing<String>> {
    // Taken out, so that a wrong one is not tried over and over.
    let known = { let mut t = typed.lock().unwrap(); t.secrets.remove(&given_memory(plan)).or_else(|| t.secrets.remove(&format!("password {user}@{}:{}", plan.host, plan.port))) };
    match known {
        Some(p) => Some(p),
        None => secrets::look_up(&plan.uid, secrets::PASSWORD, out).await,
    }
}

/// Signing questions that stop right after the server says it would accept the key.
struct Probe;
#[derive(Debug)]
enum Probed { Accepted, Gone }
impl From<russh::SendError> for Probed {
    fn from(_: russh::SendError) -> Self { Probed::Gone }
}
impl russh::Signer for Probe {
    type Error = Probed;
    async fn auth_sign(&mut self, _: &AgentIdentity, _: Option<HashAlg>, _: Vec<u8>) -> Result<Vec<u8>, Probed> {
        Err(Probed::Accepted)
    }
}

async fn rsa_hash(server: &Server, key: &PublicKey) -> Result<Option<HashAlg>, Fault> {
    if !matches!(key.algorithm(), ssh_key::Algorithm::Rsa { .. }) {
        return Ok(None);
    }
    // When a server says nothing, assume the modern kind. Only very old ones lack it.
    Ok(server.best_supported_rsa_hash().await?.unwrap_or(Some(HashAlg::Sha256)))
}

async fn with_agent(plan: &Plan, server: &mut Server, user: &str) -> Result<Outcome, Fault> {
    let Some(mut agent) = os::agent::client().await else { return Ok(Outcome::Skipped) };
    let Ok(all) = agent.request_identities().await else { return Ok(Outcome::Skipped) };
    let wanted: Vec<PublicKey> = plan.keys.iter().filter_map(|p| public_of(p)).collect();
    let mut last = Outcome::Skipped;
    for identity in all {
        let AgentIdentity::PublicKey { key, comment } = identity else { continue };
        if plan.only_these_keys && !wanted.iter().any(|w| w.key_data() == key.key_data()) {
            continue;
        }
        let hash = rsa_hash(server, &key).await?;
        let name = if comment.is_empty() { known::kind_name(key.algorithm().as_str()) } else { comment };
        // An agent that refuses to sign, for example because the user said no, is not the end.
        if let Ok(result) = server.authenticate_publickey_with(user, key, hash, &mut agent).await {
            last = (result, format!("the key {name} from the agent")).into();
            if matches!(last, Outcome::In(_) | Outcome::Next(_, true)) {
                return Ok(last);
            }
        }
        if server.is_closed() {
            return Err(Fault::Final("The server hung up after too many keys. Choose one key for this session.".into()));
        }
    }
    Ok(last)
}

/// Tries the keys of a smart card.
async fn with_card(plan: &Plan, server: &mut Server, user: &str, out: &Outlet, typed: &Arc<Mutex<Typed>>) -> Result<Outcome, Fault> {
    let memory = format!("card {}", plan.card.display());
    let known = typed.lock().unwrap().known(&memory);
    let mut pin = match known { Some(p) => Some(p), None => secrets::look_up(&plan.uid, secrets::PIN, out).await };
    let mut tries = 0;
    let mut card = loop {
        let (path, given) = (plan.card.clone(), pin.clone());
        let opened = tokio::task::spawn_blocking(move || card::Card::open(&path, given.as_ref().map(|p| p.as_str()))).await.unwrap_or_else(|_| Err("The card could not be read.".into()));
        let note = match opened {
            Ok(card) => break card,
            // Most cards lock themselves after three wrong PINs, so the last try is left to other programs.
            Err(e) if e == card::NEEDS_PIN || (card::Card::wrong_pin(&e) && tries < 2) => e,
            Err(e) => { out.tell(News::Notice(e)); return Ok(Outcome::Skipped) }
        };
        tries += 1;
        let fields = vec![Field { label: "PIN".into(), value: String::new(), secret: true }];
        match out.ask(Question::Fields { title: "Smart Card".into(), note, fields }).await { Some(a) => pin = a.texts.into_iter().next(), None => return Ok(Outcome::Skipped) }
    };
    if let Some(pin) = &pin { typed.lock().unwrap().learn(&memory, pin) }
    let mut last = Outcome::Skipped;
    for (key, _) in card.keys.clone() {
        let hash = rsa_hash(server, &key).await?;
        match server.authenticate_publickey_with(user, key, hash, &mut card).await {
            Ok(result) => last = (result, format!("a key on the card {}", card.name)).into(),
            Err(card::Refused(e)) => out.tell(News::Notice(e)),
        }
        if matches!(last, Outcome::In(_) | Outcome::Next(_, true)) { break }
        if server.is_closed() { return Err(russh::Error::HUP.into()) }
    }
    Ok(last)
}

/// Signs in with a Kerberos ticket.
async fn with_ticket(plan: &Plan, server: &mut Server, user: &str, out: &Outlet) -> Result<Outcome, Fault> {
    let refused = |e: String| { out.tell(News::Notice(format!("Kerberos: {e}"))); Ok(Outcome::Skipped) };
    let (host, delegate) = (plan.host.clone(), plan.delegate);
    let mut ticket = match tokio::task::spawn_blocking(move || gss::Ticket::new(&host, delegate)).await { Ok(Ok(t)) => t, Ok(Err(e)) => return refused(e), Err(_) => return Ok(Outcome::Skipped) };
    match server.authenticate_gssapi_with_mic(user, vec![gss::mechanism()], &mut ticket).await {
        Ok(result) => Ok((result, "Kerberos".to_string()).into()),
        Err(gss::Refused(e)) => refused(e),
    }
}

/// The public half of a key file, also when the private half is locked.
pub fn public_of(path: &std::path::Path) -> Option<PublicKey> {
    let mut beside = path.as_os_str().to_os_string();
    beside.push(".pub");
    let beside = std::fs::read_to_string(beside).ok().and_then(|t| PublicKey::from_openssh(t.trim()).ok());
    beside.or_else(|| {
        let text = Zeroizing::new(std::fs::read_to_string(path).ok()?);
        PrivateKey::from_openssh(text.as_bytes()).ok().map(|k| k.public_key().clone())
    })
}

/// Tries the keys that open without a question. A locked one that the server would take is left in `wanted`.
async fn with_keys(
    plan: &Plan, server: &mut Server, user: &str, out: &Outlet, typed: &Arc<Mutex<Typed>>, wanted: &mut Option<PathBuf>,
) -> Result<Outcome, Fault> {
    let mut last = Outcome::Skipped;
    let record = secrets::look_up(&plan.uid, secrets::KEY_PASSWORD, out).await;
    let (preferred, phrase) = record.as_ref().map(|s| saved_key(s)).unwrap_or_default();
    for path in &key_paths(plan, preferred) {
        let key = match unlock(path, None).await {
            Ok(key) => key,
            Err(problem) if problem != LOCKED => {
                if plan.only_these_keys {
                    out.tell(News::Notice(problem));
                }
                continue;
            }
            Err(_) => {
                // Do not bother the user about a key this server does not know.
                if let Some(public) = public_of(path) {
                    let hash = rsa_hash(server, &public).await?;
                    match server.authenticate_publickey_with(user, public, hash, &mut Probe).await {
                        Err(Probed::Accepted) => {}
                        Err(Probed::Gone) => return Err(russh::Error::HUP.into()),
                        Ok(result) => {
                            last = (result, String::new()).into();
                            continue;
                        }
                    }
                }
                let known = typed.lock().unwrap().secrets.get(&key_memory(path)).cloned();
                let password = known.or_else(|| {
                    (!phrase.is_empty() && preferred.is_none_or(|p| p == path)).then(|| Zeroizing::new(phrase.to_owned()))
                });
                match unlock(path, password.as_ref()).await {
                    Ok(key) => key,
                    Err(_) => { wanted.get_or_insert_with(|| path.clone()); continue; }
                }
            }
        };
        last = with_key(plan, server, user, path, key).await?;
        if matches!(last, Outcome::In(_) | Outcome::Next(_, true)) {
            break;
        }
    }
    Ok(last)
}

async fn with_key(plan: &Plan, server: &mut Server, user: &str, path: &std::path::Path, key: PrivateKey) -> Result<Outcome, Fault> {
    let hash = rsa_hash(server, key.public_key()).await?;
    let key = PrivateKeyWithHashAlg::new(Arc::new(key), hash);
    let certificate = plan.certificate.as_ref().and_then(|c| russh::keys::load_openssh_certificate(c).ok());
    let result = match certificate {
        Some(c) => server.authenticate_openssh_cert(user, key, c).await?,
        None => server.authenticate_publickey(user, key).await?,
    };
    Ok((result, format!("the key {}", path.file_name().unwrap_or_default().to_string_lossy())).into())
}

const LOCKED: &str = "This key is locked. Type its passphrase.";

/// Reads a key file. The error is a sentence for the user.
async fn unlock(path: &std::path::Path, password: Option<&Zeroizing<String>>) -> Result<PrivateKey, String> {
    let text = Zeroizing::new(std::fs::read_to_string(path).map_err(|e| format!("Could not read the key {}: {e}", path.display()))?);
    match russh::keys::decode_secret_key(&text, None) {
        Ok(key) => return Ok(key),
        Err(russh::keys::Error::KeyIsEncrypted) => {}
        Err(e) => return Err(format!("The key {} cannot be used: {e}", path.display())),
    }
    let Some(password) = password.filter(|p| !p.is_empty()).cloned() else { return Err(LOCKED.into()) };
    // Unlocking is slow on purpose, so it runs beside everything else.
    let done = tokio::task::spawn_blocking(move || russh::keys::decode_secret_key(&text, Some(&password)).ok()).await;
    done.ok().flatten().ok_or_else(|| "This passphrase does not open the key.".into())
}

fn remember(plan: &Plan, what: &'static str, secret: &Zeroizing<String>, out: &Outlet) {
    if plan.uid.is_empty() || secret.is_empty() {
        return;
    }
    let (uid, name, secret, out) = (plan.uid.clone(), plan.name.clone(), secret.clone(), out.clone());
    tokio::spawn(async move {
        if let Err(e) = secrets::set(&uid, what, &name, &secret).await {
            out.tell(News::Notice(format!("The password was not saved. {e}")));
        }
    });
}

async fn with_password(
    plan: &Plan, server: &mut Server, user: &str, password: &Zeroizing<String>, allowed: &[MethodKind], out: &Outlet, typed: &Arc<Mutex<Typed>>,
) -> Result<Outcome, Fault> {
    if !allowed.contains(&MethodKind::Password) {
        // Some servers ask for the password as their only question.
        return with_questions(plan, server, user, Some(password.clone()), out, typed).await;
    }
    let result = server.authenticate_password(user, password.to_string()).await?;
    let outcome: Outcome = (result, "a password".to_string()).into();
    if matches!(outcome, Outcome::In(_) | Outcome::Next(_, true)) {
        typed.lock().unwrap().secrets.insert(format!("password {user}@{}:{}", plan.host, plan.port), password.clone());
    }
    Ok(outcome)
}

/// Shows the questions of the server. `password` answers the first one if it asks for a password.
async fn with_questions(
    plan: &Plan, server: &mut Server, user: &str, password: Option<Zeroizing<String>>, out: &Outlet, typed: &Arc<Mutex<Typed>>,
) -> Result<Outcome, Fault> {
    let mut ready = password.clone();
    let mut answer = server.authenticate_keyboard_interactive_start(user, None::<String>).await?;
    let outcome = loop {
        match answer {
            KeyboardInteractiveAuthResponse::Success => break Outcome::In("typed answers".into()),
            KeyboardInteractiveAuthResponse::Failure { remaining_methods, partial_success } => {
                break Outcome::Next(remaining_methods.to_vec(), partial_success);
            }
            KeyboardInteractiveAuthResponse::InfoRequest { name, instructions, prompts } => {
                // A single hidden question is the password in almost every setup.
                let plain = prompts.len() == 1 && !prompts[0].echo && prompts[0].prompt.to_lowercase().contains("password");
                let texts = if prompts.is_empty() {
                    vec![]
                } else if let (true, Some(p)) = (plain, ready.take()) {
                    vec![p]
                } else {
                    let note = [name.trim(), instructions.trim()].into_iter().filter(|t| !t.is_empty()).collect::<Vec<_>>().join("\n");
                    let fields = prompts
                        .iter()
                        .map(|p| Field { label: p.prompt.trim().to_string(), value: String::new(), secret: !p.echo })
                        .collect();
                    out.ask(Question::Fields { title: "Keyboard Interactive".into(), note, fields }).await.ok_or(Fault::Cancelled)?.texts
                };
                let texts = texts.iter().map(|t| t.to_string()).collect();
                answer = server.authenticate_keyboard_interactive_respond(texts).await?;
            }
        }
    };
    if let (Outcome::In(_) | Outcome::Next(_, true), Some(p)) = (&outcome, password) {
        typed.lock().unwrap().secrets.insert(format!("password {user}@{}:{}", plan.host, plan.port), p);
    }
    Ok(outcome)
}

// --- the open session

async fn converse(
    link: Link, plan: &Plan, screen: &Arc<Screen>, rx: &mut UnboundedReceiver<ToLink>, out: &Outlet, lives: &Arc<Mutex<Vec<Arc<Live>>>>,
) -> End {
    let Link { base, channel } = link;
    let (server, reason, remotes) = (base.server.clone(), base.reason.clone(), base.remotes.clone());
    out.tell(News::Server(Arc::downgrade(&base)));
    // Everything started here stops when this ends.
    let mut tasks = tokio::task::JoinSet::new();
    let mut tunnels: HashMap<usize, tokio::task::AbortHandle> = HashMap::new();
    let start = |i: usize, live: Arc<Live>, tasks: &mut tokio::task::JoinSet<()>, tunnels: &mut HashMap<usize, tokio::task::AbortHandle>| {
        live.wanted.store(true, Ordering::Relaxed);
        live.set_problem(None);
        if plan.talk_tunnels { *live.talk.lock().unwrap() = Some({ let screen = screen.clone(); Arc::new(move |text| screen.greet(text)) }) }
        tunnels.insert(i, tasks.spawn(carry(live, server.clone(), remotes.clone())));
    };
    for (i, live) in lives.lock().unwrap().iter().enumerate().filter(|(_, l)| l.wanted.load(Ordering::Relaxed)) {
        start(i, live.clone(), &mut tasks, &mut tunnels);
    }

    // Writing has its own task: a full send window must not stop reading.
    let (to_server, mut from_user) = unbounded_channel::<ToLink>();
    let mut writer = None;
    let mut read = channel.map(|channel| {
        let (read, write) = channel.split();
        let write = Arc::new(write);
        writer = Some(write.clone());
        let notes = out.clone();
        tasks.spawn(async move {
            while let Some(message) = from_user.recv().await {
                let sent = match message {
                    ToLink::Bytes(b) => write.data_bytes(b).await,
                    ToLink::Resize(s) => {
                        let (w, h) = (s.cols as u32 * s.cell_w as u32, s.rows as u32 * s.cell_h as u32);
                        write.window_change(s.cols as u32, s.rows as u32, w, h).await
                    }
                    ToLink::Break => { notes.tell(News::Notice("A break signal reaches Telnet servers and serial lines. SSH connections cannot send one yet.".into())); Ok(()) }
                    _ => Ok(()),
                };
                if sent.is_err() {
                    break;
                }
            }
        });
        read
    });
    if read.is_none() {
        screen.greet("Connected without a terminal. The tunnels are open.");
    } else {
        // The window may have changed while connecting.
        let _ = to_server.send(ToLink::Resize(screen.size()));
    }

    // Measures the delay. Without keep-alive only once, to leave a quiet line quiet.
    let mut ping = tokio::time::interval(Duration::from_secs(20));
    let mut pinged = false;
    let mut active = tokio::time::Instant::now();
    let mut code = None;
    let mut done = false;
    let end = loop {
        let idle = plan.idle.as_ref().map(|(_, after)| active + *after);
        tokio::select! {
            message = async { match &mut read { Some(r) => r.wait().await, None => std::future::pending().await } } => match message {
                Some(ChannelMsg::Data { data }) => { active = tokio::time::Instant::now(); screen.feed(&data); }
                Some(ChannelMsg::ExtendedData { data, .. }) => screen.feed(&data),
                Some(ChannelMsg::ExitStatus { exit_status }) => { code = Some(exit_status); done = true; }
                Some(ChannelMsg::ExitSignal { signal_name, .. }) => {
                    screen.greet(&format!("The program was stopped by the signal {signal_name:?}."));
                    done = true;
                }
                Some(ChannelMsg::Eof | ChannelMsg::Close) => { done = true; if matches!(message, Some(ChannelMsg::Close)) { break End::Exited(code) } }
                Some(ChannelMsg::Failure) => screen.greet("The server refused part of the terminal setup."),
                Some(_) => {}
                None if done => break End::Exited(code),
                None => {
                    // The reason arrives a moment after the channel closes.
                    tokio::time::sleep(Duration::from_millis(50)).await;
                    let text = reason.lock().unwrap().clone();
                    break End::Lost(text.unwrap_or_else(|| "The connection was lost.".into()));
                }
            },
            message = rx.recv() => match message {
                None | Some(ToLink::Hangup) => break End::Closed,
                Some(ToLink::Again) => break End::Again,
                Some(ToLink::Disconnect) => break End::Stopped,
                Some(ToLink::Tunnel(i, on)) => {
                    let live = lives.lock().unwrap().get(i).cloned();
                    if let Some(live) = live {
                        if let Some(task) = tunnels.remove(&i) {
                            task.abort();
                        }
                        if on {
                            start(i, live, &mut tasks, &mut tunnels);
                        } else {
                            live.wanted.store(false, Ordering::Relaxed);
                            live.set_problem(None);
                            if live.rule.kind == Kind::Remote {
                                let (host, port) = &live.rule.listen;
                                remotes.lock().unwrap().remove(&(*port as u32));
                                let _ = server.cancel_tcpip_forward(host.as_str(), *port as u32).await;
                            }
                        }
                    }
                }
                Some(ToLink::AddTunnel(rule)) => {
                    let live = Live::new(rule, true);
                    let i = { let mut all = lives.lock().unwrap(); all.push(live.clone()); all.len() - 1 };
                    start(i, live, &mut tasks, &mut tunnels);
                    out.tell(News::Tunnels(lives.lock().unwrap().clone()));
                }
                Some(message) => { active = tokio::time::Instant::now(); let _ = to_server.send(message); }
            },
            _ = ping.tick(), if !pinged || plan.keep_alive.is_some() => {
                pinged = true;
                if server.is_closed() && read.is_none() {
                    let text = reason.lock().unwrap().clone();
                    break End::Lost(text.unwrap_or_else(|| "The connection was lost.".into()));
                }
                let (server, out) = (server.clone(), out.clone());
                tasks.spawn(async move {
                    let begin = Instant::now();
                    if server.send_ping().await.is_ok() {
                        out.tell(News::Delay(begin.elapsed()));
                    }
                });
            }
            () = async { match idle { Some(at) => tokio::time::sleep_until(at).await, None => std::future::pending().await } } => {
                active = tokio::time::Instant::now();
                if let Some((text, _)) = &plan.idle {
                    let _ = to_server.send(ToLink::Bytes(unescape(text).into_bytes()));
                }
            }
            // Collects finished tasks, so they do not pile up in a long session.
            Some(_) = tasks.join_next(), if !tasks.is_empty() => {}
        }
    };
    if let Some(write) = writer {
        let _ = write.close().await;
    }
    if !matches!(end, End::Lost(_)) {
        drop(tasks);
        drop(server);
        base.leave().await;
    }
    end
}

/// Turns "\n", "\t", "\e" and "\\" into the real characters. A line end is the Enter key.
pub fn unescape(text: &str) -> String { String::from_utf8_lossy(&crate::keymap::codes(&text.replace("\\n", "\\r"))).into_owned() }

/// Runs one tunnel until it is switched off.
async fn carry(live: Arc<Live>, server: Arc<Server>, remotes: Arc<Mutex<HashMap<u32, Arc<Live>>>>) {
    let (host, port) = live.rule.listen.clone();
    if live.rule.kind == Kind::Remote {
        remotes.lock().unwrap().insert(port as u32, live.clone());
        if server.tcpip_forward(host.as_str(), port as u32).await.is_err() {
            remotes.lock().unwrap().remove(&(port as u32));
            live.set_problem(Some("The server refused this port.".into()));
        }
        return;
    }
    let bind = match host.as_str() { "localhost" => "127.0.0.1", "*" => "0.0.0.0", h => h };
    let listener = match TcpListener::bind((bind, port)).await {
        Ok(l) => l,
        Err(e) => {
            let text = match e.kind() {
                std::io::ErrorKind::AddrInUse => "Another program already uses this port.".into(),
                std::io::ErrorKind::PermissionDenied => "Ports below 1024 need administrator rights.".into(),
                _ => format!("{e}."),
            };
            live.set_problem(Some(text));
            return;
        }
    };
    let mut open = tokio::task::JoinSet::new();
    loop {
        tokio::select! {
            accepted = listener.accept() => {
                let Ok((mut stream, from)) = accepted else {
                    tokio::time::sleep(Duration::from_millis(200)).await;
                    continue;
                };
                let (live, server) = (live.clone(), server.clone());
                open.spawn(async move {
                    let _ = stream.set_nodelay(true);
                    let (host, port, socks) = match live.rule.kind {
                        Kind::Socks => match tokio::time::timeout(Duration::from_secs(20), tunnel::socks_request(&mut stream)).await {
                            Ok(Ok((h, p, reply))) => (h, p, Some(reply)),
                            _ => return,
                        },
                        _ => (live.rule.target.0.clone(), live.rule.target.1, None),
                    };
                    let channel = server.channel_open_direct_tcpip(host.as_str(), port as u32, from.ip().to_string(), from.port() as u32).await;
                    if let Some(reply) = socks {
                        use tokio::io::AsyncWriteExt;
                        if stream.write_all(reply.bytes(channel.is_ok())).await.is_err() {
                            return;
                        }
                    }
                    match channel {
                        Ok(channel) => {
                            live.set_problem(None);
                            live.carry(stream, channel.into_stream()).await;
                        }
                        Err(_) => live.set_problem(Some(format!("The server could not reach {host}:{port}."))),
                    }
                });
            }
            Some(_) = open.join_next(), if !open.is_empty() => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn terminal_shows_proxy_before_the_connection_succeeds() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let out = Outlet { pane: 0, send: Arc::new(|_, _| {}) };
        let typed = Arc::new(Mutex::new(Typed::default()));
        typed.lock().unwrap().learn("proxy office", &Zeroizing::new("test password".into()));
        for host in ["127.0.0.1", "localhost", ""] {
            let mut plan = Plan { family: Family::V4, host: "127.0.0.1".into(), port, ..Default::default() };
            let mut expected = format!("Connecting to 127.0.0.1:{port}...\n");
            if !host.is_empty() {
                plan.host = "server.invalid".into();
                plan.port = 22;
                plan.proxy = Some(Proxy {
                    name: "Office".into(), uid: "office".into(), user: "alice".into(),
                    kind: net::Kind::Http, host: host.into(), port,
                });
                expected = format!("Connecting to server.invalid:22...\nConnecting via \"Office\" ({host}:{port})...\n");
                if host == "localhost" { expected.push_str(&format!("Trying \"Office\" at 127.0.0.1:{port}...\n")); }
            }
            let (screen, _rx) = crate::screen::tests::screen(100, 10);
            let refuse = async {
                let (_stream, _) = listener.accept().await.unwrap();
                assert_eq!(screen.text(true), expected);
            };
            let test = async { tokio::join!(open(&plan, None, &screen, &out, &typed), refuse) };
            let (result, ()) = tokio::time::timeout(Duration::from_secs(5), test).await.unwrap();
            assert!(result.is_err());
        }
    }

    #[test]
    fn remembered_key_is_tried_after_a_fresh_start() {
        let dir = std::env::temp_dir();
        let custom = dir.join("custom key ü");
        let standard = dir.join("id_ed25519");
        let record = key_record(&custom, "  päss\nphrase  ").unwrap();
        let (path, phrase) = saved_key(&record);
        assert_eq!(path, Some(custom.as_path()));
        assert_eq!(phrase, "  päss\nphrase  ");
        let mut plan = Plan::default();
        assert_eq!(key_paths(&plan, path), std::slice::from_ref(&custom));
        plan.keys.push(standard.clone());
        assert_eq!(key_paths(&plan, path), [custom.clone(), standard.clone()]);
        plan.keys.push(custom.clone());
        assert_eq!(key_paths(&plan, path), [custom, standard]);
    }

    #[test]
    fn remembered_key_respects_explicit_key_selection_and_legacy_passphrases() {
        let dir = std::env::temp_dir();
        let chosen = dir.join("explicit");
        let other = dir.join("other");
        let plan = Plan { keys: vec![chosen], only_these_keys: true, ..Default::default() };
        assert_eq!(key_paths(&plan, Some(&other)), plan.keys);
        let (path, phrase) = saved_key("legacy:passphrase");
        assert_eq!(phrase, "legacy:passphrase");
        assert_eq!(key_paths(&plan, path), plan.keys);
        assert!(key_paths(&Plan::default(), Some(Path::new("relative"))).is_empty());
    }
}
