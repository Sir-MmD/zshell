//! Scripts that work the terminal. They are Python files and run in a process of their own, which talks
//! to this one over a socket: one question and one answer per line, as JSON.

use crate::os::{self, bridge::Bridge};
use crate::screen::{Heard, Screen};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::sync::mpsc::UnboundedReceiver;
use tokio::sync::oneshot;

/// Makes the objects of a script and runs it.
const HELPER: &str = include_str!("../assets/xsh.py");

/// The terminal a script works with.
pub struct Place {
    pub pane: i32,
    pub screen: Arc<Screen>,
    pub heard: UnboundedReceiver<Heard>,
}

pub enum Reply {
    Value(Value),
    /// The script goes on in another terminal.
    Moved(Place),
    Fault(String),
}

/// Questions only the window can answer: pane, name, arguments, and where the answer goes.
pub type Desk = Arc<dyn Fn(i32, String, Vec<Value>, oneshot::Sender<Reply>) + Send + Sync>;

/// Takes the commands for colors and movements out of printed text.
#[derive(Default)]
pub struct Plain { at: Esc }

#[derive(Default, Clone, Copy, PartialEq)]
enum Esc {
    #[default]
    Text,
    Start,
    Csi,
    /// A text for the terminal, which ends with BEL or ESC \.
    Text2,
    TextEnd,
    /// One more character belongs to it.
    One,
}

impl Plain {
    pub fn read(&mut self, text: &str) -> String {
        let mut out = String::with_capacity(text.len());
        for c in text.chars() {
            self.at = match (self.at, c) {
                (Esc::Text2, '\x07') => Esc::Text,
                (Esc::Text2, '\x1b') => Esc::TextEnd,
                (Esc::Text2, _) => Esc::Text2,
                (Esc::TextEnd, '\\') | (Esc::One, _) => Esc::Text,
                (_, '\x1b') => Esc::Start,
                (Esc::Start | Esc::TextEnd, '[') => Esc::Csi,
                (Esc::Start | Esc::TextEnd, ']' | 'P' | '^' | '_' | 'X') => Esc::Text2,
                (Esc::Start | Esc::TextEnd, '(' | ')' | '*' | '+' | '#' | '%' | ' ') => Esc::One,
                (Esc::Start | Esc::TextEnd, _) => Esc::Text,
                (Esc::Csi, '@'..='~') => Esc::Text,
                (Esc::Csi, _) => Esc::Csi,
                (Esc::Text, c) => {
                    if c >= ' ' || matches!(c, '\n' | '\r' | '\t') { out.push(c) }
                    Esc::Text
                }
            };
        }
        out
    }
}

/// The text a script has not looked at yet.
#[derive(Default)]
struct Seen { text: String, plain: Plain }

impl Seen {
    fn add(&mut self, heard: Heard) {
        let Heard::Output(text) = heard else { return };
        let text = self.plain.read(&text);
        self.text.push_str(&text);
        // Scripts that never wait must not fill the memory.
        if self.text.len() > 1 << 20 {
            let cut = self.text.ceil_char_boundary(self.text.len() - (1 << 19));
            self.text.drain(..cut);
        }
    }

    /// The number of the text that comes first, from 1 on.
    fn find(&mut self, wanted: &[String]) -> Option<usize> {
        let (i, end) = wanted.iter().enumerate().filter_map(|(i, w)| self.text.find(w.as_str()).map(|at| (at, i, at + w.len()))).min().map(|(_, i, end)| (i, end))?;
        self.text.drain(..end);
        Some(i + 1)
    }
}

