//! The SSH agent: the one of Windows, or Pageant.

use russh::keys::agent::client::{AgentClient, AgentStream};
use tokio::net::windows::named_pipe::ClientOptions;

pub const MISSING: &str = "There is no SSH agent. Start the service \"OpenSSH Authentication Agent\", or Pageant.";

type Line = Box<dyn AgentStream + Send + Unpin>;

/// A line to the agent. `None` when there is none.
pub async fn line() -> Option<Line> {
    let own = std::env::var("SSH_AUTH_SOCK").ok().filter(|p| p.starts_with(r"\\.\pipe\"));
    if let Ok(pipe) = ClientOptions::new().open(own.as_deref().unwrap_or(r"\\.\pipe\openssh-ssh-agent")) { return Some(Box::new(pipe)) }
    Some(Box::new(pageant::PageantStream::new().await.ok()?))
}

pub async fn client() -> Option<AgentClient<Line>> { Some(AgentClient::connect(line().await?)) }
