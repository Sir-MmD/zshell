//! The line between a script and this program: a port of this computer, with a word that only the script knows.

use std::io::{Error, Result};
use std::time::Duration;
use tokio::io::AsyncReadExt;
use tokio::net::{TcpListener, TcpStream};
use tokio::process::Command;

pub struct Bridge { door: TcpListener, word: String }

impl Bridge {
    pub async fn new() -> Result<Bridge> {
        let word: [u8; 16] = rand::random();
        Ok(Bridge { door: TcpListener::bind(("127.0.0.1", 0)).await?, word: word.iter().map(|b| format!("{b:02x}")).collect() })
    }

    /// Tells the program that is about to start where to call.
    pub fn lend(&self, command: &mut Command) {
        let port = self.door.local_addr().map_or(0, |a| a.port());
        command.env("ZSHELL_SCRIPT", format!("{port}:{}", self.word));
    }

    /// The line, once the program has called.
    pub async fn open(self) -> Result<TcpStream> {
        let work = async {
            loop {
                let (mut line, _) = self.door.accept().await?;
                let mut said = vec![0; self.word.len() + 1];
                let heard = tokio::time::timeout(Duration::from_secs(5), line.read_exact(&mut said)).await;
                if matches!(heard, Ok(Ok(_))) && said == [self.word.as_bytes(), b"\n"].concat() { line.set_nodelay(true)?; return Ok(line) }
            }
        };
        tokio::time::timeout(Duration::from_secs(30), work).await.unwrap_or_else(|_| Err(Error::other("Python did not answer in time.")))
    }
}
