//! The SSH agent, which is behind a socket.

use russh::keys::agent::client::{AgentClient, AgentStream};
use tokio::net::UnixStream;

pub const MISSING: &str = "There is no SSH agent. Start one with your desktop, or with \"ssh-agent\".";

/// A line to the agent, to pass on to a server. `None` when there is none.
pub async fn line() -> Option<UnixStream> { UnixStream::connect(std::env::var_os("SSH_AUTH_SOCK")?).await.ok() }

pub async fn client() -> Option<AgentClient<Box<dyn AgentStream + Send + Unpin>>> { Some(AgentClient::connect_env().await.ok()?.dynamic()) }
