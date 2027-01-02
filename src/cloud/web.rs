//! HTTPS transports. Redirects are never followed with credentials.
use super::*;
use serde_json::{Value, json};
use std::{collections::BTreeMap, sync::Arc, time::Duration};
use tokio_rustls::rustls::crypto::aws_lc_rs;
use ureq::{http::{Request, request::Builder}, tls::{RootCerts, TlsConfig, TlsProvider}};
use url::Url;

const DRIVE: &str = "https://www.googleapis.com/drive/v3/files";
const GRAPH: &str = "https://graph.microsoft.com/v1.0/me/drive";
const DROPBOX: &str = "https://api.dropboxapi.com/2/files/list_folder";
const CONTENT: &str = "https://content.dropboxapi.com/2/files";

pub(super) fn client() -> ureq::Agent {
    let tls = TlsConfig::builder().provider(TlsProvider::Rustls).root_certs(RootCerts::PlatformVerifier)
        .unversioned_rustls_crypto_provider(Arc::new(aws_lc_rs::default_provider())).build();
    ureq::Agent::config_builder().tls_config(tls).https_only(true).max_redirects(0)
        .allow_non_standard_methods(true).http_status_as_error(false)
        .timeout_global(Some(Duration::from_secs(60))).build().into()
}

pub(super) fn send(agent: &ureq::Agent, request: Builder, body: &[u8]) -> Done<Vec<u8>> {
    let request = request.body(body).map_err(|_| "Invalid provider request.")?;
    let mut response = agent.run(request).map_err(|e| match e {
        ureq::Error::Timeout(_) => "The cloud provider timed out.",
        _ => "Could not connect securely to the cloud provider. Check the address and connection.",
    })?;
    let status = response.status();
    if !status.is_success() {
        return Err(match status.as_u16() {
            401 | 403 => "Cloud access denied. Check permissions or reconnect.".into(),
            404 => "The cloud folder or file was not found.".into(),
            429 => "The cloud provider is busy. Try later.".into(),
            _ => format!("Cloud request failed (HTTP {status})."),
        })
    }
    response.body_mut().with_config().limit(LIMIT as u64).read_to_vec().map_err(|_| "The cloud reply is too large or incomplete.".into())
}

pub(super) fn json(bytes: &[u8]) -> Done<Value> {
    serde_json::from_slice(bytes).map_err(|_| "Invalid JSON from the cloud provider.".into())
}

pub fn endpoint(location: &str) -> Done<Url> {
    let mut url = Url::parse(location).map_err(|_| "Enter the full HTTPS address.")?;
    if url.scheme() != "https" || !url.username().is_empty() || url.password().is_some() ||
        url.query().is_some() || url.fragment().is_some() || url.host_str().is_none() {
        return Err("Use an HTTPS address without credentials, a query or a fragment.".into())
    }
    if !url.path().ends_with('/') { url.path_segments_mut().map_err(|_| "Invalid path.")?.push(""); }
    Ok(url)
}

pub(super) struct Remote {
    agent: ureq::Agent,
    provider: Provider,
    c: Connection,
    auth: Zeroizing<String>,
    ids: BTreeMap<String, String>,
}

impl Remote {
    pub fn new(provider: Provider, mut c: Connection) -> Done<Self> {
        if matches!(provider, Provider::WebDav | Provider::S3) { c.location = endpoint(&c.location)?.into(); }
        let auth = match provider {
            Provider::WebDav => format!("Basic {}", STANDARD.encode(format!("{}:{}", c.user, c.secret))),
            Provider::S3 => String::new(),
            _ => format!("Bearer {}", c.secret),
        };
        Ok(Self { agent: client(), provider, c, auth: Zeroizing::new(auth), ids: BTreeMap::new() })
    }

    fn send(&self, req: Builder, data: &[u8]) -> Done<Vec<u8>> {
        send(&self.agent, req.header("Authorization", self.auth.as_str()), data)
    }

