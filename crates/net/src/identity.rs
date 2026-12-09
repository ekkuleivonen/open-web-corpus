use std::fmt;

use libp2p::PeerId;
use libp2p::identity::{Keypair, PublicKey, ed25519};

const MULTIHASH_IDENTITY_CODE: u64 = 0x00;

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

pub fn owc_peer_id(peer_id: &PeerId) -> Option<[u8; 32]> {
    let multihash: libp2p::multihash::Multihash<64> = (*peer_id).into();
    if multihash.code() != MULTIHASH_IDENTITY_CODE {
        return None;
    }
    let public = PublicKey::try_decode_protobuf(multihash.digest()).ok()?;
    if PeerId::from_public_key(&public) != *peer_id {
        return None;
    }
    let ed = public.try_into_ed25519().ok()?;
    Some(ed.to_bytes())
}

pub fn wire_peer_id(owc_id: [u8; 32]) -> Result<PeerId, IdentityError> {
    let ed = ed25519::PublicKey::try_from_bytes(&owc_id)
        .map_err(|error| IdentityError(format!("invalid ed25519 peer id: {error}")))?;
    Ok(PeerId::from_public_key(&PublicKey::from(ed)))
}

pub fn format_peer_id(owc_id: &[u8; 32]) -> String {
    let mut out = String::with_capacity(64);
    for byte in owc_id {
        use std::fmt::Write;
        let _ = write!(&mut out, "{byte:02x}");
    }
    out
}

pub fn parse_peer_id(hex: &str) -> Result<[u8; 32], IdentityError> {
    if !hex.is_ascii() || hex.len() != 64 {
        return Err(IdentityError(format!(
            "peer id must be 64 ASCII hex characters, got {} bytes",
            hex.len()
        )));
    }
    let mut out = [0u8; 32];
    let (pairs, _) = hex.as_bytes().as_chunks::<2>();
    for (pair, slot) in pairs.iter().zip(out.iter_mut()) {
        let text = std::str::from_utf8(pair)
            .map_err(|_| IdentityError(format!("invalid hex in peer id: {hex}")))?;
        *slot = u8::from_str_radix(text, 16)
            .map_err(|_| IdentityError(format!("invalid hex in peer id: {hex}")))?;
    }
    Ok(out)
}
