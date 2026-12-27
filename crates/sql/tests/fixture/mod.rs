use owc_keys::{FleetSecret, SecretKey};
use std::path::Path;

pub fn fleet() -> FleetSecret {
    FleetSecret {
        network_id: [8; 32],
        key: SecretKey::from_bytes(&[9; 32]),
    }
}

pub fn keys(dir: &Path) {
    owc_keys::save_private(&dir.join("peer.key"), &[7; 32]).unwrap();
    fleet().save(&dir.join(owc_keys::FLEET_KEY)).unwrap();
}
