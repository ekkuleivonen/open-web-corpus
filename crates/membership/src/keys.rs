use std::fmt;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};

use ed25519_dalek::{Signature, Signer, SigningKey, VerifyingKey};
use sha2::{Digest, Sha256};

static TEMP_SEQ: AtomicU64 = AtomicU64::new(0);

pub const PEER_KEY_FILE: &str = "peer.key";
pub const MEMBER_KEY_FILE: &str = "member.key";

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct IdError(String);

impl fmt::Display for IdError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for IdError {}

pub fn sync_dir(dir: &Path) -> io::Result<()> {
    File::open(dir)?.sync_all()
}

pub fn atomic_write(path: &Path, bytes: &[u8], mode: u32) -> io::Result<()> {
    let dir = path
        .parent()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "path has no parent"))?;
    fs::create_dir_all(dir)?;
    let name = path
        .file_name()
        .and_then(|value| value.to_str())
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "invalid file name"))?;
    let seq = TEMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let tmp = dir.join(format!("{name}.{}.{seq}.tmp", std::process::id()));
    let result = (|| -> io::Result<()> {
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(mode)
            .open(&tmp)?;
        file.write_all(bytes)?;
        file.sync_all()?;
        fs::rename(&tmp, path)?;
        sync_dir(dir)
    })();
    if result.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    result
}

fn load_secret_file(path: &Path, label: &str) -> io::Result<SigningKey> {
    let mut file = File::open(path)?;
    let mut secret = Vec::new();
    file.read_to_end(&mut secret)?;
    let secret: [u8; 32] = secret.try_into().map_err(|_| {
        io::Error::new(
            io::ErrorKind::InvalidData,
            format!("{label} is not 32 bytes"),
        )
    })?;
    Ok(SigningKey::from_bytes(&secret))
}

fn load_or_create_secret_file(dir: &Path, file_name: &str) -> io::Result<SigningKey> {
    fs::create_dir_all(dir)?;
    let path = dir.join(file_name);
    match load_secret_file(&path, file_name) {
        Ok(signing) => return Ok(signing),
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => return Err(error),
    }

    let mut secret = [0u8; 32];
    getrandom::fill(&mut secret).map_err(io::Error::other)?;
    let seq = TEMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let tmp = dir.join(format!("{file_name}.{}.{seq}.tmp", std::process::id()));
    let write_res = (|| -> io::Result<()> {
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&tmp)?;
        file.write_all(&secret)?;
        file.sync_all()
    })();
    if let Err(error) = write_res {
        let _ = fs::remove_file(&tmp);
        return Err(error);
    }

    let link_res = fs::hard_link(&tmp, &path);
    let _ = fs::remove_file(&tmp);
    match link_res {
        Ok(()) => {
            sync_dir(dir)?;
            Ok(SigningKey::from_bytes(&secret))
        }
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
            load_secret_file(&path, file_name)
        }
        Err(error) => Err(error),
    }
}

pub struct PeerKey {
    signing: SigningKey,
}

impl PeerKey {
    pub fn load_or_create(dir: &Path) -> io::Result<PeerKey> {
        Ok(PeerKey {
            signing: load_or_create_secret_file(dir, PEER_KEY_FILE)?,
        })
    }

    pub fn load(dir: &Path) -> io::Result<PeerKey> {
        Ok(PeerKey {
            signing: load_secret_file(&dir.join(PEER_KEY_FILE), PEER_KEY_FILE)?,
        })
    }

    pub fn from_secret(secret: [u8; 32]) -> PeerKey {
        PeerKey {
            signing: SigningKey::from_bytes(&secret),
        }
    }

    pub fn generate() -> io::Result<PeerKey> {
        let mut secret = [0u8; 32];
        getrandom::fill(&mut secret).map_err(io::Error::other)?;
        Ok(PeerKey::from_secret(secret))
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

#[derive(Clone)]
pub struct MemberKey {
    signing: SigningKey,
}

impl MemberKey {
    pub fn load_or_create(dir: &Path) -> io::Result<MemberKey> {
        Ok(MemberKey {
            signing: load_or_create_secret_file(dir, MEMBER_KEY_FILE)?,
        })
    }

    pub fn load(dir: &Path) -> io::Result<MemberKey> {
        Ok(MemberKey {
            signing: load_secret_file(&dir.join(MEMBER_KEY_FILE), MEMBER_KEY_FILE)?,
        })
    }

    pub fn from_secret(secret: [u8; 32]) -> MemberKey {
        MemberKey {
            signing: SigningKey::from_bytes(&secret),
        }
    }

    pub fn generate() -> io::Result<MemberKey> {
        let mut secret = [0u8; 32];
        getrandom::fill(&mut secret).map_err(io::Error::other)?;
        Ok(MemberKey::from_secret(secret))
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

pub fn sha256(bytes: &[u8]) -> [u8; 32] {
    Sha256::digest(bytes).into()
}

pub fn format_id(id: &[u8; 32]) -> String {
    let mut out = String::with_capacity(64);
    for byte in id {
        use std::fmt::Write;
        let _ = write!(&mut out, "{byte:02x}");
    }
    out
}

pub fn parse_id(hex: &str) -> Result<[u8; 32], IdError> {
    if !hex.is_ascii() || hex.len() != 64 {
        return Err(IdError(format!(
            "id must be 64 ASCII hex characters, got {} bytes",
            hex.len()
        )));
    }
    let mut out = [0u8; 32];
    let (pairs, _) = hex.as_bytes().as_chunks::<2>();
    for (pair, slot) in pairs.iter().zip(out.iter_mut()) {
        let text =
            std::str::from_utf8(pair).map_err(|_| IdError(format!("invalid hex in id: {hex}")))?;
        *slot = u8::from_str_radix(text, 16)
            .map_err(|_| IdError(format!("invalid hex in id: {hex}")))?;
    }
    Ok(out)
}