/// Runs a script until it ends. Returns what went wrong, if anything did.
pub async fn run(path: PathBuf, arguments: Vec<String>, mut place: Place, desk: Desk) -> Result<(), String> {
    match path.extension().map(|e| e.to_string_lossy().to_lowercase()).as_deref() {
        Some("js" | "vbs") => return Err("Scripts in JavaScript and VBScript need the script engine of Windows, which Zshell does not use. Python scripts work here.".into()),
        _ if !path.is_file() => return Err(format!("There is no file {}.", path.display())),
        _ => {}
    }
    let bridge = Bridge::new().await.map_err(|e| e.to_string())?;
    let mut started = Err(std::io::ErrorKind::NotFound.into());
    for program in os::PYTHON {
        let mut command = tokio::process::Command::new(program[0]);
        command.args(&program[1..]).arg("-c").arg(HELPER).arg(&path).args(&arguments).env("PYTHONIOENCODING", "utf-8");
        if let Some(folder) = path.parent().filter(|f| f.is_dir()) { command.current_dir(folder); }
        command.stdin(std::process::Stdio::null()).stdout(std::process::Stdio::null()).stderr(std::process::Stdio::piped()).kill_on_drop(true);
        bridge.lend(&mut command);
        os::hidden(&mut command);
        started = command.spawn();
        if !matches!(&started, Err(e) if e.kind() == std::io::ErrorKind::NotFound) { break }
    }
    let mut child = started.map_err(|e| match e.kind() {
        std::io::ErrorKind::NotFound => "Scripts need Python 3, which is not installed.".to_string(),
        _ => format!("The script did not start: {e}"),
    })?;
    let mut stderr = child.stderr.take().expect("it was asked for");
    let faults = tokio::spawn(async move { let mut all = String::new(); let _ = (&mut stderr).take(16 << 10).read_to_string(&mut all).await; all });
    // Something may stand in for Python that only says that it is not there.
    let line = tokio::select! {
        line = bridge.open() => line.map_err(|e| e.to_string())?,
        _ = child.wait() => return Err(match faults.await.unwrap_or_default().trim() { "" => "The script did not start.".into(), said => said.to_string() }),
    };
    let (read, mut write) = tokio::io::split(line);
    let mut lines = BufReader::new(read).lines();
    let mut seen = Seen::default();
    loop {
        let line = tokio::select! {
            line = lines.next_line() => line.ok().flatten(),
            Some(heard) = place.heard.recv() => { seen.add(heard); continue }
        };
        let Some(line) = line else { break };
        let Ok((what, args)) = serde_json::from_str::<(String, Vec<Value>)>(&line) else { break };
        let answer = match answer(&what, args, &mut place, &mut seen, &desk).await { Ok(v) => json!([true, v]), Err(e) => json!([false, e]) };
        if write.write_all(format!("{answer}\n").as_bytes()).await.is_err() { break }
    }
    let status = child.wait().await.map_err(|e| e.to_string())?;
    let said = faults.await.unwrap_or_default();
    if status.success() { return Ok(()) }
    Err(if said.trim().is_empty() { "The script ended with an error.".into() } else { said.trim().to_string() })
}

async fn answer(what: &str, args: Vec<Value>, place: &mut Place, seen: &mut Seen, desk: &Desk) -> Result<Value, String> {
    let text = |i: usize| args.get(i).and_then(Value::as_str).unwrap_or_default();
    let number = |i: usize| args.get(i).and_then(Value::as_f64).unwrap_or_default();
    let yes = |i: usize| args.get(i).and_then(Value::as_bool).unwrap_or_default();
    Ok(match what {
        "Send" => { place.screen.send(text(0).replace("\r\n", "\r").replace('\n', "\r")); Value::Null }
        "Clear" => { place.screen.clear(yes(0), yes(1)); Value::Null }
        "Get" => place.screen.part([0, 1, 2, 3].map(|i| number(i).max(1.0) as usize)).into(),
        "WaitForStrings" => {
            let wanted: Vec<String> = args.first().and_then(Value::as_array).into_iter().flatten().filter_map(|v| v.as_str()).map(String::from).collect();
            let limit = number(1);
            let end = (limit > 0.0).then(|| tokio::time::Instant::now() + Duration::from_secs_f64((limit / 1000.0).min(1e7)));
            loop {
                while let Ok(heard) = place.heard.try_recv() { seen.add(heard) }
                if let Some(n) = seen.find(&wanted) { return Ok(n.into()) }
                let more = match end { Some(end) => tokio::time::timeout_at(end, place.heard.recv()).await, None => Ok(place.heard.recv().await) };
                match more {
                    Ok(Some(heard)) => seen.add(heard),
                    Ok(None) => return Err("The terminal was closed.".into()),
                    Err(_) => return Ok(0.into()),
                }
            }
        }
        "CurrentRow" => place.screen.cursor().0.into(),
        "CurrentRowInScreen" => place.screen.cursor().1.into(),
        "CurrentColumn" => place.screen.cursor().2.into(),
        "Rows" => place.screen.size().rows.into(),
        "Columns" => place.screen.size().cols.into(),
        "IsAltScreen" => place.screen.is_alternate().into(),
        _ => {
            let (send, receive) = oneshot::channel();
            desk(place.pane, what.into(), args, send);
            match receive.await.map_err(|_| "Cancelled.".to_string())? {
                Reply::Value(v) => v,
                Reply::Fault(e) => return Err(e),
                Reply::Moved(new) => { *place = new; *seen = Seen::default(); true.into() }
            }
        }
    })
}

