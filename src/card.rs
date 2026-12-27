//! Keys on smart cards and USB tokens, reached through a PKCS#11 library.

use cryptoki::context::{CInitializeArgs, CInitializeFlags, Pkcs11};
use cryptoki::mechanism::Mechanism;
use cryptoki::mechanism::eddsa::{EddsaParams, EddsaSignatureScheme};
use cryptoki::object::{Attribute, AttributeType, KeyType, ObjectClass, ObjectHandle};
use cryptoki::session::{Session, UserType};
use cryptoki::types::AuthPin;
use russh::keys::agent::AgentIdentity;
use russh::keys::{HashAlg, PublicKey};
use sha2::Digest;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};

pub const NEEDS_PIN: &str = "The card wants its PIN.";
const WRONG_PIN: &str = "The card did not accept this PIN.";

/// An unlocked card.
#[derive(Clone)]
pub struct Card { session: Arc<Mutex<Session>>, pub keys: Vec<(PublicKey, ObjectHandle)>, pub name: String }

/// A library may be started only once, however many sessions use it.
fn library(path: &Path) -> Result<Pkcs11, String> {
    static OPEN: OnceLock<Mutex<HashMap<PathBuf, Pkcs11>>> = OnceLock::new();
    let mut open = OPEN.get_or_init(Mutex::default).lock().unwrap();
    if let Some(l) = open.get(path) { return Ok(l.clone()) }
    if !path.is_file() { return Err(format!("There is no library {}. It comes with the software of your card, or with OpenSC.", path.display())) }
    let new = Pkcs11::new(path).map_err(|e| format!("The library {} cannot be used: {e}", path.display()))?;
    match new.initialize(CInitializeArgs::new(CInitializeFlags::OS_LOCKING_OK)) {
        Ok(()) | Err(cryptoki::error::Error::Pkcs11(cryptoki::error::RvError::CryptokiAlreadyInitialized, _)) => {}
        Err(e) => return Err(format!("The library {} did not start: {e}", path.display())),
    }
    open.insert(path.into(), new.clone());
    Ok(new)
}

impl Card {
    /// Opens the first card that has keys.
    pub fn open(path: &Path, pin: Option<&str>) -> Result<Card, String> {
        let library = library(path)?;
        let slots = library.get_slots_with_initialized_token().map_err(|e| format!("The cards cannot be read: {e}"))?;
        if slots.is_empty() { return Err("There is no card in the reader.".into()) }
        let mut fault = "There is no key on the card that can be used for SSH.".to_string();
        for slot in slots {
            let info = library.get_token_info(slot).map_err(|e| e.to_string())?;
            let session = library.open_ro_session(slot).map_err(|e| format!("The card cannot be opened: {e}"))?;
            if info.login_required() {
                use cryptoki::error::{Error, RvError};
                // A reader with its own keys asks there.
                let pin = if info.protected_authentication_path() { None } else { Some(AuthPin::new(pin.ok_or(NEEDS_PIN)?.into())) };
                match session.login(UserType::User, pin.as_ref()) {
                    Ok(()) | Err(Error::Pkcs11(RvError::UserAlreadyLoggedIn, _)) => {}
                    Err(Error::Pkcs11(RvError::PinLocked, _)) => return Err("The card is locked after too many wrong PINs.".into()),
                    Err(Error::Pkcs11(RvError::PinIncorrect | RvError::PinInvalid | RvError::PinLenRange, _)) => { fault = WRONG_PIN.into(); continue }
                    Err(e) => { fault = format!("The card did not open: {e}"); continue }
                }
            }
            let keys = keys(&session);
            if !keys.is_empty() { return Ok(Card { session: Arc::new(Mutex::new(session)), keys, name: info.label().trim().to_string() }) }
        }
        Err(fault)
    }

    pub fn wrong_pin(fault: &str) -> bool { fault == WRONG_PIN }
}

