//! Shows every SSH packet in the terminal, for people who look for a problem. The library only writes such things
//! into a log, so this is a log which knows what connection a line is about.

use crate::ssh::Talk;
use log::{LevelFilter, Log, Metadata, Record};
use std::collections::HashMap;
use std::sync::Mutex;
use tokio::task::Id;

/// The task of a connection, and who wants to know.
static WATCHED: Mutex<Option<HashMap<Id, Talk>>> = Mutex::new(None);

struct Tap;
static TAP: Tap = Tap;

impl Log for Tap {
    fn enabled(&self, about: &Metadata) -> bool { about.target().starts_with("russh") }
    fn flush(&self) {}
    fn log(&self, record: &Record) {
        if !self.enabled(record.metadata()) { return }
        let Some(id) = tokio::task::try_id() else { return };
        let talk = WATCHED.lock().unwrap().as_ref().and_then(|w| w.get(&id).cloned());
        // Other lines of the library can hold secrets, so only these ones pass.
        if let Some(talk) = talk && let Some(line) = words(&record.args().to_string()) { talk(&line) }
    }
}

/// "> msg type 94, len 12" in words.
fn words(line: &str) -> Option<String> {
    let (way, rest) = line.split_once(" msg type ")?;
    let way = match way.trim() { ">" => "Sent", "<" => "Received", _ => return None };
    let number: u8 = rest.trim_start_matches("Some(").chars().take_while(char::is_ascii_digit).collect::<String>().parse().ok()?;
    let len = rest.split_once("len ").map(|(_, l)| l.chars().take_while(char::is_ascii_digit).collect::<String>()).unwrap_or_default();
    Some(format!("{way} {}, {len} bytes", name(number)))
}

fn name(number: u8) -> String {
    let known = match number {
        1 => "DISCONNECT", 2 => "IGNORE", 3 => "UNIMPLEMENTED", 4 => "DEBUG", 5 => "SERVICE_REQUEST", 6 => "SERVICE_ACCEPT", 7 => "EXT_INFO",
        20 => "KEXINIT", 21 => "NEWKEYS", 30..=49 => return format!("key exchange message {number}"),
        50 => "USERAUTH_REQUEST", 51 => "USERAUTH_FAILURE", 52 => "USERAUTH_SUCCESS", 53 => "USERAUTH_BANNER", 60..=66 => return format!("sign-in message {number}"),
        80 => "GLOBAL_REQUEST", 81 => "REQUEST_SUCCESS", 82 => "REQUEST_FAILURE",
        90 => "CHANNEL_OPEN", 91 => "CHANNEL_OPEN_CONFIRMATION", 92 => "CHANNEL_OPEN_FAILURE", 93 => "CHANNEL_WINDOW_ADJUST", 94 => "CHANNEL_DATA",
        95 => "CHANNEL_EXTENDED_DATA", 96 => "CHANNEL_EOF", 97 => "CHANNEL_CLOSE", 98 => "CHANNEL_REQUEST", 99 => "CHANNEL_SUCCESS", 100 => "CHANNEL_FAILURE",
        _ => return format!("message {number}"),
    };
    known.into()
}

/// Lasts as long as the connection.
#[derive(Debug)]
pub struct Watching(Id);

/// Has to be called from the task of the connection.
pub fn watch(talk: Talk) -> Option<Watching> {
    let id = tokio::task::try_id()?;
    let _ = log::set_logger(&TAP);
    WATCHED.lock().unwrap().get_or_insert_default().insert(id, talk);
    log::set_max_level(LevelFilter::Debug);
    Some(Watching(id))
}

impl Drop for Watching {
    fn drop(&mut self) {
        let mut all = WATCHED.lock().unwrap();
        let Some(all) = all.as_mut() else { return };
        all.remove(&self.0);
        if all.is_empty() { log::set_max_level(LevelFilter::Off) }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_packets_are_told() {
        assert_eq!(words("> msg type 94, len 12").as_deref(), Some("Sent CHANNEL_DATA, 12 bytes"));
        assert_eq!(words("< msg type Some(31), seqn 3, len 700").as_deref(), Some("Received key exchange message 31, 700 bytes"));
        assert_eq!(words("sign_request: [1, 2]"), None);
    }
}
