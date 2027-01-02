//! ZS02P protects private profiles, local backups and shared key records.
//! ZS02D protects a revision with the data key for its generation.
//! All headers and the caller's context (including the file name) are authenticated.
use super::*;
use aes_gcm::{Aes256Gcm, KeyInit, aead::{Aead, Payload}};
use argon2::{Algorithm, Argon2, Params, Version};
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use flate2::{Compression, read::ZlibDecoder, write::ZlibEncoder};
use serde::de::DeserializeOwned;
use std::io::{Read, Write};

const PASSWORD: &[u8; 5] = b"ZS02P";
const DATA: &[u8; 5] = b"ZS02D";
const LEGACY: &[u8; 4] = b"ZS01";
const MAX_PLAIN: usize = 32 * 1024 * 1024;
const INVALID: &str = "The sync passphrase or recovery key is incorrect, or the encrypted data is damaged.";
const FORMAT: &str = "Incomplete or unsupported sync file.";
const SLOT: usize = 12 + 32 + 16; // nonce, key, GCM tag
const SALT_END: usize = 5 + 1 + 16;
pub type Key = Zeroizing<[u8; 32]>;

pub fn generate_phrase() -> Done<Zeroizing<String>> {
    Ok(Zeroizing::new(URL_SAFE_NO_PAD.encode(Zeroizing::new(vault::random::<24>()?).as_slice())))
}

pub fn generate_recovery() -> Done<Zeroizing<String>> {
    let mut code = Zeroizing::new("ZS02-".to_string());
    URL_SAFE_NO_PAD.encode_string(Zeroizing::new(vault::random::<32>()?).as_slice(), &mut code);
    Ok(code)
}

pub fn recovery_key(code: &str) -> Done<Key> {
    let error = "Enter the complete recovery key beginning with ZS02-.";
    let raw = code.trim().strip_prefix("ZS02-").filter(|s| s.len() == 43).ok_or(error)?;
    let mut key = Zeroizing::new([0; 32]);
    if URL_SAFE_NO_PAD.decode_slice(raw, key.as_mut()).map_err(|_| error)? != 32 { return Err(error.into()) }
    Ok(key)
}

// Fixed per format, never supplied by a remote file. ZS01 used RustCrypto's
// defaults in argon2 0.6.0. Pin them here so a dependency update cannot change them.
fn derive(phrase: &str, salt: &[u8], legacy: bool) -> Done<Key> {
    let (memory, passes, lanes) = if legacy { (19 * 1024, 2, 1) } else { (64 * 1024, 3, 4) };
    let params = Params::new(memory, passes, lanes, Some(32)).map_err(|e| e.to_string())?;
    let mut key = Zeroizing::new([0; 32]);
    Argon2::new(Algorithm::Argon2id, Version::V0x13, params)
        .hash_password_into(phrase.as_bytes(), salt, &mut key[..]).map_err(|e| e.to_string())?;
    Ok(key)
}

fn encrypt(key: &Key, aad: &[u8], input: &[u8]) -> Done<Vec<u8>> {
    let nonce = vault::random::<12>()?;
    let cipher = Aes256Gcm::new_from_slice(&key[..]).map_err(|_| INVALID)?;
    let encrypted = cipher.encrypt((&nonce).into(), Payload { msg: input, aad }).map_err(|_| INVALID)?;
    Ok([&nonce[..], &encrypted].concat())
}

fn decrypt(key: &Key, aad: &[u8], bytes: &[u8]) -> Done<Zeroizing<Vec<u8>>> {
    if bytes.len() < 28 || bytes.len() > LIMIT { return Err(FORMAT.into()) }
    let nonce: [u8; 12] = bytes[..12].try_into().unwrap();
    let cipher = Aes256Gcm::new_from_slice(&key[..]).map_err(|_| INVALID)?;
    cipher.decrypt((&nonce).into(), Payload { msg: &bytes[12..], aad })
        .map(Zeroizing::new).map_err(|_| INVALID.into())
}

fn pack(key: &Key, kind: &[u8], mut header: Vec<u8>, data: &impl Serialize) -> Done<Vec<u8>> {
    let plain = Zeroizing::new(serde_json::to_vec(data).map_err(|e| e.to_string())?);
    if plain.len() > MAX_PLAIN { return Err("The sync data exceeds 32 MiB.".into()) }
    let mut zip = ZlibEncoder::new(Vec::new(), Compression::fast());
    zip.write_all(&plain).map_err(|e| e.to_string())?;
    let compressed = Zeroizing::new(zip.finish().map_err(|e| e.to_string())?);
    let aad = [header.as_slice(), kind].concat();
    header.extend(encrypt(key, &aad, &compressed)?);
    if header.len() > LIMIT { return Err("The encrypted sync data exceeds the size limit.".into()) }
    Ok(header)
}

