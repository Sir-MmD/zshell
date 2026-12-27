//! Linux and macOS have no program for Remote Desktop of their own. FreeRDP does it there.

use tokio::process::Child;

pub const HERE: bool = false;
pub struct Papers;

pub async fn start(_: &crate::desktop::Plan, _: &str, _: Option<u16>) -> Result<(Child, Papers), String> { Err("There is no program for this.".into()) }