/// Writes down what the user types, as a script that does the same again.
#[derive(Default)]
pub struct Recorder { line: String, plain: Plain, typed: Option<Step>, steps: Vec<Step> }

/// The prompt, what was typed after it, and whether that is a secret.
type Step = (String, String, bool);


impl Recorder {
    /// `line` is what stands before the cursor already.
    pub fn new(line: String) -> Recorder { Recorder { line, ..Default::default() } }

    pub fn hear(&mut self, heard: Heard) {
        match heard {
            Heard::Output(text) => {
                self.line.push_str(&self.plain.read(&text));
                if let Some(at) = self.line.rfind(['\n', '\r']) { self.line.drain(..=at); }
            }
            Heard::Typed(text) => {
                let line = self.line.to_lowercase();
                let secret = ["password", "passphrase", "passcode", "pin:", "token", "secret", "code:"].iter().any(|w| line.contains(w));
                let (_, typed, _) = self.typed.get_or_insert_with(|| (prompt(&self.line), String::new(), secret));
                if !secret { typed.push_str(&text) }
                if text.contains(['\r', '\n']) || text.chars().any(|c| c < ' ' && c != '\t') { self.steps.extend(self.typed.take()) }
            }
        }
    }

    pub fn script(mut self) -> String {
        self.steps.extend(self.typed.take());
        let mut out = String::from("# Recorded with Zshell\n\ndef Main():\n    xsh.Screen.Synchronous = True\n");
        for (wait, typed, secret) in self.steps {
            if !wait.is_empty() { out.push_str(&format!("    xsh.Screen.WaitForString({})\n", quoted(&wait))) }
            if secret {
                // Passwords do not belong into a file.
                out.push_str(&format!("    xsh.Screen.Send(xsh.Dialog.Prompt({}, \"Script\", \"\", True) + \"\\r\")\n", quoted(if wait.trim().is_empty() { "Password:" } else { &wait })));
            } else {
                out.push_str(&format!("    xsh.Screen.Send({})\n", quoted(&typed)));
            }
        }
        out.push_str("    xsh.Screen.Synchronous = False\n");
        out
    }
}

/// The end of a prompt. Its beginning can hold a folder or time that is different the next time.
fn prompt(line: &str) -> String {
    let end = line.trim_end();
    let last = end.rsplit([' ', '/', '~']).next().unwrap_or(end);
    let last = if last.is_empty() { end } else { last };
    let last: String = last.chars().rev().take(20).collect::<Vec<_>>().into_iter().rev().collect();
    if last.is_empty() { last } else { last + &line[end.len()..] }
}

fn quoted(text: &str) -> String {
    // JSON and Python write texts the same way, except for characters outside of the first plane.
    let mut out = String::from("\"");
    for c in text.chars() {
        match c {
            '"' | '\\' => { out.push('\\'); out.push(c) }
            '\r' => out.push_str("\\r"),
            '\n' => out.push_str("\\n"),
            '\t' => out.push_str("\\t"),
            c if c < ' ' || c == '\x7f' => out.push_str(&format!("\\x{:02x}", c as u32)),
            c => out.push(c),
        }
    }
    out + "\""
}

