//! A shell on this computer.

use crate::link::{News, Outlet, State};
use crate::os::shell::Shell;
use crate::screen::{Screen, ToLink};
use std::path::PathBuf;
use std::sync::Arc;
use tokio::sync::mpsc::UnboundedReceiver;

#[derive(Debug, Clone, Default)]
pub struct Plan {
    /// Empty for the user's login shell.
    pub shell: String,
    pub folder: Option<PathBuf>,
    pub term: String,
}

/// Stand in for exit codes, which are never this low.
const RESTART: i32 = i32::MIN;
const STOPPED: i32 = i32::MIN + 1;

pub async fn run(plan: Plan, screen: Arc<Screen>, mut rx: UnboundedReceiver<ToLink>, out: Outlet) {
    loop {
        let begin = std::time::Instant::now();
        let end = one(&plan, &screen, &mut rx, &out).await;
        let code = match end {
            Ok(None) => return,
            Ok(Some(RESTART)) => continue,
            Ok(Some(code)) => {
                // A shell that lived for a moment and ended well was closed on purpose.
                if code == 0 && begin.elapsed().as_secs() >= 1 {
                    out.tell(News::State(State::Closed));
                    return;
                }
                let how = if code == STOPPED { "was stopped".into() } else { format!("ended with code {code}") };
                screen.say(&format!("The shell {how}. Press Enter to start it again."), false);
                code
            }
            Err(e) => {
                screen.say(&format!("Could not start the shell: {e}. Press Enter to try again."), true);
                -1
            }
        };
        out.tell(News::State(State::Ended(Some(code as u32))));
        if !crate::link::again(&mut rx, None).await {
            return;
        }
    }
}

/// Runs one shell. `None` when the tab was closed, otherwise the exit code.
async fn one(plan: &Plan, screen: &Arc<Screen>, rx: &mut UnboundedReceiver<ToLink>, out: &Outlet) -> std::io::Result<Option<i32>> {
    let env = [("TERM", plan.term.as_str()), ("COLORTERM", "truecolor"), ("TERM_PROGRAM", "zshell")];
    let mut shell = Shell::start(&plan.shell, plan.folder.clone(), &env, screen.size())?;
    out.tell(News::Process(shell.pid()));
    out.tell(News::State(State::Open));
    let mut buffer = vec![0; 64 * 1024];
    let mut waiting: Vec<u8> = Vec::new();
    // What stands in for the code of a shell that did not end by itself.
    let instead = loop {
        tokio::select! {
            // Zero bytes or an error both mean the shell is gone.
            got = shell.read(&mut buffer) => match got {
                Ok(n) if n > 0 => screen.feed(&buffer[..n]),
                _ => break Some(None),
            },
            sent = shell.write(&waiting), if !waiting.is_empty() => match sent {
                Ok(n) => { waiting.drain(..n); }
                Err(_) => break Some(None),
            },
            message = rx.recv() => match message {
                None | Some(ToLink::Hangup) => break None,
                Some(ToLink::Bytes(b)) => waiting.extend(b),
                Some(ToLink::Resize(size)) => shell.resize(size),
                Some(ToLink::Again) => break Some(Some(RESTART)),
                Some(ToLink::Disconnect) => break Some(Some(STOPPED)),
                Some(_) => {}
            },
        }
    };
    let code = shell.end(instead == Some(None)).await;
    Ok(instead.map(|i| i.unwrap_or(code)))
}
