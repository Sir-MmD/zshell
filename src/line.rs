//! Sessions without SSH: Telnet, Rlogin and serial lines.

use crate::os::serial::{self, Port};
use crate::os::urgent::Urgent;
use crate::link::{self, Details, News, Outlet, Question, State};
use crate::net::{Road, Way, Wire};
use crate::screen::{Screen, Size, ToLink};
use crate::ssh::{Fault, Talk, Typed, unescape};
use crate::{os, secrets, telnet};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::sync::mpsc::UnboundedReceiver;
use zeroize::Zeroizing;

#[derive(Debug, Clone, PartialEq)]
pub enum Kind {
    Telnet {
        /// The X display to tell the server, or nothing.
        display: Option<String>,
        /// This side starts to negotiate.
        active: bool,
        /// Send each key at once, even if the server never asks for that.
        by_character: bool,
    },
    Rlogin { speed: String },
    Serial { ask: bool, path: String, line: os::Line },
}

#[derive(Debug, Clone)]
pub struct Plan {
    pub name: String,
    pub uid: String,
    pub kind: Kind,
    pub host: String,
    pub port: u16,
    pub user: String,
    pub term: String,
    pub way: Way,
    pub retry: Option<Duration>,
    pub give_up: Option<Duration>,
    pub keep_alive: Option<Duration>,
    pub idle: Option<(String, Duration)>,
    /// What the server says before it wants the name and the password.
    pub prompts: (String, String),
    pub steps: Vec<(String, String)>,
    /// Print each option of the Telnet protocol.
    pub trace: bool,
}

enum End {
    Closed,
    Again,
    Stopped,
    Lost(String),
    Over,
}

pub async fn run(shared: Arc<Mutex<Plan>>, typed: Arc<Mutex<Typed>>, screen: Arc<Screen>, mut rx: UnboundedReceiver<ToLink>, out: Outlet) {
    let mut lost_at: Option<Instant> = None;
    loop {
        let plan = shared.lock().unwrap().clone();
        out.tell(News::State(State::Connecting));
        let opened = {
            let work = open(&plan, &screen, &out, &typed);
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
            Ok(line) => {
                lost_at = None;
                let password = if matches!(plan.kind, Kind::Serial { .. }) { None } else { password(&plan, &out, &typed).await };
                screen.sign_in(&plan.prompts, matches!(plan.kind, Kind::Telnet { .. }).then_some(&plan.user), password);
                screen.expect(plan.steps.clone());
                out.tell(News::State(State::Open));
                let end = converse(line, &plan, &screen, &mut rx, &out).await;
                screen.set_echo(None);
                match end {
                    End::Closed => return,
                    End::Again => continue,
                    End::Stopped | End::Over => {
                        screen.say(if matches!(end, End::Over) { "The session ended. Press Enter to connect again." } else { "Connection closed. Press Enter to connect again." }, false);
                        out.tell(News::State(State::Ended(None)));
                        if link::again(&mut rx, None).await { continue } else { return }
                    }
                    End::Lost(reason) => { lost_at = Some(Instant::now()); (reason, true) }
                }
            }
            Err(fault) => (fault.text(), matches!(fault, Fault::Network(_))),
        };
        out.tell(News::State(State::Lost));
        let tired = |since: Instant| plan.give_up.is_some_and(|g| since.elapsed() >= g);
        let wait = plan.retry.filter(|_| passing && lost_at.is_some_and(|at| !tired(at)));
        match wait {
            Some(wait) => screen.say(&format!("{reason} Trying again in {} seconds. Press Enter to try now.", wait.as_secs()), true),
            None => screen.say(&format!("{reason} Press Enter to try again."), true),
        }
        if !link::again(&mut rx, wait).await { return }
    }
}

/// The password for the prompts: typed beside an address, or saved. Nobody is asked for it here.
async fn password(plan: &Plan, out: &Outlet, typed: &Arc<Mutex<Typed>>) -> Option<Zeroizing<String>> {
    let memory = format!("password {}", plan.name);
    let given = { let mut t = typed.lock().unwrap(); t.given.take().inspect(|g| t.learn(&memory, g)).or_else(|| t.known(&memory)) };
    match given { Some(p) => Some(p), None => secrets::look_up(&plan.uid, secrets::PASSWORD, out).await }
}

/// A line that is ready to use.
enum Line {
    /// With its descriptor, to notice urgent bytes on it.
    Net { wire: Wire, road: Road, here: String },
    Tcp { stream: tokio::net::TcpStream, road: Road },
    Serial(Port, String),
}