    pub fn list(&mut self) -> Done<Vec<String>> {
        let mut names = vec![];
        let mut next = String::new();
        for _ in 0..1000 {
            let (reply, entries) = match self.provider {
                Provider::WebDav => {
                    let request = Request::builder().method("PROPFIND").uri(&self.c.location)
                        .header("Depth", "1").header("Content-Type", "application/xml");
                    let data = self.send(request, br#"<d:propfind xmlns:d="DAV:"><d:prop><d:resourcetype/></d:prop></d:propfind>"#)?;
                    return dav_names(&data)
                }
                Provider::S3 => return s3::list(&self.agent, &self.c),
                Provider::Google => {
                    let mut url = Url::parse(DRIVE).unwrap();
                    url.query_pairs_mut().append_pair("spaces", "appDataFolder")
                        .append_pair("q", "trashed = false and name contains 'zshell-v1-'")
                        .append_pair("fields", "nextPageToken,files(id,name)").append_pair("pageSize", "1000");
                    if !next.is_empty() { url.query_pairs_mut().append_pair("pageToken", &next); }
                    let reply = json(&self.send(Request::get(url.as_str()), &[])?)?;
                    next = reply["nextPageToken"].as_str().unwrap_or("").into();
                    (reply, "files")
                }
                Provider::Microsoft => {
                    if next.is_empty() { next = format!("{GRAPH}/special/approot/children?$select=id,name"); }
                    if !next.starts_with("https://graph.microsoft.com/") { return Err("Invalid OneDrive page.".into()) }
                    let reply = json(&self.send(Request::get(&next), &[])?)?;
                    next = reply["@odata.nextLink"].as_str().unwrap_or("").into();
                    (reply, "value")
                }
                Provider::Dropbox => {
                    let (url, args) = if next.is_empty() {
                        (DROPBOX.to_string(), json!({"path":""}))
                    } else {
                        (format!("{DROPBOX}/continue"), json!({"cursor": next}))
                    };
                    let reply = json(&self.send(Request::post(url).header("Content-Type","application/json"), args.to_string().as_bytes())?)?;
                    next = if reply["has_more"] == true { reply["cursor"].as_str().ok_or("Missing Dropbox cursor.")?.into() } else { String::new() };
                    (reply, "entries")
                }
                _ => unreachable!(),
            };
            for entry in reply[entries].as_array().ok_or("Missing file list.")? {
                let name = entry["name"].as_str().ok_or("Missing file name.")?.to_owned();
                if number(&name).is_some() || keys::number(&name).is_some() {
                    if let Some(id) = entry["id"].as_str() { self.ids.insert(name.clone(), id.into()); }
                    names.push(name);
                }
            }
            if next.is_empty() { return Ok(names) }
        }
        Err("Too many pages of cloud files.".into())
    }

    pub fn get(&self, name: &str) -> Done<Vec<u8>> {
        let id = || self.ids.get(name).ok_or("The remote file is missing.");
        let request = match self.provider {
            Provider::WebDav => Request::get(format!("{}{name}", self.c.location)),
            Provider::Google => Request::get(format!("{DRIVE}/{}?alt=media", id()?)),
            Provider::Microsoft => {
                let item = json(&self.send(Request::get(format!("{GRAPH}/items/{}", id()?)), &[])?)?;
                let link = item["@microsoft.graph.downloadUrl"].as_str().ok_or("No OneDrive download link.")?;
                return send(&self.agent, Request::get(link), &[])
            }
            Provider::Dropbox => Request::post(format!("{CONTENT}/download"))
                .header("Dropbox-API-Arg", json!({"path":format!("/{name}")}).to_string()),
            Provider::S3 => return s3::transfer(&self.agent, &self.c, name, None),
            _ => unreachable!(),
        };
        self.send(request, &[])
    }

    pub fn put(&self, name: &str, bytes: &[u8]) -> Done<()> {
        let request = match self.provider {
            Provider::WebDav => Request::put(format!("{}{name}", self.c.location)).header("If-None-Match", "*"),
            Provider::Google => {
                let meta = json!({"name": name, "parents":["appDataFolder"]});
                let boundary = format!("zs-{}", store::new_uid());
                let head = format!("--{boundary}\r\nContent-Type: application/json; charset=UTF-8\r\n\r\n{meta}\r\n--{boundary}\r\nContent-Type: application/octet-stream\r\n\r\n");
                let data = [head.as_bytes(), bytes, format!("\r\n--{boundary}--\r\n").as_bytes()].concat();
                let req = Request::post("https://www.googleapis.com/upload/drive/v3/files?uploadType=multipart")
                    .header("Content-Type", format!("multipart/related; boundary={boundary}"));
                return self.send(req, &data).map(drop)
            }
            Provider::Microsoft => Request::put(format!("{GRAPH}/special/approot:/{name}:/content")),
            Provider::Dropbox => Request::post(format!("{CONTENT}/upload"))
                .header("Dropbox-API-Arg", json!({"path":format!("/{name}"), "mode":"add","strict_conflict":true}).to_string()),
            Provider::S3 => return s3::transfer(&self.agent, &self.c, name, Some(bytes)).map(drop),
            _ => unreachable!(),
        };
        self.send(request.header("Content-Type", "application/octet-stream"), bytes).map(drop)
    }
}

fn dav_names(data: &[u8]) -> Done<Vec<String>> {
    #[derive(Deserialize)]
    struct Multi { response: Vec<Response> }
    #[derive(Deserialize)]
    struct Response { href: String }
    let files: Multi = quick_xml::de::from_reader(data).map_err(|_| "Invalid WebDAV directory response.")?;
    Ok(files.response.into_iter().map(|r| r.href.rsplit('/').next().unwrap_or_default().to_string()).collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn folders_and_dav_listing() {
        for bad in ["http://host", "file:///home", "https://user@host/", "https://server/folder?token=x"] {
            assert!(endpoint(bad).is_err());
        }
        assert_eq!(endpoint("https://storage.example/user/My Files").unwrap().as_str(), "https://storage.example/user/My%20Files/");
        let xml = br#"<?xml version="1.0"?>
            <d:multistatus xmlns:d="DAV:"><d:response><d:href>/a/</d:href></d:response>
            <d:response><d:href>/a/example.sync</d:href><d:propstat><d:prop/></d:propstat></d:response></d:multistatus>"#;
        assert_eq!(dav_names(xml).unwrap(), ["", "example.sync"]);
    }
}

#[cfg(test)]
mod requests {
    use super::*;
    use ureq::{Body, SendBody, http::Response, middleware::{Middleware, MiddlewareNext}};

    const NAME: &str = "zshell-v1-000000000012-12345678901234567890123456789012.sync";
    const KEYS: &str = "zshell-v1-000000000001-12345678901234567890123456789012.keys";
    struct Mock;

    impl Middleware for Mock {
        fn handle(&self, req: Request<SendBody>, _: MiddlewareNext) -> Result<Response<Body>, ureq::Error> {
            let path = req.uri().path();
            let method = req.method().as_str();
            if req.uri().host() == Some("download.example") {
                assert!(!req.headers().contains_key("authorization"));
            } else {
                assert!(req.headers().contains_key("authorization"));
            }
            let data = match (method, path) {
                ("PROPFIND", "/dav/") => {
                    assert_eq!(req.headers()["depth"], "1");
                    format!("<multistatus><response><href>/dav/{NAME}</href></response><response><href>/dav/{KEYS}</href></response></multistatus>")
                }
                ("GET", "/bucket/") => {
                    assert!(req.uri().query().unwrap().starts_with("list-type=2"));
                    format!("<ListBucketResult><Contents><Key>{NAME}</Key></Contents><Contents><Key>{KEYS}</Key></Contents><IsTruncated>false</IsTruncated></ListBucketResult>")
                }
                ("GET", "/drive/v3/files") => {
                    assert!(req.uri().query().unwrap().contains("spaces=appDataFolder"));
                    json!({"files":[{"id":"item","name":NAME},{"id":"keys","name":KEYS}]}).to_string()
                }
                ("GET", "/v1.0/me/drive/special/approot/children") => json!({"value":[{"id":"item","name":NAME},{"id":"keys","name":KEYS}]}).to_string(),
                ("GET", "/v1.0/me/drive/items/item" | "/v1.0/me/drive/items/keys") => json!({"@microsoft.graph.downloadUrl":"https://download.example/item"}).to_string(),
                ("POST", "/2/files/list_folder") => json!({"entries":[{"name":NAME},{"name":KEYS}],"has_more":false}).to_string(),
                ("GET", "/drive/v3/files/item" | "/drive/v3/files/keys" | "/item") | ("POST", "/2/files/download") => "encrypted".to_string(),
                ("GET", _) if path.ends_with(NAME) || path.ends_with(KEYS) => "encrypted".to_string(),
                ("PUT", _) if path.contains(NAME) || path.contains(KEYS) => String::new(),
                ("POST", "/upload/drive/v3/files") => {
                    assert!(req.headers()["content-type"].to_str().unwrap().contains("multipart/related"));
                    "{}".to_string()
                }
                ("POST", "/2/files/upload") => {
                    let args = req.headers()["dropbox-api-arg"].to_str().unwrap();
                    assert!(args.contains(NAME) || args.contains(KEYS));
                    "{}".to_string()
                }
                _ => panic!("Unexpected {method} {path}"),
            };
            Ok(Response::new(Body::builder().data(data)))
        }
    }

    #[test]
    fn all_http_providers_list_read_and_write() {
        for p in [Provider::S3, Provider::WebDav, Provider::Google, Provider::Microsoft, Provider::Dropbox] {
            let mut c = Connection::default();
            c.location = if p == Provider::S3 { "https://example.net/bucket" } else { "https://example.net/dav" }.into();
            c.secret = "test".into();
            let mut remote = Remote::new(p, c).unwrap();
            remote.agent = ureq::Agent::config_builder().middleware(Mock).build().into();
            assert_eq!(remote.list().unwrap(), [NAME, KEYS]);
            for file in [NAME, KEYS] {
                assert_eq!(remote.get(file).unwrap(), b"encrypted");
                remote.put(file, b"encrypted").unwrap();
            }
        }
    }
}
