//! A small append-only key history, shared by every storage backend.
//! Changing the passphrase or recovery key starts a new generation. Old keys
//! can read old revisions but cannot decrypt new uploads.
use super::*;
use std::collections::BTreeMap;

#[derive(Default, Serialize, Deserialize)]
pub(super) struct Ring {
    generations: Vec<Generation>,
    // ZS01 used a per-file password KDF. Preserve only its file-specific keys.
    pub legacy: BTreeMap<String, [u8; 32]>,
}

#[derive(Serialize, Deserialize)]
struct Generation {
    name: String,
    key: [u8; 32],
}

impl Drop for Generation {
    fn drop(&mut self) { self.key.zeroize() }
}

impl Drop for Ring {
    fn drop(&mut self) { self.legacy.values_mut().for_each(Zeroize::zeroize) }
}

pub(super) fn number(name: &str) -> Option<u64> { super::sequence(name, ".keys") }

fn listed(names: &[String]) -> Vec<&str> {
    names.iter().map(String::as_str).filter(|n| number(n).is_some()).collect()
}

impl Ring {
    pub fn at(&self, generation: u64) -> Done<crypto::Key> {
        let index = usize::try_from(generation).ok().and_then(|n| n.checked_sub(1)).ok_or("Invalid key generation.")?;
        self.generations.get(index).map(|g| Zeroizing::new(g.key)).ok_or("A newer cloud key is required. Sync again.".into())
    }

    pub fn write(&self, name: &str, data: &Revision) -> Done<Vec<u8>> {
        let generation = self.generations.len() as u64;
        crypto::write_revision(&self.at(generation)?, generation, name, data)
    }

    fn migrate(backend: &Backend, names: &[String], phrase: &str) -> Done<Self> {
        let mut ring = Self::default();
        for name in names.iter().filter(|n| super::number(n).is_some()) {
            let bytes = backend.get(name)?;
            if !crypto::legacy(&bytes) { return Err("The cloud key file is missing. Restore the complete sync folder.".into()) }
            let key = crypto::legacy_key(phrase, &bytes)?;
            ring.legacy.insert(name.clone(), *key);
            let revision = crypto::read_revision(&ring, name, &bytes)?;
            revision.data.validate()?;
        }
        Ok(ring)
    }

    fn verify(&self, list: &[&str]) -> Done<()> {
        if !self.generations.iter().map(|g| g.name.as_str()).eq(list.iter().copied()) {
            return Err("The cloud key history is incomplete or has conflicting changes. Sync has stopped.".into())
        }
        Ok(())
    }

    // Always verify the complete chain, including on a fresh installation.
    pub fn load(job: &mut Job, backend: &Backend, names: &[String]) -> Done<Self> {
        let records = listed(names);
        let latest = records.last().copied();
        if !job.profile.key_file.is_empty() && !records.contains(&job.profile.key_file.as_str()) {
            return Err("A previously used cloud key file is missing. Restore the complete sync folder.".into())
        }
        if records.iter().enumerate().any(|(i, name)| number(name) != Some(i as u64 + 1)) {
            return Err("Cloud key files are missing or conflicting. Check the sync folder.".into())
        }
        let mut phrase = job.phrase.as_str();
        let mut recovery = None;
        let mut opening = None;
        let mut rotate = false;
        match &job.request {
            Request::Change(new) => {
                if new.as_str() == phrase { return Err("Choose a different passphrase.".into()) }
                phrase = new;
                rotate = true;
            }
            Request::Recovery(code) => {
                recovery = Some(crypto::recovery_key(code)?);
                rotate = true;
            }
            Request::Recover(code) => {
                if latest.is_none() { return Err("No ZS02 keys were found to recover.".into()) }
                opening = Some(crypto::recovery_key(code)?);
                rotate = true;
            }
            Request::Upgrade(_) if latest.is_some() || !names.iter().any(|n| super::number(n).is_some()) => {
                return Err("Choose a ZS01 folder that has not been upgraded yet.".into())
            }
            _ => {}
        }
        check_phrase(phrase)?;
        let mut ring = if let Some(name) = latest {
            let bytes = backend.get(name)?;
            let ring: Self = crypto::unlock(&job.phrase, opening.as_ref(), name.as_bytes(), &bytes)?;
            ring.verify(&records)?;
            ring
        } else {
            let old = if let Request::Upgrade(old) = &job.request { old.as_str() } else { &job.phrase };
            Self::migrate(backend, names, old)?
        };
        if latest.is_none() || rotate {
            let seq = records.len() + 1;
            let name = format!("zshell-v1-{seq:012}-{}.keys", vault::hex(&vault::random::<16>()?));
            ring.generations.push(Generation { name: name.clone(), key: vault::random()? });
            let data = crypto::protect(phrase, recovery.as_ref(), name.as_bytes(), &ring)?;
            backend.put(&name, &data)?;
        }
        job.profile.key_file = ring.generations.last().ok_or("Missing sync key.")?.name.clone();
        Ok(ring)
    }
}
