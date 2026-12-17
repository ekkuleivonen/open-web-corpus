use std::collections::BTreeMap;

use iroh_base::EndpointId;

use crate::manifest::PeerRecord;

const RANK_DOMAIN: &[u8] = b"owc:rank:v1";
const LN2_Q48: u128 = 195_103_586_505_167;

fn site_peer_hash(site: &str, peer_id: EndpointId) -> u64 {
    let mut hasher = blake3::Hasher::new();
    hasher.update(RANK_DOMAIN);
    hasher.update(&(site.len() as u64).to_le_bytes());
    hasher.update(site.as_bytes());
    hasher.update(peer_id.as_bytes());
    let digest = hasher.finalize();
    u64::from_le_bytes(digest.as_bytes()[..8].try_into().unwrap())
}

fn neg_ln_q48(hash: u64) -> u64 {
    if hash == 0 {
        return (64 * LN2_Q48) as u64;
    }
    let lz = hash.leading_zeros() as u128;
    let m = (hash << lz) as u128;
    let num = (1u128 << 64) - m;
    let den = (1u128 << 64) + m;
    let y = (num << 48) / den;
    let y2 = (y * y) >> 48;
    let mut term = y;
    let mut sum = 0u128;
    for k in 0..16u128 {
        sum += term / (2 * k + 1);
        term = (term * y2) >> 48;
    }
    let result = lz * LN2_Q48 + 2 * sum;
    result.max(1) as u64
}

pub fn holders(peers: &[PeerRecord], site: &str, k: usize) -> Vec<EndpointId> {
    if k == 0 {
        return Vec::new();
    }
    let mut latest: BTreeMap<[u8; 32], (EndpointId, u64, u64)> = BTreeMap::new();
    for peer in peers {
        let key = *peer.peer_id.as_bytes();
        match latest.get(&key) {
            Some(&(_, seq, _)) if seq >= peer.seq => {}
            _ => {
                latest.insert(key, (peer.peer_id, peer.seq, peer.offered_bytes));
            }
        }
    }
    let mut ranked: Vec<(EndpointId, u64, u64)> = latest
        .into_values()
        .filter(|&(_, _, offered)| offered > 0)
        .map(|(peer_id, _, offered)| {
            let cost = neg_ln_q48(site_peer_hash(site, peer_id));
            (peer_id, offered, cost)
        })
        .collect();
    ranked.sort_by(|&(a_id, a_weight, a_cost), &(b_id, b_weight, b_cost)| {
        let lhs = u128::from(b_weight) * u128::from(a_cost);
        let rhs = u128::from(a_weight) * u128::from(b_cost);
        lhs.cmp(&rhs)
            .then_with(|| a_id.as_bytes().cmp(b_id.as_bytes()))
    });
    ranked.truncate(k);
    ranked.into_iter().map(|(peer_id, _, _)| peer_id).collect()
}
