//! Remote Desktop. FreeRDP, a program of its own, draws the other computer in its own window.
//! This side brings the way there, the name and the password, and keeps an eye on it.

use crate::link::{self, News, Outlet, Question, State, Way as Ask};
use crate::net::{self, Road};
use crate::screen::{Screen, ToLink};
use crate::{os, secrets};
use crate::ssh::{Fault, Talk, Typed};
use std::path::PathBuf;
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncWriteExt, BufReader};
use tokio::process::{Child, Command};
use tokio::sync::{mpsc::UnboundedReceiver, watch};
use zeroize::Zeroizing;

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Size { Desk, Full, Of(u32, u32) }

#[derive(Debug, Clone)]
pub struct Plan {
    pub name: String,
    pub uid: String,
    pub host: String,
    pub port: u16,
    /// Empty to ask. May start with a domain and a backslash.
    pub user: String,
    pub way: net::Way,
    pub size: Size,
    /// Makes the picture larger or smaller instead of telling the other computer about a new size.
    pub scale: bool,
    pub colors: u32,
    pub keys: bool,
    /// The folder to share.
    pub share: Option<std::path::PathBuf>,
    /// 0 here, 1 there, 2 nowhere, as FreeRDP counts.
    pub sound: u8,
    pub again: bool,
}

/// The programs that can do this, the best one first. Only the first two ask about certificates in a window.
const PROGRAMS: [&str; 6] = ["sdl-freerdp3", "sdl-freerdp", "xfreerdp3", "xfreerdp", "wlfreerdp3", "wlfreerdp"];

fn program() -> Option<(&'static str, PathBuf)> {
    let path = std::env::var_os("PATH").unwrap_or_default();
    let folders: Vec<PathBuf> = std::env::split_paths(&path).chain(os::PROGRAMS.iter().map(PathBuf::from)).collect();
    PROGRAMS.iter().find_map(|n| folders.iter().map(|d| (*n, d.join(n))).find(|(_, p)| p.is_file()))
}

/// What FreeRDP is told. `door` is a port on this computer that leads to the server.
fn words(plan: &Plan, client: &str, password: &str, door: Option<u16>) -> Result<Vec<Zeroizing<String>>, String> {
    let there = if plan.host.contains(':') { format!("[{}]", plan.host) } else { plan.host.clone() };
    let mut all = vec![
        match door { Some(p) => format!("/v:127.0.0.1:{p}"), None => format!("/v:{there}:{}", plan.port) },
        format!("/u:{}", plan.user),
        format!("/p:{password}"),
        format!("/t:{} - Zshell", plan.name),
        format!("/bpp:{}", plan.colors),
        match plan.size { Size::Desk => "+workarea".into(), Size::Full => "/f".into(), Size::Of(w, h) => format!("/size:{w}x{h}") },
        if plan.scale { "/smart-sizing".into() } else { "+dynamic-resolution".into() },
        format!("{}grab-keyboard", if plan.keys { '+' } else { '-' }),
        "+clipboard".into(),
        match plan.sound { 0 => "/sound".into(), n => format!("/audio-mode:{n}") },
    ];
    let mut trust = vec![];
    // Without a window for the question, a certificate is accepted the first time and has to stay the same.
    if !client.starts_with("sdl") { trust.push("tofu".to_string()) }
    if door.is_some() { trust.push(format!("name:{}", plan.host)) }
    if !trust.is_empty() { all.push(format!("/cert:{}", trust.join(","))) }
    if let Some(folder) = &plan.share { all.push(format!("/drive:Home,{}", folder.display())) }
    if plan.again { all.push("+auto-reconnect".into()) }
    // Every line is one argument, so a line break would smuggle in another one.
    if all.iter().any(|w| w.contains(['\n', '\r', '\0'])) { return Err("A name or password with a line break cannot be used.".into()) }
    Ok(all.into_iter().map(Zeroizing::new).collect())
}

