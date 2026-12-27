//! A shell in a terminal of the system.

use crate::screen::Size;
use alacritty_terminal::event::OnResize;
use alacritty_terminal::tty::{self, ChildEvent, EventedPty, Options, Pty};
use std::fs::File;
use std::io::{ErrorKind, Read, Result, Write};
use std::path::PathBuf;
use tokio::io::unix::AsyncFd;

pub struct Shell { pty: Pty, file: AsyncFd<File> }

impl Shell {
    /// `program` is empty for the user's own shell.
    pub fn start(program: &str, folder: Option<PathBuf>, env: &[(&str, &str)], size: Size) -> Result<Shell> {
        let options = Options {
            shell: (!program.is_empty()).then(|| tty::Shell::new(program.into(), vec![])),
            working_directory: folder.filter(|f| f.is_dir()),
            drain_on_exit: true,
            env: env.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect(),
        };
        let pty = tty::new(&options, size.window(), 0)?;
        // SAFETY: this owns its copy of the descriptor and keeps it open until it is dropped.
        let file = unsafe { AsyncFd::register(pty.file().try_clone()?)? };
        Ok(Shell { pty, file })
    }

    pub fn pid(&self) -> u32 { self.pty.child().id() }
    pub fn resize(&mut self, size: Size) { self.pty.on_resize(size.window()) }

    /// Zero bytes mean that the shell is gone.
    pub async fn read(&self, buffer: &mut [u8]) -> Result<usize> {
        loop {
            match self.file.readable().await?.try_io(|f| f.get_ref().read(buffer)) {
                Ok(Err(e)) if e.kind() == ErrorKind::Interrupted => {}
                // Linux tells of the end with an error.
                Ok(done) => return Ok(done.unwrap_or(0)),
                Err(_) => {}
            }
        }
    }

    pub async fn write(&self, bytes: &[u8]) -> Result<usize> {
        loop {
            match self.file.writable().await?.try_io(|f| f.get_ref().write(bytes)) {
                Ok(Err(e)) if e.kind() == ErrorKind::Interrupted => {}
                Ok(done) => return done,
                Err(_) => {}
            }
        }
    }

    /// Ends the shell. With `wait` it has ended by itself, and this is its code.
    pub async fn end(self, wait: bool) -> i32 {
        let Shell { mut pty, file } = self;
        drop(file);
        // Waiting can take a moment, which must not hold up other sessions.
        let done = tokio::task::spawn_blocking(move || {
            let mut code = 0;
            for _ in 0..if wait { 50 } else { 0 } {
                if let Some(ChildEvent::Exited(status)) = pty.next_child_event() {
                    code = status.and_then(|s| s.code()).unwrap_or(-1);
                    break;
                }
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
            drop(pty);
            code
        });
        done.await.unwrap_or(-1)
    }
}
