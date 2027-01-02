//! S3 Signature Version 4 for a bucket URL (virtual-hosted or path style).
use super::*;
use hmac::{Hmac, KeyInit, Mac};
use sha2::{Digest, Sha256};
use ureq::http::Request;

fn sha(data: &[u8]) -> String { vault::hex(&Sha256::digest(data)) }

fn mac(key: &[u8], data: &str) -> Zeroizing<Vec<u8>> {
    Zeroizing::new(Hmac::<Sha256>::new_from_slice(key).unwrap().chain_update(data.as_bytes()).finalize().into_bytes().to_vec())
}

fn encode(value: &str) -> String {
    let mut out = String::new();
    for b in value.bytes() {
        if b.is_ascii_alphanumeric() || b"-_.~".contains(&b) { out.push(b as char) }
        else { out.push_str(&format!("%{b:02X}")) }
    }
    out
}

fn signed(c: &Connection, suffix: &str, data: Option<&[u8]>, now: &str) -> Done<ureq::http::request::Builder> {
    let url = web::endpoint(&c.location)?;
    if url.path().contains('%') { return Err("Use a bucket URL without escaped path characters.".into()) }
    let host = &url[url::Position::BeforeHost..url::Position::AfterPort];
    let method = if data.is_some() { "PUT" } else { "GET" };
    let (name, query) = suffix.split_once('?').unwrap_or((suffix, ""));
    let hash = sha(data.unwrap_or_default());
    let headers = "host;x-amz-content-sha256;x-amz-date";
    let canonical = format!("{method}\n{}{name}\n{query}\nhost:{host}\nx-amz-content-sha256:{hash}\nx-amz-date:{now}\n\n{headers}\n{hash}", url.path());
    let date = &now[..8];
    let scope = format!("{date}/{}/s3/aws4_request", c.region);
    let to_sign = format!("AWS4-HMAC-SHA256\n{now}\n{scope}\n{}", sha(canonical.as_bytes()));
    let secret = Zeroizing::new(format!("AWS4{}", c.secret));
    let day = mac(secret.as_bytes(), date);
    let region = mac(&day, &c.region);
    let service = mac(&region, "s3");
    let signature = vault::hex(&mac(&mac(&service, "aws4_request"), &to_sign));
    let auth = format!("AWS4-HMAC-SHA256 Credential={}/{scope}, SignedHeaders={headers}, Signature={signature}", c.user);
    Ok(Request::builder().method(method).uri(format!("{url}{suffix}"))
        .header("x-amz-content-sha256", hash).header("x-amz-date", now).header("Authorization", auth))
}

pub(super) fn transfer(agent: &ureq::Agent, c: &Connection, suffix: &str, body: Option<&[u8]>) -> Done<Vec<u8>> {
    let now = chrono::DateTime::<chrono::Utc>::from(std::time::SystemTime::now()).format("%Y%m%dT%H%M%SZ").to_string();
    web::send(agent, signed(c, suffix, body, &now)?, body.unwrap_or_default())
}

pub(super) fn list(agent: &ureq::Agent, c: &Connection) -> Done<Vec<String>> {
    #[derive(Deserialize)]
    #[serde(rename_all = "PascalCase")]
    struct Page {
        #[serde(default)]
        contents: Vec<Item>,
        is_truncated: bool,
        next_continuation_token: Option<String>,
    }
    #[derive(Deserialize)]
    struct Item { #[serde(rename = "Key")] key: String }
    let mut names = vec![];
    let mut more = String::new();
    for _ in 0..1000 {
        let data = transfer(agent, c, &format!("?{more}list-type=2&prefix=zshell-v1-"), None)?;
        let page: Page = quick_xml::de::from_reader(&data[..]).map_err(|_| "Invalid S3 list response. Check the bucket URL.")?;
        names.extend(page.contents.into_iter().map(|item| item.key));
        if !page.is_truncated { return Ok(names) }
        more = format!("continuation-token={}&", encode(&page.next_continuation_token.ok_or("Missing S3 continuation token.")?));
    }
    Err("Too many pages in the bucket.".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn signed_bucket_list() {
        let mut c = Connection::default();
        c.location = "https://objects.example.com/bucket/".into();
        c.user = "demo".into();
        c.region = "auto".into();
        c.secret = "example".into();
        let request = signed(&c, "?list-type=2&prefix=zshell-v1-", None, "20261231T120000Z").unwrap().body(()).unwrap();
        // Independently calculated with Python hashlib and hmac.
        assert!(request.headers()["authorization"].to_str().unwrap().ends_with("Signature=84c89240871006e6eca49879e9f9c4830ae307180ff3a17ca0fb35dc829e0d17"));
        assert_eq!(encode("a+/== "), "a%2B%2F%3D%3D%20");
    }
}