fn unpack<T: DeserializeOwned>(key: &Key, aad: &[u8], bytes: &[u8]) -> Done<T> {
    let zip = decrypt(key, aad, bytes)?;
    let mut plain = Zeroizing::new(Vec::new());
    ZlibDecoder::new(&zip[..]).take(MAX_PLAIN as u64 + 1).read_to_end(&mut plain).map_err(|_| INVALID)?;
    if plain.len() > MAX_PLAIN { return Err("The sync file is too large.".into()) }
    serde_json::from_slice(&plain).map_err(|_| "Unknown sync data format.".into())
}

pub fn seal(phrase: &str, kind: &[u8], data: &impl Serialize) -> Done<Vec<u8>> {
    protect(phrase, None, kind, data)
}

pub fn protect(phrase: &str, recovery: Option<&Key>, kind: &[u8], data: &impl Serialize) -> Done<Vec<u8>> {
    let salt = vault::random::<16>()?;
    let password = derive(phrase, &salt, false)?;
    let key = Zeroizing::new(vault::random::<32>()?);
    let mut header = [&PASSWORD[..], &[u8::from(recovery.is_some())], &salt].concat();
    let aad = [header.as_slice(), b"password", kind].concat();
    header.extend(encrypt(&password, &aad, &key[..])?);
    if let Some(recovery) = recovery {
        let aad = [header.as_slice(), b"recovery", kind].concat();
        header.extend(encrypt(recovery, &aad, &key[..])?);
    }
    pack(&key, kind, header, data)
}

pub fn open<T: DeserializeOwned>(phrase: &str, kind: &[u8], bytes: &[u8]) -> Done<T> {
    if legacy(bytes) { return unpack(&legacy_key(phrase, bytes)?, kind, &bytes[20..]) }
    unlock(phrase, None, kind, bytes)
}

pub fn unlock<T: DeserializeOwned>(phrase: &str, recovery: Option<&Key>, kind: &[u8], bytes: &[u8]) -> Done<T> {
    if bytes.len() > LIMIT || !bytes.starts_with(PASSWORD) || bytes.len() < SALT_END + SLOT + 28 || bytes[5] > 1 {
        return Err(FORMAT.into())
    }
    let end = SALT_END + SLOT * (1 + bytes[5] as usize);
    if bytes.len() < end + 28 { return Err(FORMAT.into()) }
    let raw = if let Some(recovery) = recovery {
        if bytes[5] == 0 { return Err("This sync folder has no active recovery key.".into()) }
        let at = SALT_END + SLOT;
        let aad = [&bytes[..at], b"recovery", kind].concat();
        decrypt(recovery, &aad, &bytes[at..end])?
    } else {
        let key = derive(phrase, &bytes[6..SALT_END], false)?;
        let aad = [&bytes[..SALT_END], b"password", kind].concat();
        decrypt(&key, &aad, &bytes[SALT_END..SALT_END+SLOT])?
    };
    let key = Zeroizing::new(raw.as_slice().try_into().map_err(|_| INVALID)?);
    unpack(&key, &[&bytes[..end], kind].concat(), &bytes[end..])
}

pub fn legacy(bytes: &[u8]) -> bool { bytes.starts_with(LEGACY) }

pub fn legacy_key(phrase: &str, bytes: &[u8]) -> Done<Key> {
    if !legacy(bytes) || bytes.len() < 48 || bytes.len() > LIMIT { return Err(FORMAT.into()) }
    derive(phrase, &bytes[4..20], true)
}

pub fn write_revision(key: &Key, generation: u64, name: &str, data: &Revision) -> Done<Vec<u8>> {
    pack(key, name.as_bytes(), [&DATA[..], &generation.to_be_bytes()].concat(), data)
}

pub fn read_revision(keys: &keys::Ring, name: &str, bytes: &[u8]) -> Done<Revision> {
    if bytes.len() > LIMIT || bytes.len() < 41 { return Err(FORMAT.into()) }
    if legacy(bytes) {
        let key = keys.legacy.get(name).ok_or("This legacy version was not part of the upgrade.")?;
        return unpack(&Zeroizing::new(*key), name.as_bytes(), &bytes[20..])
    }
    if !bytes.starts_with(DATA) { return Err(FORMAT.into()) }
    let generation = u64::from_be_bytes(bytes[5..13].try_into().unwrap());
    let key = keys.at(generation)?;
    unpack(&key, &[&bytes[..13], name.as_bytes()].concat(), &bytes[13..])
}