fn keys(session: &Session) -> Vec<(PublicKey, ObjectHandle)> {
    let found = session.find_objects(&[Attribute::Class(ObjectClass::PRIVATE_KEY), Attribute::Sign(true)]).unwrap_or_default();
    found.into_iter().filter_map(|key| Some((public(session, key)?, key))).collect()
}

/// The public half in the form that SSH sends, from the private key itself or from the public key beside it.
fn public(session: &Session, key: ObjectHandle) -> Option<PublicKey> {
    let get = |object, what| session.get_attributes(object, &[what]).ok()?.into_iter().next();
    let Attribute::KeyType(kind) = get(key, AttributeType::KeyType)? else { return None };
    let beside = match get(key, AttributeType::Id) {
        Some(Attribute::Id(id)) => session.find_objects(&[Attribute::Class(ObjectClass::PUBLIC_KEY), Attribute::Id(id)]).ok().and_then(|o| o.into_iter().next()),
        _ => None,
    };
    let either = |what| get(key, what).or_else(|| get(beside?, what));
    let mut wire = vec![];
    match kind {
        KeyType::RSA => {
            let (Some(Attribute::Modulus(n)), Some(Attribute::PublicExponent(e))) = (either(AttributeType::Modulus), either(AttributeType::PublicExponent)) else { return None };
            text(&mut wire, b"ssh-rsa");
            number(&mut wire, &e);
            number(&mut wire, &n);
        }
        KeyType::EC => {
            let (Some(Attribute::EcParams(curve)), Some(Attribute::EcPoint(point))) = (either(AttributeType::EcParams), either(AttributeType::EcPoint)) else { return None };
            let name = match curve.as_slice() { P256 => "nistp256", P384 => "nistp384", P521 => "nistp521", _ => return None };
            text(&mut wire, format!("ecdsa-sha2-{name}").as_bytes());
            text(&mut wire, name.as_bytes());
            text(&mut wire, inner(&point));
        }
        KeyType::EC_EDWARDS => {
            let Some(Attribute::EcPoint(point)) = either(AttributeType::EcPoint) else { return None };
            let point = if point.len() == 32 { &point[..] } else { inner(&point) };
            if point.len() != 32 { return None }
            text(&mut wire, b"ssh-ed25519");
            text(&mut wire, point);
        }
        _ => return None,
    }
    PublicKey::from_bytes(&wire).ok()
}

const P256: &[u8] = &[6, 8, 0x2a, 0x86, 0x48, 0xce, 0x3d, 3, 1, 7];
const P384: &[u8] = &[6, 5, 0x2b, 0x81, 4, 0, 0x22];
const P521: &[u8] = &[6, 5, 0x2b, 0x81, 4, 0, 0x23];

/// What a DER octet string holds. Some cards leave the wrapping out.
fn inner(der: &[u8]) -> &[u8] {
    match der {
        [4, len, rest @ ..] if *len < 0x80 && rest.len() == usize::from(*len) => rest,
        [4, 0x81, len, rest @ ..] if rest.len() == usize::from(*len) => rest,
        _ => der,
    }
}

fn text(out: &mut Vec<u8>, bytes: &[u8]) {
    out.extend((bytes.len() as u32).to_be_bytes());
    out.extend(bytes);
}

/// A number, whose first bit would mean "negative".
fn number(out: &mut Vec<u8>, bytes: &[u8]) {
    let start = bytes.iter().position(|b| *b != 0).unwrap_or(bytes.len());
    let bytes = &bytes[start..];
    let wide = bytes.first().is_some_and(|b| *b >= 0x80);
    out.extend(((bytes.len() + usize::from(wide)) as u32).to_be_bytes());
    if wide { out.push(0) }
    out.extend(bytes);
}