/// What FreeRDP calls the reason, for people. The second value tells whether another password may help.
fn reason(word: &str) -> (String, bool) {
    let text = match word {
        "LOGON_FAILURE" | "WRONG_PASSWORD" | "AUTHENTICATION_FAILED" => return ("The server did not accept this name and password.".into(), true),
        "PASSWORD_EXPIRED" | "PASSWORD_CERTAINLY_EXPIRED" | "PASSWORD_MUST_CHANGE" => "The password has expired and has to be changed first.",
        "ACCOUNT_DISABLED" => "This account is disabled.",
        "ACCOUNT_LOCKED_OUT" => "This account is locked.",
        "ACCOUNT_EXPIRED" => "This account has expired.",
        "ACCOUNT_RESTRICTION" => "The rules for this account forbid signing in, for example with an empty password.",
        "LOGON_TYPE_NOT_GRANTED" | "INSUFFICIENT_PRIVILEGES" | "SERVER_INSUFFICIENT_PRIVILEGES" => "This user may not sign in with Remote Desktop.",
        "DNS_ERROR" | "DNS_NAME_NOT_FOUND" => "The name of the host was not found.",
        "CONNECT_FAILED" | "CONNECT_TRANSPORT_FAILED" | "TRANSPORT_CONNECT_FAILED" => "The server cannot be reached.",
        "TLS_CONNECT_FAILED" => "TLS did not work, or the certificate was not accepted.",
        "SECURITY_NEGO_CONNECT_FAILED" => "The server and FreeRDP found no common way to protect the connection.",
        "CONNECT_CANCELLED" => "Cancelled.",
        "DISCONNECTED_BY_OTHER_CONNECTION" => "Somebody else connected to this desktop.",
        "IDLE_TIMEOUT" => "The server ended the session because nothing happened for a long time.",
        "LOGON_TIMEOUT" => "Signing in took too long.",
        other => return (format!("FreeRDP says: {}.", other.to_lowercase().replace('_', " ")), false),
    };
    (text.into(), false)
}

/// Finds "ERRCONNECT_LOGON_FAILURE" and the like in a line of FreeRDP's log.
fn found(line: &str) -> Option<String> {
    ["ERRCONNECT_", "ERRINFO_"].iter().find_map(|start| {
        let rest = &line[line.find(start)? + start.len()..];
        let word: String = rest.chars().take_while(|c| c.is_ascii_uppercase() || *c == '_').collect();
        (!word.is_empty() && !matches!(word.as_str(), "SUCCESS" | "NONE" | "LOGOFF_BY_USER" | "RPC_INITIATED_DISCONNECT" | "RPC_INITIATED_LOGOFF" | "RPC_INITIATED_DISCONNECT_BY_USER")).then_some(word)
    })
}

/// Whether FreeRDP will not get any further by itself. It would show a window of its own then, which says no more than this.
fn is_end(word: &str, since: Instant) -> bool {
    match word {
        "CONNECT_CANCELLED" => false,
        // Later on this is a line that broke, and FreeRDP connects again.
        "CONNECT_FAILED" | "CONNECT_TRANSPORT_FAILED" | "TRANSPORT_CONNECT_FAILED" => since.elapsed() < Duration::from_secs(30),
        word => !reason(word).0.starts_with("FreeRDP says"),
    }
}

/// Tells the last reason FreeRDP gives.
fn listen(from: Option<impl AsyncRead + Unpin + Send + 'static>, last: &watch::Sender<Option<String>>) {
    let (Some(from), last) = (from, last.clone()) else { return };
    tokio::spawn(async move {
        let mut lines = BufReader::new(from).split(b'\n');
        while let Ok(Some(line)) = lines.next_segment().await {
            if let Some(word) = found(&String::from_utf8_lossy(&line)) { let _ = last.send(Some(word)); }
        }
    });
}

/// A port on this computer that leads through proxies and jump hosts. It closes when this is dropped.
struct Door(u16, tokio::task::JoinHandle<()>);
impl Drop for Door {
    fn drop(&mut self) { self.1.abort() }
}

async fn door(road: Road, host: String, port: u16, talk: Talk) -> Result<Door, Fault> {
    let text = |e: std::io::Error| Fault::Final(crate::remote::io_text(e));
    let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0)).await.map_err(text)?;
    let here = listener.local_addr().map_err(text)?.port();
    let road = Arc::new(road);
    Ok(Door(here, tokio::spawn(async move {
        let mut lines = tokio::task::JoinSet::new();
        while let Ok((mut near, _)) = listener.accept().await {
            let (road, host, talk) = (road.clone(), host.clone(), talk.clone());
            lines.spawn(async move {
                match road.open(&host, port).await {
                    Ok((mut far, _)) => { let _ = tokio::io::copy_bidirectional(&mut near, &mut far).await; }
                    Err(f) => talk(&f.text()),
                }
            });
        }
    })))
}

struct Run { child: Child, last: watch::Receiver<Option<String>>, since: Instant, _door: Option<Door>, _file: Option<os::rdp::Papers> }

