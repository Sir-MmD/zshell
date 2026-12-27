//! What Linux and macOS have in common.

pub mod agent;
pub mod bridge;
pub mod files;
pub mod rdp;
pub mod serial;
pub mod shell;
pub mod ticket;
pub mod urgent;

use tokio::process::{Child, Command};

/// The program leads a group of its own, so that whatever it starts goes with it.
pub fn lead(command: &mut Command) { command.process_group(0); }

/// Asks a program that leads its group to end, or makes it.
pub fn stop(child: &mut Child, now: bool) {
    let Some(pid) = child.id().map(|p| p as i32) else { return };
    // SAFETY: the process was not waited for yet, so the number is still its own, and it leads its own group.
    unsafe { libc::kill(-pid, if now { libc::SIGKILL } else { libc::SIGTERM }) };
}

/// A program that works in the background. Only Windows would show a window for it.
pub fn hidden(_: &mut Command) {}
