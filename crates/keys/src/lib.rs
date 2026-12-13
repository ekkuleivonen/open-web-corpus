use std::fs::{self, File};
use std::io::{self, Write};
use std::path::Path;

use iroh_base::SecretKey;

const KEY: &str = "peer.key";

pub fn load(dir: &Path) -> io::Result<SecretKey> {
    let bytes = fs::read(dir.join(KEY))?;
    let seed = bytes
        .try_into()
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "peer.key is not 32 bytes"))?;
    Ok(SecretKey::from_bytes(&seed))
}

pub fn create(dir: &Path) -> io::Result<SecretKey> {
    let key = SecretKey::generate();
    let mut temp = tempfile::NamedTempFile::new_in(dir)?;
    temp.write_all(&key.to_bytes())?;
    temp.as_file().sync_all()?;
    temp.persist_noclobber(dir.join(KEY))?;
    File::open(dir)?.sync_all()?;
    Ok(key)
}
