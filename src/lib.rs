//! Zshell, an SSH terminal, and Zftp, its file window. Both are one program with two kinds of window.

mod app;
mod card;
mod clock;
mod cloud;
mod config;
#[cfg_attr(windows, allow(dead_code))]
mod desktop;
mod ftp;
mod gss;
mod guard;
mod keymap;
mod keys;
mod known;
mod layout;
mod line;
mod link;
mod log;
mod modem;
mod net;
mod options;
mod os;
mod paint;
mod plan;
mod print;
mod pty;
mod remote;
mod scheme;
mod scp;
mod screen;
mod script;
mod secrets;
mod ssh;
mod store;
mod telnet;
mod trace;
mod transfer;
mod tunnel;
mod update;
mod vault;
mod watch;
mod window;
mod x11;

use slint::{ComponentHandle, ModelRc, VecModel};

slint::include_modules!();

fn model<T: Clone + 'static>(rows: Vec<T>) -> ModelRc<T> {
    ModelRc::new(VecModel::from(rows))
}

/// Which window opens first: `zshell` or `zftp`.
#[derive(Clone, Copy, PartialEq)]
pub enum Start {
    Terminal,
    Files,
}

pub use app::run;

/// Before anything else happens.
pub fn begin() {
    os::begin();
    os::program();
}

pub use os::tell;
pub use os::install::{install, uninstall};
#[cfg(windows)]
pub use os::install::register;
