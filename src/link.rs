//! What every kind of connection has in common: news for the window, and questions for the user.

use crate::screen::ToLink;
use crate::tunnel::Live;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::mpsc::UnboundedReceiver;
use tokio::sync::oneshot;
use zeroize::Zeroizing;

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum State {
    Connecting,
    Open,
    /// The connection broke.
    Lost,
    /// The other side ended it, with this code.
    Ended(Option<u32>),
    /// Nothing left to show, the pane can go.
    Closed,
}

/// Facts about an open connection.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Details {
    pub route: String,
    pub sign_in: String,
    pub host_key: String,
    pub cipher: String,
    pub exchange: String,
    /// What the server calls itself.
    pub software: String,
    /// The addresses at both ends of the line.
    pub here: String,
    pub there: String,
}

pub enum News {
    State(State),
    Details(Details),
    Delay(Duration),
    Tunnels(Vec<Arc<Live>>),
    Ask(Ask),
    /// The user wants this name remembered in the session.
    User(String),
    /// The number of the process of a local shell.
    Process(u32),
    /// The open connection, for file lists and panes that share it. Empty when it is gone.
    Server(std::sync::Weak<crate::ssh::Base>),
    /// Something that belongs in a message, not in the terminal.
    Notice(String),
    /// The login worked, but the user needs to know the secret was not saved.
    SaveFailed(String),
}

pub struct Ask {
    pub what: Question,
    pub reply: oneshot::Sender<Answer>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Question {
    HostKey {
        host: String,
        kind: String,
        print: String,
        md5: String,
        /// The key as a small picture of letters.
        art: String,
        /// The fingerprint on file, if this host had another key before.
        before: Option<String>,
    },
    /// The user name, answered with one text.
    User { ssh: bool, host: String, software: String, value: String },
    /// How to sign in. Answered with a password or the passphrase of `key`.
    SignIn {
        /// Whether an SSH server asks.
        ssh: bool,
        host: String,
        user: String,
        software: String,
        note: String,
        /// What the server accepts.
        ways: Vec<Way>,
        first: Way,
        /// Key files to choose from, and the one to start with.
        keys: Vec<std::path::PathBuf>,
        key: usize,
    },
    /// One of several things, such as a port. Answered with its text.
    Choice { title: String, label: String, choices: Vec<String>, now: usize },
    /// Questions the server thought up.
    Fields { title: String, note: String, fields: Vec<Field> },
}

#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub enum Way {
    #[default]
    Password,
    Key,
    Questions,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Field {
    pub label: String,
    pub value: String,
    pub secret: bool,
}

#[derive(Debug, Default)]
pub struct Answer {
    pub texts: Vec<Zeroizing<String>>,
    /// Save the password or name, or trust the host key from now on.
    pub keep: bool,
    pub way: Way,
    pub key: Option<std::path::PathBuf>,
}

type Send = dyn Fn(u64, News) + std::marker::Send + Sync;

#[derive(Clone)]
pub struct Outlet {
    pub pane: u64,
    pub send: Arc<Send>,
}

impl Outlet {
    pub fn tell(&self, news: News) {
        (self.send)(self.pane, news);
    }

    /// Asks the user. `None` when they cancelled.
    pub async fn ask(&self, what: Question) -> Option<Answer> {
        let (reply, answer) = oneshot::channel();
        self.tell(News::Ask(Ask { what, reply }));
        answer.await.ok()
    }
}

/// Waits for Enter, for the user asking to connect again, or for `limit` to pass.
/// Returns false when the pane was closed.
pub async fn again(rx: &mut UnboundedReceiver<ToLink>, limit: Option<Duration>) -> bool {
    let end = limit.map(|l| tokio::time::Instant::now() + l);
    let mut end = end;
    loop {
        let message = match end {
            Some(end) => match tokio::time::timeout_at(end, rx.recv()).await {
                Ok(m) => m,
                Err(_) => return true,
            },
            None => rx.recv().await,
        };
        match message {
            None | Some(ToLink::Hangup) => return false,
            Some(ToLink::Again) => return true,
            // The user does not want the next try to come by itself.
            Some(ToLink::Disconnect) => end = None,
            Some(ToLink::Bytes(b)) if b.contains(&b'\r') => return true,
            Some(_) => {}
        }
    }
}