/// The scripts in this folder, by name.
pub fn list(folder: &Path) -> Vec<PathBuf> {
    let mut all: Vec<PathBuf> = std::fs::read_dir(folder).into_iter().flatten().flatten().map(|e| e.path()).filter(|p| p.extension().is_some_and(|e| e == "py")).collect();
    all.sort();
    all
}

/// Splits parameters at spaces, except between quotation marks.
pub fn words(text: &str) -> Vec<String> {
    let (mut all, mut now, mut quote, mut any) = (vec![], String::new(), None, false);
    for c in text.chars() {
        match (quote, c) {
            (Some(q), c) if c == q => quote = None,
            (None, '"' | '\'') => { quote = Some(c); any = true }
            (None, c) if c.is_whitespace() => { if any || !now.is_empty() { all.push(std::mem::take(&mut now)) } any = false }
            (_, c) => now.push(c),
        }
    }
    if any || !now.is_empty() { all.push(now) }
    all
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::screen::ToLink;

    #[test]
    fn text_without_commands() {
        let mut p = Plain::default();
        assert_eq!(p.read("\x1b[1;32mme@host\x1b[0"), "me@host");
        assert_eq!(p.read("m:~$ \x1b]0;title\x07ls\x1b(B\r\n\x1b]7;x\x1b\\ok"), ":~$ ls\r\nok");
        assert_eq!(words("a 'b c' \"\" d"), ["a", "b c", "", "d"]);
    }

    #[test]
    fn recordings_become_scripts() {
        let mut r = Recorder::new("me@host:~$ ".into());
        for c in ["l", "s", "\r"] {
            r.hear(Heard::Typed(c.into()));
            r.hear(Heard::Output(c.into()));
        }
        r.hear(Heard::Output("\r\nfile\r\n[sudo] password for me: ".into()));
        r.hear(Heard::Typed("secret\r".into()));
        let text = r.script();
        assert!(text.contains("WaitForString(\"$ \")\n    xsh.Screen.Send(\"ls\\r\")"), "{text}");
        assert!(!text.contains("secret") && text.contains("xsh.Dialog.Prompt("), "{text}");
    }

    #[tokio::test]
    async fn a_script_talks_to_the_terminal() {
        let (screen, mut sent) = crate::screen::tests::screen(80, 24);
        let path = std::env::temp_dir().join(format!("zshell-test-{}.py", crate::store::new_uid()));
        std::fs::write(&path, r#"
import xsh as same
def Main():
    assert same is xsh and xsh.Session.GetArgumentList() == ["one", "two words"]
    xsh.Screen.Synchronous = True
    xsh.Screen.Send("ls\n")
    assert xsh.Screen.WaitForStrings(["nothing", "$ "], 5000) == 2
    row = xsh.Screen.CurrentRow
    assert xsh.Screen.Get(row - 1, 1, row - 1, 80) == "file", xsh.Screen.Get(row - 1, 1, row - 1, 80)
    assert xsh.Screen.WaitForStrings("never", 50) == 0
    xsh.Session.LogFilePath = "/tmp/a"
    xsh.Session.LogFilePath("/tmp/b")
    raise ValueError(xsh.Session.TabText + str(xsh.Screen.Columns))
"#).unwrap();
        let place = Place { pane: 7, heard: screen.listen(), screen: screen.clone() };
        let desk: Desk = Arc::new(|pane, what, args, reply| {
            assert_eq!(pane, 7);
            let _ = reply.send(Reply::Value(if what == "LogFilePath=" { assert!(args[0].as_str().unwrap().starts_with("/tmp/")); Value::Null } else { "tab".into() }));
        });
        let work = tokio::spawn(run(path.clone(), words("one 'two words'"), place, desk));
        loop {
            match sent.recv().await { Some(ToLink::Bytes(b)) if b == b"ls\r" => break, Some(_) => {} None => panic!() }
        }
        screen.feed(b"ls\r\nfile\r\n\x1b[1;32mme\x1b[0m$ ");
        let end = tokio::time::timeout(Duration::from_secs(20), work).await.unwrap().unwrap();
        let _ = std::fs::remove_file(path);
        assert_eq!(end.unwrap_err(), "line 13: ValueError: tab80");
    }
}