async fn open(plan: &mut Plan, note: &mut String, talk: &Talk, out: &Outlet, typed: &Arc<Mutex<Typed>>) -> Result<Run, Fault> {
    let client = program();
    if client.is_none() && !os::rdp::HERE {
        return Err(Fault::Final("Remote Desktop needs the program FreeRDP, which is not installed. Its package is usually called freerdp.".into()));
    }
    let place = format!("{}:{}", plan.host, plan.port);
    if plan.user.is_empty() {
        let answer = out.ask(Question::User { ssh: false, host: place.clone(), software: "Remote Desktop".into(), value: String::new() }).await.ok_or(Fault::Cancelled)?;
        plan.user = answer.texts.first().map(|t| t.trim().to_string()).unwrap_or_default();
        if answer.keep { out.tell(News::User(plan.user.clone())) }
    }
    let memory = format!("password {}", plan.name);
    let mut password = None;
    // After a refusal, what is known does not help any more.
    if note.is_empty() {
        password = { let mut t = typed.lock().unwrap(); t.given.take().or_else(|| t.known(&memory)) };
        if password.is_none() { password = secrets::look_up(&plan.uid, secrets::PASSWORD, out).await }
    }
    let password = match password {
        Some(p) => p,
        None => {
            let question = Question::SignIn {
                ssh: false, host: place, user: plan.user.clone(), software: "Remote Desktop".into(), note: std::mem::take(note),
                ways: vec![Ask::Password], first: Ask::Password, keys: vec![], key: 0,
            };
            let answer = out.ask(question).await.ok_or(Fault::Cancelled)?;
            let password = answer.texts.into_iter().next().unwrap_or_default();
            if answer.keep && !plan.uid.is_empty() && let Err(e) = secrets::set(&plan.uid, secrets::PASSWORD, &plan.name, &password).await {
                out.tell(News::Notice(format!("The password was not saved. {e}")));
            }
            password
        }
    };
    typed.lock().unwrap().learn(&memory, &password);
    let door = if plan.way.proxy.is_none() && plan.way.through.is_empty() { None } else {
        Some(door(Road::build(plan.way.clone(), talk, out, typed).await?, plan.host.clone(), plan.port, talk.clone()).await?)
    };
    let port = door.as_ref().map(|d| d.0);
    let Some((client, path)) = client else {
        // Windows brings its own program, which says by itself what went wrong.
        let (child, file) = os::rdp::start(plan, &password, port).await.map_err(Fault::Final)?;
        return Ok(Run { child, last: watch::channel(None).1, since: Instant::now(), _door: door, _file: Some(file) });
    };
    let words = words(plan, client, &password, port).map_err(Fault::Final)?;

    // Other users can read the arguments of a program, so they go through a pipe. Old versions only take the password that way.
    let help = Command::new(&path).arg("--help").stdin(Stdio::null()).output().await.map_err(|e| Fault::Final(format!("Could not start {client}: {e}.")))?;
    let modern = [help.stdout, help.stderr].iter().any(|t| String::from_utf8_lossy(t).contains("/args-from"));
    let mut command = Command::new(&path);
    command.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).kill_on_drop(true);
    os::lead(&mut command);
    let input = if modern {
        command.arg("/args-from:stdin");
        Zeroizing::new(words.iter().map(|w| format!("{}\n", w.as_str())).collect::<String>())
    } else {
        command.args(words.iter().filter(|w| !w.starts_with("/p:")).map(|w| w.as_str())).args(["/d:", "/from-stdin"]);
        Zeroizing::new(format!("{}\n", password.as_str()))
    };
    let mut child = command.spawn().map_err(|e| Fault::Final(format!("Could not start {client}: {e}.")))?;
    let (sender, last) = watch::channel(None);
    listen(child.stdout.take(), &sender);
    listen(child.stderr.take(), &sender);
    if let Some(mut pipe) = child.stdin.take() { let _ = pipe.write_all(input.as_bytes()).await; }
    Ok(Run { child, last, since: Instant::now(), _door: door, _file: None })
}

/// Lets the program say goodbye to the server before it goes. Its questions are programs of their own, which go with it.
async fn stop(child: &mut Child) {
    os::stop(child, false);
    if tokio::time::timeout(Duration::from_secs(3), child.wait()).await.is_err() {
        os::stop(child, true);
        let _ = child.wait().await;
    }
}

