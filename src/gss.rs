//! Signing in with a Kerberos ticket. What makes the tickets is only loaded when a session asks for it, so the
//! program also runs where there is none.

use crate::os::ticket::Context;
use russh::{GssapiAuthenticator, GssapiStep};
use std::sync::{Arc, Mutex};

/// Kerberos 5, 1.2.840.113554.1.2.2.
pub static KERBEROS: [u8; 9] = [0x2a, 0x86, 0x48, 0x86, 0xf7, 0x12, 1, 2, 2];
/// The name of the mechanism, as the server wants to hear it.
pub fn mechanism() -> Vec<u8> { [&[6, KERBEROS.len() as u8], &KERBEROS[..]].concat() }

/// Signs in to one host.
pub struct Ticket(Arc<Mutex<Context>>);

#[derive(Debug)]
pub struct Refused(pub String);
impl From<russh::SendError> for Refused { fn from(_: russh::SendError) -> Self { Refused("The connection was closed.".into()) } }

impl Ticket {
    pub fn new(host: &str, delegate: bool) -> Result<Ticket, String> { Ok(Ticket(Arc::new(Mutex::new(Context::new(host, delegate)?)))) }
}

impl GssapiAuthenticator for Ticket {
    type Error = Refused;

    async fn gssapi_step(&mut self, chosen: Option<Vec<u8>>, input: Option<Vec<u8>>, data: Vec<u8>) -> Result<GssapiStep, Refused> {
        if chosen.is_some_and(|c| c != mechanism()) { return Err(Refused("The server chose a way that was not offered.".into())) }
        let context = self.0.clone();
        // The library may have to ask the ticket server first, which takes its time.
        let step = tokio::task::spawn_blocking(move || {
            let mut context = context.lock().unwrap();
            let (token, complete) = context.step(input.as_deref())?;
            if !complete { return Ok(GssapiStep::Continue { token }) }
            Ok(GssapiStep::Complete { token: Some(token).filter(|t| !t.is_empty()), mic: Some(context.seal(&data)?) })
        });
        step.await.map_err(|_| Refused("Kerberos did not work.".into()))?.map_err(Refused)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_missing_ticket_is_explained() {
        // Neither a ticket nor a realm belongs to this host, so the library has to say no.
        let Ok(ticket) = Ticket::new("host.invalid", false) else { return };
        let said = ticket.0.lock().unwrap().step(None).unwrap_err();
        assert!(!said.is_empty() && !said.contains("did not work"), "{said}");
        assert_eq!(mechanism(), [6, 9, 0x2a, 0x86, 0x48, 0x86, 0xf7, 0x12, 1, 2, 2]);
    }
}