/// The signature and the name of its kind.
fn sign(session: &Session, key: ObjectHandle, kind: &str, hash: Option<HashAlg>, data: &[u8]) -> cryptoki::error::Result<(String, Vec<u8>)> {
    let halves = |hash: &[u8]| {
        let raw = session.sign(&Mechanism::Ecdsa, key, hash)?;
        let mut out = vec![];
        for half in raw.chunks(raw.len().div_ceil(2)) { number(&mut out, half) }
        Ok((kind.to_string(), out))
    };
    match kind {
        "ecdsa-sha2-nistp256" => halves(&sha2::Sha256::digest(data)),
        "ecdsa-sha2-nistp384" => halves(&sha2::Sha384::digest(data)),
        "ecdsa-sha2-nistp521" => halves(&sha2::Sha512::digest(data)),
        "ssh-ed25519" => Ok((kind.into(), session.sign(&Mechanism::Eddsa(EddsaParams::new(EddsaSignatureScheme::Pure)), key, data)?)),
        _ => {
            // Every card can sign a prepared hash, but not every card can also make it.
            let (name, prefix, digest): (_, &[u8], _) = match hash {
                Some(HashAlg::Sha512) => ("rsa-sha2-512", &[0x30, 0x51, 0x30, 0x0d, 6, 9, 0x60, 0x86, 0x48, 1, 0x65, 3, 4, 2, 3, 5, 0, 4, 0x40], sha2::Sha512::digest(data).to_vec()),
                Some(_) => ("rsa-sha2-256", &[0x30, 0x31, 0x30, 0x0d, 6, 9, 0x60, 0x86, 0x48, 1, 0x65, 3, 4, 2, 1, 5, 0, 4, 0x20], sha2::Sha256::digest(data).to_vec()),
                None => ("ssh-rsa", &[0x30, 0x21, 0x30, 9, 6, 5, 0x2b, 0x0e, 3, 2, 0x1a, 5, 0, 4, 0x14], sha1::Sha1::digest(data).to_vec()),
            };
            Ok((name.into(), session.sign(&Mechanism::RsaPkcs, key, &[prefix, &digest].concat())?))
        }
    }
}

#[derive(Debug)]
pub struct Refused(pub String);
impl From<russh::SendError> for Refused { fn from(_: russh::SendError) -> Self { Refused("The connection was closed.".into()) } }

impl russh::Signer for Card {
    type Error = Refused;

    async fn auth_sign(&mut self, key: &AgentIdentity, hash: Option<HashAlg>, mut data: Vec<u8>) -> Result<Vec<u8>, Refused> {
        let AgentIdentity::PublicKey { key, .. } = key else { return Err(Refused("The card has no certificates.".into())) };
        let handle = self.keys.iter().find(|(k, _)| k.key_data() == key.key_data()).map(|(_, h)| *h).ok_or(Refused("The card lost its key.".into()))?;
        let (session, kind) = (self.session.clone(), key.algorithm().as_str().to_string());
        // Some cards wait for a touch.
        let work = tokio::task::spawn_blocking(move || {
            let (name, signature) = sign(&session.lock().unwrap(), handle, &kind, hash, &data)?;
            let mut whole = vec![];
            text(&mut whole, name.as_bytes());
            text(&mut whole, &signature);
            text(&mut data, &whole);
            Ok(data)
        });
        work.await.map_err(|_| Refused("The card did not sign.".into()))?.map_err(|e: cryptoki::error::Error| Refused(format!("The card did not sign: {e}")))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_and_wrappings() {
        let n = |bytes: &[u8]| { let mut out = vec![]; number(&mut out, bytes); out };
        assert_eq!([n(&[0, 0, 5]), n(&[0x80]), n(&[])], [vec![0, 0, 0, 1, 5], vec![0, 0, 0, 2, 0, 0x80], vec![0, 0, 0, 0]]);
        assert_eq!((inner(&[4, 2, 7, 8]), inner(&[4, 9, 7, 8])), (&[7u8, 8][..], &[4u8, 9, 7, 8][..]));
        assert!(Card::open(Path::new("/nowhere.so"), None).err().unwrap().starts_with("There is no library"));
    }
}
