use std::fmt;

use libp2p::identity::{Keypair, ed25519};

#[derive(Debug)]
pub struct IdentityError(String);

impl fmt::Display for IdentityError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for IdentityError {}

pub fn keypair_from_secret(mut secret: [u8; 32]) -> Result<Keypair, IdentityError> {
    let secret = ed25519::SecretKey::try_from_bytes(&mut secret)
        .map_err(|error| IdentityError(format!("invalid ed25519 peer secret: {error}")))?;
    Ok(Keypair::from(ed25519::Keypair::from(secret)))
}

pub fn public_key_bytes(keypair: &Keypair) -> Option<[u8; 32]> {
    let ed = keypair.public().try_into_ed25519().ok()?;
    Some(ed.to_bytes())
}
