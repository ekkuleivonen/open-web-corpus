use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};

use ed25519_dalek::{Signature, Signer, SigningKey, VerifyingKey};

static TEMP_SEQ: AtomicU64 = AtomicU64::new(0);

pub const PEER_KEY_FILE: &str = "peer.key";

fn load_secret_file(path: &Path) -> io::Result<SigningKey> {
    let mut file = File::open(path)?;
    let mut secret = Vec::new();
    file.read_to_end(&mut secret)?;
    let secret: [u8; 32] = secret.try_into().map_err(|_| {
        io::Error::new(
            io::ErrorKind::InvalidData,
            format!("{PEER_KEY_FILE} is not 32 bytes"),
        )
    })?;
    Ok(SigningKey::from_bytes(&secret))
}

pub struct PeerKey {
    signing: SigningKey,
}

impl PeerKey {
    pub fn load(dir: &Path) -> io::Result<Self> {
        Ok(Self {
            signing: load_secret_file(&dir.join(PEER_KEY_FILE))?,
        })
    }
    pub fn load_or_create(dir: &Path) -> io::Result<PeerKey> {
        fs::create_dir_all(dir)?;
        let path = dir.join(PEER_KEY_FILE);
        match load_secret_file(&path) {
            Ok(signing) => return Ok(PeerKey { signing }),
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(error),
        }

        let mut secret = [0u8; 32];
        getrandom::fill(&mut secret).map_err(io::Error::other)?;
        let seq = TEMP_SEQ.fetch_add(1, Ordering::Relaxed);
        let tmp = dir.join(format!("{PEER_KEY_FILE}.{}.{seq}.tmp", std::process::id()));
        let written = (|| -> io::Result<()> {
            let mut file = OpenOptions::new()
                .write(true)
                .create_new(true)
                .mode(0o600)
                .open(&tmp)?;
            file.write_all(&secret)?;
            file.sync_all()
        })();
        if let Err(error) = written {
            let _ = fs::remove_file(&tmp);
            return Err(error);
        }

        let linked = fs::hard_link(&tmp, &path);
        let _ = fs::remove_file(&tmp);
        match linked {
            Ok(()) => {
                File::open(dir)?.sync_all()?;
                Ok(PeerKey {
                    signing: SigningKey::from_bytes(&secret),
                })
            }
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => Ok(PeerKey {
                signing: load_secret_file(&path)?,
            }),
            Err(error) => Err(error),
        }
    }

    pub fn public(&self) -> [u8; 32] {
        self.signing.verifying_key().to_bytes()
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