async fn open(plan: &Plan, screen: &Arc<Screen>, out: &Outlet, typed: &Arc<Mutex<Typed>>) -> Result<Line, Fault> {
    let talk: Talk = { let screen = screen.clone(); Arc::new(move |text| screen.greet(text)) };
    if let Kind::Serial { ask, path, line } = &plan.kind {
        let mut path = path.clone();
        if *ask {
            let ports = serial::ports();
            if ports.is_empty() { return Err(Fault::Final("There is no serial port on this computer.".into())) }
            let now = ports.iter().position(|p| *p == path).unwrap_or(0);
            let answer = out.ask(Question::Choice { title: "Serial Port".into(), label: "Port".into(), choices: ports.clone(), now }).await.ok_or(Fault::Cancelled)?;
            path = answer.texts.first().map(|t| t.to_string()).unwrap_or_default();
        }
        let port = Port::open(&path, line).map_err(Fault::Final)?;
        talk(&format!("{path} is open."));
        return Ok(Line::Serial(port, path));
    }
    talk(&format!("Connecting to {}:{}...", plan.host, plan.port));
    let road = Road::build(plan.way.clone(), &talk, out, typed).await?;
    let mut details = Details { route: road.describe(), ..Default::default() };
    let line = if matches!(plan.kind, Kind::Rlogin { .. }) && road.is_direct() && plan.way.proxy.is_none() {
        let (mut stream, ends) = trusted(plan, &road).await?;
        greet_rlogin(&mut stream, plan).await?;
        (details.here, details.there) = (ends.here, ends.there.map(|a| a.to_string()).unwrap_or_default());
        Line::Tcp { stream, road }
    } else {
        let (mut wire, ends) = road.open(&plan.host, plan.port).await?;
        if matches!(plan.kind, Kind::Rlogin { .. }) { greet_rlogin(&mut wire, plan).await? }
        (details.here, details.there) = (ends.here.clone(), ends.there.map(|a| a.to_string()).unwrap_or_default());
        Line::Net { wire, road, here: ends.here }
    };
    out.tell(News::Details(details));
    talk("Connection established.");
    Ok(line)
}

/// Rlogin servers of old only trust connections from low ports. Those need special rights, so any other port is the way out.
async fn trusted(plan: &Plan, road: &Road) -> Result<(tokio::net::TcpStream, crate::net::Ends), Fault> { road.tcp(&plan.host, plan.port).await }

async fn greet_rlogin<S: AsyncRead + AsyncWrite + Unpin>(s: &mut S, plan: &Plan) -> Result<(), Fault> {
    let Kind::Rlogin { speed } = &plan.kind else { return Ok(()) };
    let me = std::env::var("USER").unwrap_or_default();
    let user = if plan.user.is_empty() { &me } else { &plan.user };
    let work = async {
        s.write_all(format!("\0{me}\0{user}\0{}/{speed}\0", plan.term).as_bytes()).await?;
        s.read_u8().await
    };
    match tokio::time::timeout(Duration::from_secs(20), work).await {
        Ok(Ok(0)) => Ok(()),
        Ok(Ok(_)) => {
            // The server explains itself until it hangs up.
            let mut text = String::new();
            let _ = tokio::time::timeout(Duration::from_secs(2), s.take(2000).read_to_string(&mut text)).await;
            let text: String = text.chars().filter(|c| !c.is_control()).collect();
            Err(Fault::Final(if text.trim().is_empty() { "The server refused the session.".into() } else { format!("The server says: {}.", text.trim().trim_end_matches('.')) }))
        }
        Ok(Err(_)) => Err(Fault::Network("The server closed the connection. Rlogin servers may only accept trusted computers.".into())),
        Err(_) => Err(Fault::Network("The server did not answer in time.".into())),
    }
}

async fn converse(line: Line, plan: &Plan, screen: &Arc<Screen>, rx: &mut UnboundedReceiver<ToLink>, out: &Outlet) -> End {
    // The road stays until the end: its SSH servers carry this line.
    match line {
        Line::Net { wire, road, here } => { let end = talk_on(wire, None, here, plan, screen, rx, out).await; drop(road); end }
        Line::Tcp { stream, road } => {
            let urgent = Urgent::watch(&stream);
            let end = talk_on(Box::new(stream), urgent, String::new(), plan, screen, rx, out).await;
            drop(road);
            end
        }
        Line::Serial(port, path) => talk_serial(port, &path, plan, screen, rx).await,
    }
}

