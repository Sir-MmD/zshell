//! The same list / read / append operations on every provider.
use super::*;
use crate::{ftp, remote::{Place, Raw}, ssh};
use std::{sync::{Arc, Mutex}, time::Duration};

pub(super) enum Backend {
    Files(Place, Raw),
    Http(Box<web::Remote>),
}

fn wait<T>(work: impl Future<Output = Done<T>>) -> Done<T> {
    tokio::runtime::Handle::current().block_on(async {
        tokio::time::timeout(Duration::from_secs(120), work).await.map_err(|_| "Cloud storage timed out.")?
    })
}

async fn read_file(place: &Place, path: &Raw) -> Done<Vec<u8>> {
    let mut reader = place.read(path, 0).await?;
    let mut bytes = vec![];
    while let Some(chunk) = reader.next().await? {
        if bytes.len() + chunk.len() > LIMIT { return Err("The remote file is too large.".into()) }
        bytes.extend(chunk);
    }
    Ok(bytes)
}

async fn publish_draft(place: &Place, draft: &Raw, target: &Raw, expected: &[u8]) -> Done<()> {
    // A server may acknowledge a truncated FTPS upload. Never make it part of the key or snapshot history.
    if read_file(place, draft).await? != expected {
        return Err("The uploaded sync file is incomplete or damaged. Check your storage and try again.".into())
    }
    place.rename(draft, target).await
}

impl Backend {
    pub fn connect(provider: Provider, c: Connection, dir: &Path, out: &Outlet) -> Done<Self> {
        if provider == Provider::Folder {
            let path = store::expand(&c.location);
            if !path.is_absolute() || !path.is_dir() { return Err("Choose an existing sync folder.".into()) }
            return Ok(Self::Files(Place::Local, Raw::from_path(&path)))
        }
        if !matches!(provider, Provider::Sftp | Provider::Ftps) {
            return web::Remote::new(provider, c).map(Box::new).map(Self::Http)
        }
        let talk: ssh::Talk = Arc::new(|_| {});
        let server = wait(async {
            let typed = Arc::new(Mutex::new(if c.secret.is_empty() { ssh::Typed::default() } else { ssh::Typed::with_password(&c.secret) }));
            if provider == Provider::Ftps {
                let plan = ftp::Plan {
                    name: "Cloud Sync".into(), host: c.host.clone(), port: c.port, user: c.user.clone(), passive: true,
                    tls: ftp::Tls::Always, trusted: dir.join("trusted-certificates"), password: Some(Zeroizing::new(c.secret.clone())),
                    ..Default::default()
                };
                return ftp::connect(plan, &talk, out, &typed).await.map(Place::Ftp).map_err(|e| e.text())
            }
            let keys = (!c.key_file.is_empty()).then(|| store::expand(&c.key_file)).into_iter().collect();
            let plan = ssh::Plan {
                name: "Cloud Sync".into(), host: c.host.clone(), port: c.port, user: c.user.clone(), keys,
                methods: vec![ssh::Method::Key, ssh::Method::Agent, ssh::Method::Password],
                only_these_keys: !c.key_file.is_empty(), ..Default::default()
            };
            let base = ssh::connect(&plan, &talk, out, &typed).await.map_err(|e| e.text())?;
            Place::over(Arc::new(base), "SFTP", None, &*talk).await
        })?;
        Ok(Self::Files(server, Raw::from(c.location.as_str())))
    }

    pub fn list(&mut self) -> Done<Vec<String>> {
        match self {
            Self::Files(place, folder) => Ok(wait(place.list(folder))?.into_iter().map(|e| e.name.to_string()).collect()),
            Self::Http(web) => web.list(),
        }
    }

    pub fn get(&self, name: &str) -> Done<Vec<u8>> {
        match self {
            Self::Files(place, folder) => wait(read_file(place, &folder.join(&name.into()))),
            Self::Http(web) => web.get(name),
        }
    }

    pub fn put(&self, name: &str, bytes: &[u8]) -> Done<()> {
        match self {
            Self::Files(place, folder) => wait(async {
                let draft = folder.join(&format!("{name}.part").into());
                let mut writer = place.write(&draft, 0).await?;
                writer.put(bytes).await?;
                writer.finish().await?;
                let target = folder.join(&name.into());
                if matches!(place, Place::Ftp(_)) {
                    publish_draft(place, &draft, &target, bytes).await
                } else {
                    place.rename(&draft, &target).await
                }
            }),
            Self::Http(web) => web.put(name, bytes),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::link::{Answer, News, Question};

    #[tokio::test]
    async fn a_damaged_upload_never_enters_the_history() {
        let temp = store::tests::Temp::new("cloud-upload");
        let draft = temp.0.join("test.keys.part");
        let target = temp.0.join("test.keys");
        let check = || async { publish_draft(&Place::Local, &Raw::from_path(&draft), &Raw::from_path(&target), b"good").await };
        for bytes in ["", "bad!"] {
            std::fs::write(&draft, bytes).unwrap();
            assert!(check().await.is_err());
            assert!(!target.exists());
        }
        std::fs::write(&draft, b"good").unwrap();
        check().await.unwrap();
        assert_eq!(std::fs::read(target).unwrap(), b"good");
    }

    // Optional local test servers only. Accept their throwaway host key or
    // certificate once without touching the user's trust store.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn local_servers() {
        tokio::task::spawn_blocking(|| {
            for (provider, var) in [(Provider::Sftp, "ZSHELL_TEST_SYNC_SFTP"), (Provider::Ftps, "ZSHELL_TEST_SYNC_FTPS")] {
                let Ok(port) = std::env::var(var) else { continue };
                let temp = store::tests::Temp::new("cloud-server");
                let mut conn = Connection::default();
                conn.host = "127.0.0.1".into();
                conn.port = port.parse().unwrap();
                if provider == Provider::Sftp {
                    conn.key_file = std::env::var("ZSHELL_TEST_SYNC_KEY").unwrap();
                    conn.user = std::env::var("USER").unwrap();
                    conn.location = temp.0.to_string_lossy().to_string();
                } else {
                    conn.user = "test".into();
                    conn.secret = "example".into();
                    conn.location = "/".into();
                }
                let out = Outlet { pane: 0, send: Arc::new(|_, news| {
                    if let News::Ask(ask) = news && matches!(ask.what, Question::HostKey { .. }) {
                        let _ = ask.reply.send(Answer::default());
                    }
                }) };
                let mut server = Backend::connect(provider, conn, &temp.0, &out).unwrap();
                let name = format!("test-{}.sync", store::new_uid());
                server.put(&name, b"example bytes").unwrap();
                assert!(server.list().unwrap().contains(&name));
                assert_eq!(server.get(&name).unwrap(), b"example bytes");
            }
        }).await.unwrap();
    }
}
