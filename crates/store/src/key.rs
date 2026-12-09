use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::path::Path;

use ed25519_dalek::{Signature, Signer, SigningKey, VerifyingKey};

use crate::disk::sync_dir;

pub struct PeerKey {
    signing: SigningKey,
}

impl PeerKey {
    pub fn load_or_create(dir: &Path) -> io::Result<PeerKey> {
        let path = dir.join("peer.key");
        match File::open(&path) {
            Ok(mut file) => {
                let mut secret = Vec::new();
                file.read_to_end(&mut secret)?;
                let secret: [u8; 32] = secret.try_into().map_err(|_| {
                    io::Error::new(io::ErrorKind::InvalidData, "peer.key is not 32 bytes")
                })?;
                Ok(PeerKey {
                    signing: SigningKey::from_bytes(&secret),
                })
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => PeerKey::create(dir),
            Err(error) => Err(error),
        }
    }

    fn create(dir: &Path) -> io::Result<PeerKey> {
        let mut secret = [0u8; 32];
        getrandom::fill(&mut secret).map_err(io::Error::other)?;
        let unfinished = dir.join("peer.key.tmp");
        let _ = fs::remove_file(&unfinished);
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&unfinished)?;
        file.write_all(&secret)?;
        file.sync_all()?;
        fs::rename(&unfinished, dir.join("peer.key"))?;
        sync_dir(dir)?;
        Ok(PeerKey {
            signing: SigningKey::from_bytes(&secret),
        })
    }

    pub fn public(&self) -> [u8; 32] {
        self.signing.verifying_key().to_bytes()
    }

    pub fn secret(&self) -> [u8; 32] {
        self.signing.to_bytes()
    }

    pub fn sign(&self, message: &[u8]) -> [u8; 64] {
        self.signing.sign(message).to_bytes()
    }
}

pub fn signature_holds(public: &[u8; 32], message: &[u8], signature: &[u8; 64]) -> bool {
    VerifyingKey::from_bytes(public).is_ok_and(|key| {
        key.verify_strict(message, &Signature::from_bytes(signature))
            .is_ok()
    })
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::PermissionsExt;

    use super::*;

    #[test]
    fn the_key_is_made_once_and_kept() {
        let dir = tempfile::tempdir().unwrap();
        let first = PeerKey::load_or_create(dir.path()).unwrap();
        let again = PeerKey::load_or_create(dir.path()).unwrap();
        assert_eq!(first.public(), again.public());
        let mode = fs::metadata(dir.path().join("peer.key"))
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o600);
    }

    #[test]
    fn a_damaged_key_file_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("peer.key"), [7u8; 31]).unwrap();
        assert!(PeerKey::load_or_create(dir.path()).is_err());
    }

    #[test]
    fn signatures_check_only_the_message_they_were_made_for() {
        let dir = tempfile::tempdir().unwrap();
        let key = PeerKey::load_or_create(dir.path()).unwrap();
        let signature = key.sign(b"one");
        assert!(signature_holds(&key.public(), b"one", &signature));
        assert!(!signature_holds(&key.public(), b"two", &signature));
    }
}