async fn talk_on(
    wire: Wire, urgent: Option<Urgent>, here: String, plan: &Plan, screen: &Arc<Screen>, rx: &mut UnboundedReceiver<ToLink>, out: &Outlet,
) -> End {
    let _ = out;
    let (mut read, mut write) = tokio::io::split(wire);
    let is_telnet = matches!(plan.kind, Kind::Telnet { .. });
    let mut telnet = telnet::Telnet::new(plan, screen.size(), &here);
    let mut waiting = if is_telnet { telnet.begin() } else { vec![] };
    let mut buffer = vec![0; 64 * 1024];
    let mut active = tokio::time::Instant::now();
    let mut beat = tokio::time::interval(plan.keep_alive.unwrap_or(Duration::from_secs(3600)));
    beat.tick().await;
    // An rlogin server asks for the size of the window with an urgent byte, and then wants each change.
    let mut wants_size = false;
    let urgent = urgent.as_ref();
    let resize = |s: Size| {
        let mut b = vec![0xff, 0xff, b's', b's'];
        for n in [s.rows as u16, s.cols as u16, s.cols as u16 * s.cell_w, s.rows as u16 * s.cell_h] { b.extend(n.to_be_bytes()) }
        b
    };
    if is_telnet { screen.set_echo(telnet.echo()) }
    loop {
        for text in telnet.told.drain(..).filter(|_| plan.trace) { screen.greet(&text) }
        let idle = plan.idle.as_ref().map(|(_, after)| active + *after);
        tokio::select! {
            // Reading on would lose the urgent byte, so it goes first.
            got = std::future::poll_fn(|cx| {
                if urgent.is_some_and(Urgent::wanted) { return std::task::Poll::Ready(None) }
                let mut b = tokio::io::ReadBuf::new(&mut buffer);
                std::pin::Pin::new(&mut read).poll_read(cx, &mut b).map(|r| Some(r.map(|()| b.filled().len())))
            }) => match got.unwrap_or(Ok(usize::MAX)) {
                Ok(usize::MAX) => { wants_size = true; waiting.extend(resize(screen.size())) }
                Ok(0) => return End::Over,
                Ok(n) => {
                    active = tokio::time::Instant::now();
                    if is_telnet {
                        let (text, answer) = telnet.receive(&buffer[..n]);
                        screen.set_echo(telnet.echo());
                        waiting.extend(answer);
                        if !text.is_empty() { screen.feed(&text) }
                    } else {
                        screen.feed(&buffer[..n]);
                    }
                }
                Err(e) => return End::Lost(crate::ssh::io_text(&e)),
            },
            sent = write.write(&waiting), if !waiting.is_empty() => match sent {
                Ok(n) => { waiting.drain(..n); let _ = write.flush().await; }
                Err(e) => return End::Lost(crate::ssh::io_text(&e)),
            },
            () = async { match urgent { Some(u) => u.again().await, None => std::future::pending().await } } => {
                if urgent.is_some_and(Urgent::wanted) { wants_size = true; waiting.extend(resize(screen.size())); }
            }
            message = rx.recv() => match message {
                None | Some(ToLink::Hangup) => return End::Closed,
                Some(ToLink::Again) => return End::Again,
                Some(ToLink::Disconnect) => return End::Stopped,
                Some(ToLink::Bytes(b)) => {
                    active = tokio::time::Instant::now();
                    if is_telnet { waiting.extend(telnet.send(&b)) } else { waiting.extend(b) }
                }
                Some(ToLink::Resize(size)) => {
                    if is_telnet { waiting.extend(telnet.resize(size)) } else if wants_size { waiting.extend(resize(size)) }
                }
                Some(ToLink::Break) => if is_telnet { waiting.extend([telnet::IAC, telnet::BRK]) },
                Some(_) => {}
            },
            _ = beat.tick(), if plan.keep_alive.is_some() && is_telnet => waiting.extend([telnet::IAC, telnet::NOP]),
            () = async { match idle { Some(at) => tokio::time::sleep_until(at).await, None => std::future::pending().await } } => {
                active = tokio::time::Instant::now();
                if let Some((text, _)) = &plan.idle { waiting.extend(unescape(text).into_bytes()) }
            }
        }
    }
}

// --- serial ports

async fn talk_serial(port: Port, path: &str, plan: &Plan, screen: &Arc<Screen>, rx: &mut UnboundedReceiver<ToLink>) -> End {
    let mut buffer = vec![0u8; 16 * 1024];
    let mut waiting: Vec<u8> = vec![];
    let mut active = tokio::time::Instant::now();
    let gone = |e: std::io::Error| End::Lost(if Port::gone(&e) { format!("{path} was unplugged.") } else { format!("{path}: {e}.") });
    loop {
        let idle = plan.idle.as_ref().map(|(_, after)| active + *after);
        tokio::select! {
            got = port.read(&mut buffer) => match got {
                Ok(0) => return End::Lost(format!("{path} was unplugged.")),
                Ok(n) => { active = tokio::time::Instant::now(); screen.feed(&buffer[..n]) }
                Err(e) => return gone(e),
            },
            sent = port.write(&waiting), if !waiting.is_empty() => match sent {
                Ok(n) => { waiting.drain(..n); }
                Err(e) => return gone(e),
            },
            message = rx.recv() => match message {
                None | Some(ToLink::Hangup) => return End::Closed,
                Some(ToLink::Again) => return End::Again,
                Some(ToLink::Disconnect) => return End::Stopped,
                Some(ToLink::Bytes(b)) => { active = tokio::time::Instant::now(); waiting.extend(b) }
                Some(ToLink::Break) => {
                    port.hold(true);
                    tokio::time::sleep(Duration::from_millis(300)).await;
                    port.hold(false);
                }
                Some(_) => {}
            },
            () = async { match idle { Some(at) => tokio::time::sleep_until(at).await, None => std::future::pending().await } } => {
                active = tokio::time::Instant::now();
                if let Some((text, _)) = &plan.idle { waiting.extend(unescape(text).into_bytes()) }
            }
        }
    }
}

