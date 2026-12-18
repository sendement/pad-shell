//! The codes: a hash for each user, in a folder only root reads.

use anyhow::{Context, Result};
use argon2::password_hash::{PasswordHash, PasswordHasher, PasswordVerifier, SaltString, rand_core::OsRng};
use argon2::Argon2;
use serde::{Deserialize, Serialize};
use std::io::Write;
use std::os::unix::fs::OpenOptionsExt;
use std::path::PathBuf;

/// Wrong ones in a row, over any time; then the password only, until
/// someone who knows it allows codes again.
pub const TRIES: u32 = 5;

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Record {
    hash: String,
    wrong: u32,
    /// How long it is: checked as soon as so many are pressed, no Menu
    /// (one try still, as with Menu). Learnt at the first right one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    len: Option<usize>,
}

impl Record {
    pub fn new(code: &[u8]) -> Result<Record> {
        let salt = SaltString::generate(&mut OsRng);
        let hash = Argon2::default().hash_password(code, &salt).map_err(|e| anyhow::anyhow!("{e}"))?;
        Ok(Record { hash: hash.to_string(), wrong: 0, len: Some(code.len()) })
    }

    pub fn matches(&self, code: &[u8]) -> bool {
        PasswordHash::new(&self.hash).is_ok_and(|h| Argon2::default().verify_password(code, &h).is_ok())
    }

    pub fn len(&self) -> Option<usize> {
        self.len
    }

    pub fn left(&self) -> u32 {
        TRIES.saturating_sub(self.wrong)
    }
}

pub struct Store(pub PathBuf);

impl Store {
    fn file(&self, uid: u32) -> PathBuf {
        self.0.join(format!("{uid}.json"))
    }

    /// A broken file is no code at all.
    pub fn load(&self, uid: u32) -> Option<Record> {
        serde_json::from_slice(&std::fs::read(self.file(uid)).ok()?).ok()
    }

    pub fn save(&self, uid: u32, r: &Record) -> Result<()> {
        let tmp = self.0.join(format!("{uid}.new"));
        let _ = std::fs::remove_file(&tmp);
        let mut f = std::fs::OpenOptions::new().write(true).create_new(true).mode(0o600).open(&tmp)?;
        f.write_all(&serde_json::to_vec(r)?)?;
        f.sync_all()?;
        std::fs::rename(&tmp, self.file(uid))?;
        // The name too: a count of wrong tries must outlive a power cut.
        std::fs::File::open(&self.0)?.sync_all()?;
        Ok(())
    }

    /// One more wrong; how many are left.
    pub fn wrong(&self, uid: u32) -> Result<u32> {
        let mut r = self.load(uid).context("no code set")?;
        r.wrong = r.wrong.saturating_add(1);
        self.save(uid, &r)?;
        Ok(r.left())
    }

    /// No wrong ones any more; `len`: the right one's length, now known.
    pub fn unlock(&self, uid: u32, len: Option<usize>) -> Result<()> {
        let mut r = self.load(uid).context("no code set")?;
        r.wrong = 0;
        if len.is_some() {
            r.len = len;
        }
        self.save(uid, &r)
    }

    pub fn remove(&self, uid: u32) -> Result<()> {
        match std::fs::remove_file(self.file(uid)) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e.into()),
            _ => Ok(()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    #[test]
    fn kept_as_a_hash_and_counted() {
        let d = std::env::temp_dir().join(format!("pad-code-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        let s = Store(d.clone());
        assert!(s.load(7).is_none() && s.wrong(7).is_err());
        s.save(7, &Record::new(&[1, 2, 3, 4, 5, 6]).unwrap()).unwrap();
        let r = s.load(7).unwrap();
        assert!(r.matches(&[1, 2, 3, 4, 5, 6]) && !r.matches(&[1, 2, 3, 4, 5]) && !r.matches(&[]));
        assert!(r.hash.starts_with("$argon2id$"));
        assert_eq!(std::fs::metadata(s.file(7)).unwrap().permissions().mode() & 0o777, 0o600);
        for left in [4, 3, 2, 1, 0, 0] {
            assert_eq!(s.wrong(7).unwrap(), left);
        }
        s.unlock(7, None).unwrap();
        assert_eq!(s.load(7).unwrap().left(), TRIES);
        std::fs::write(s.file(7), "{").unwrap();
        assert!(s.load(7).is_none());
        s.remove(7).unwrap();
        s.remove(7).unwrap();
        std::fs::remove_dir_all(d).unwrap();
    }
}