pub async fn run(shared: Arc<Mutex<Plan>>, typed: Arc<Mutex<Typed>>, screen: Arc<Screen>, mut rx: UnboundedReceiver<ToLink>, out: Outlet) {
    let mut note = String::new();
    let talk: Talk = { let screen = screen.clone(); Arc::new(move |text: &str| screen.say(text, false)) };
    loop {
        let mut plan = shared.lock().unwrap().clone();
        out.tell(News::State(State::Connecting));
        let opened = {
            let work = open(&mut plan, &mut note, &talk, &out, &typed);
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
        let mut run = match opened {
            Ok(run) => run,
            Err(fault) => {
                out.tell(News::State(State::Lost));
                screen.say(&format!("{} Press Enter to try again.", fault.text()), true);
                if link::again(&mut rx, None).await { continue } else { return }
            }
        };
        out.tell(News::State(State::Open));
        screen.say(&format!("{} is shown in a window of its own. Disconnecting here closes it.", plan.host), false);
        // The reason that ended it. What FreeRDP writes while it is being stopped does not count.
        let (mut told, mut cause) = (true, None);
        // The code it ended with, if it ended by itself.
        let ended = loop {
            tokio::select! {
                done = run.child.wait() => break done.ok().map(|s| s.code().unwrap_or(-1)),
                more = run.last.changed(), if told => match more {
                    Ok(()) => {
                        cause = run.last.borrow_and_update().clone().filter(|w| is_end(w, run.since));
                        if cause.is_some() { stop(&mut run.child).await; break Some(-1) }
                    }
                    Err(_) => told = false,
                },
                message = rx.recv() => match message {
                    None | Some(ToLink::Hangup) => return stop(&mut run.child).await,
                    Some(ToLink::Disconnect) => { stop(&mut run.child).await; break None }
                    Some(ToLink::Again) => { stop(&mut run.child).await; break None }
                    Some(_) => {}
                },
            }
        };
        // The last lines may still be on their way.
        tokio::time::sleep(Duration::from_millis(100)).await;
        let word = cause.or_else(|| run.last.borrow().clone());
        match (ended, word) {
            // 1, 2, 11 and 12 are the ends that people choose.
            (Some(code), Some(word)) if !matches!(code, 0 | 1 | 2 | 11 | 12) => {
                let (text, password) = reason(&word);
                if password { note = text.clone() }
                out.tell(News::State(State::Lost));
                screen.say(&format!("{text} Press Enter to try again."), true);
                // A wrong password is asked for again at once, like everywhere else.
                if password { continue }
            }
            (Some(code), None) if !matches!(code, 0 | 1 | 2 | 11 | 12) => {
                out.tell(News::State(State::Lost));
                screen.say(&format!("FreeRDP stopped with the code {code}. Press Enter to try again."), true);
            }
            _ => {
                out.tell(News::State(State::Ended(None)));
                screen.say("The session ended. Press Enter to connect again.", false);
            }
        }
        if !link::again(&mut rx, None).await { return }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn plan() -> Plan {
        Plan {
            name: "office".into(), uid: String::new(), host: "pc.example".into(), port: 3389, user: "HOME\\ann".into(), way: Default::default(),
            size: Size::Of(1280, 800), scale: false, colors: 32, keys: true, share: None, sound: 2, again: false,
        }
    }

    #[test]
    fn arguments() {
        let all = |p: &Plan, client, door| words(p, client, "a b", door).unwrap().iter().map(|w| w.to_string()).collect::<Vec<_>>();
        let direct = all(&plan(), "sdl-freerdp3", None);
        for w in ["/v:pc.example:3389", "/u:HOME\\ann", "/p:a b", "/size:1280x800", "+dynamic-resolution", "+grab-keyboard", "/audio-mode:2"] {
            assert!(direct.iter().any(|d| d == w), "{w} in {direct:?}");
        }
        assert!(!direct.iter().any(|d| d.starts_with("/cert")));
        let through = all(&Plan { host: "::1".into(), scale: true, keys: false, sound: 0, ..plan() }, "xfreerdp3", Some(4000));
        for w in ["/v:127.0.0.1:4000", "/cert:tofu,name:::1", "/smart-sizing", "-grab-keyboard", "/sound"] {
            assert!(through.iter().any(|d| d == w), "{w} in {through:?}");
        }
        assert_eq!(all(&Plan { host: "::1".into(), ..plan() }, "xfreerdp3", None)[0], "/v:[::1]:3389");
        assert!(words(&plan(), "xfreerdp3", "a\n/f", None).is_err());
    }

    #[test]
    fn reasons() {
        assert_eq!(found("[ERROR][com.freerdp.core] - ERRCONNECT_LOGON_FAILURE [0x00020014]").as_deref(), Some("LOGON_FAILURE"));
        assert_eq!(found("ERRINFO_LOGOFF_BY_USER (0x0000000C)"), None);
        assert_eq!(found("nothing here"), None);
        assert!(reason("LOGON_FAILURE").1 && is_end("LOGON_FAILURE", Instant::now()));
        assert!(is_end("CONNECT_FAILED", Instant::now()) && !is_end("CONNECT_CANCELLED", Instant::now()) && !is_end("SOMETHING_NEW", Instant::now()));
        assert_eq!(reason("SOMETHING_NEW").0, "FreeRDP says: something new.");
    }
}
