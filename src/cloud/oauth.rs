//! Authorization code + PKCE, with the browser returning to this computer.
//! No Zshell account, password form for a cloud service, or hosted callback.
use super::*;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use sha2::{Digest, Sha256};
use std::{io::{BufRead, BufReader, Read, Write}, net::TcpListener, time::{Duration, Instant}};
use url::{Url, form_urlencoded};

struct Service {
    authorize: &'static str,
    token: &'static str,
    scope: &'static str,
}

fn service(p: Provider) -> Service {
    match p {
        Provider::Google => Service {
            authorize: "https://accounts.google.com/o/oauth2/v2/auth",
            token: "https://oauth2.googleapis.com/token",
            scope: "https://www.googleapis.com/auth/drive.appdata",
        },
        Provider::Microsoft => Service {
            authorize: "https://login.microsoftonline.com/common/oauth2/v2.0/authorize",
            token: "https://login.microsoftonline.com/common/oauth2/v2.0/token",
            scope: "offline_access https://graph.microsoft.com/Files.ReadWrite.AppFolder",
        },
        Provider::Dropbox => Service {
            authorize: "https://www.dropbox.com/oauth2/authorize",
            token: "https://api.dropboxapi.com/oauth2/token",
            scope: "files.metadata.read files.content.read files.content.write",
        },
        _ => unreachable!(),
    }
}

pub fn client_id(p: Provider) -> String {
    let (name, built) = match p {
        Provider::Google => ("ZSHELL_GOOGLE_CLIENT_ID", option_env!("ZSHELL_GOOGLE_CLIENT_ID")),
        Provider::Microsoft => ("ZSHELL_MICROSOFT_CLIENT_ID", option_env!("ZSHELL_MICROSOFT_CLIENT_ID")),
        Provider::Dropbox => ("ZSHELL_DROPBOX_APP_KEY", option_env!("ZSHELL_DROPBOX_APP_KEY")),
        _ => return String::new(),
    };
    std::env::var(name).ok().or_else(|| built.map(str::to_owned)).unwrap_or_default()
}

fn exchange(p: Provider, fields: &[(&str, &str)]) -> Done<serde_json::Value> {
    let mut form = form_urlencoded::Serializer::new(String::new());
    form.extend_pairs(fields);
    // Some Google desktop registrations require the installed-app client value.
    if p == Provider::Google && let Some(secret) = std::env::var("ZSHELL_GOOGLE_CLIENT_SECRET").ok()
        .or_else(|| option_env!("ZSHELL_GOOGLE_CLIENT_SECRET").map(str::to_owned)) {
        form.append_pair("client_secret", &secret);
    }
    let req = ureq::http::Request::post(service(p).token).header("Content-Type", "application/x-www-form-urlencoded");
    let data = Zeroizing::new(form.finish());
    let bytes = Zeroizing::new(web::send(&web::client(), req, data.as_bytes())?);
    web::json(&bytes)
}

pub(super) fn refresh(p: Provider, c: &Connection) -> Done<(String, Option<String>)> {
    let reply = exchange(p, &[("client_id", &c.client_id), ("grant_type", "refresh_token"), ("refresh_token", &c.secret)])?;
    let access = reply["access_token"].as_str().ok_or("Reconnect to the cloud provider.")?;
    Ok((access.into(), reply["refresh_token"].as_str().map(str::to_owned)))
}

fn callback(line: &str, state: &str) -> Option<Done<String>> {
    let path = line.strip_prefix("GET /?")?.split_once(' ')?.0;
    let fields: std::collections::HashMap<_, _> = form_urlencoded::parse(path.as_bytes()).collect();
    if fields.get("state")? != state { return None }
    Some(fields.get("code").filter(|c| !c.is_empty()).map(|v| v.to_string()).ok_or_else(|| "Sign-in was cancelled.".into()))
}

pub fn authorize(p: Provider, id: &str) -> Done<String> {
    let config = service(p);
    let listener = TcpListener::bind(("127.0.0.1", if p == Provider::Dropbox { 53689 } else { 0 }))
        .map_err(|_| "Could not open the local sign-in port.")?;
    listener.set_nonblocking(true).map_err(|e| e.to_string())?;
    let port = listener.local_addr().map_err(|e| e.to_string())?.port();
    let host = if p == Provider::Google { "127.0.0.1" } else { "localhost" };
    let redirect = format!("http://{host}:{port}/");
    let state = URL_SAFE_NO_PAD.encode(vault::random::<32>()?);
    let verifier = Zeroizing::new(URL_SAFE_NO_PAD.encode(vault::random::<48>()?));
    let challenge = URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()));
    let mut url = Url::parse(config.authorize).unwrap();
    url.query_pairs_mut().extend_pairs([
        ("client_id", id), ("response_type", "code"), ("redirect_uri", &redirect),
        ("scope", config.scope), ("state", &state), ("code_challenge", &challenge), ("code_challenge_method", "S256"),
    ]);
    match p {
        Provider::Google => { url.query_pairs_mut().append_pair("access_type", "offline").append_pair("prompt", "consent"); }
        Provider::Dropbox => { url.query_pairs_mut().append_pair("token_access_type", "offline"); }
        _ => {}
    }
    tokio::runtime::Handle::current().block_on(crate::os::open(url.into())).map_err(|_| "Could not open the web browser.")?;
    let start = Instant::now();
    let code = loop {
        if start.elapsed() > Duration::from_secs(180) { return Err("Sign-in timed out.".into()) }
        let (mut client, _) = match listener.accept() {
            Ok(pair) => pair,
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                std::thread::sleep(Duration::from_millis(100));
                continue
            }
            Err(e) => return Err(e.to_string()),
        };
        client.set_read_timeout(Some(Duration::from_secs(2))).map_err(|e| e.to_string())?;
        let mut line = String::new();
        let mut input = BufReader::new((&client).take(16384));
        if input.read_line(&mut line).is_err() { continue }
        let Some(result) = callback(&line, &state) else { continue };
        while !line.trim().is_empty() {
            line.clear();
            if input.read_line(&mut line).is_err() { break }
        }
        let _ = client.write_all(b"HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\nCache-Control: no-store\r\nConnection: close\r\n\r\nYou can close this tab and return to Zshell or Zftp.");
        break result?
    };
    let reply = exchange(p, &[("client_id", id), ("grant_type", "authorization_code"),
        ("code", &code), ("code_verifier", &verifier), ("redirect_uri", &redirect)])?;
    reply["refresh_token"].as_str().map(str::to_owned).ok_or("No offline access. Reconnect and grant permission.".into())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn local_callback_requires_matching_state() {
        assert_eq!(callback("GET /?code=x%2By&state=valid HTTP/1.1", "valid"), Some(Ok("x+y".into())));
        assert_eq!(callback("GET /?code=abc&state=other HTTP/1.1", "valid"), None);
        assert_eq!(callback("GET /?code=abc HTTP/1.1", "valid"), None);
        assert!(callback("GET /?state=valid&error=denied HTTP/1.1", "valid").unwrap().is_err());
    }
}
