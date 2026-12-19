use std::cmp::Ordering;

const FRACTION_BITS: u32 = 32;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Peer<I> {
    pub id: I,
    pub weight: u64,
}

pub fn peers_for_everything<I: Ord>(board: &[Peer<I>]) -> Vec<&Peer<I>> {
    let mut peers: Vec<_> = board.iter().filter(|peer| peer.weight > 0).collect();
    peers.sort_unstable_by_key(|peer| &peer.id);
    peers
}

pub fn ranking<I>(board: &[Peer<I>], key: &[u8]) -> Vec<I>
where
    I: AsRef<[u8]> + Clone,
{
    let mut draws: Vec<(Draw, &I)> = board
        .iter()
        .map(|peer| (Draw::new(key, peer.id.as_ref(), peer.weight), &peer.id))
        .collect();
    draws.sort_by(|(left, left_id), (right, right_id)| {
        left.order(right)
            .then_with(|| left_id.as_ref().cmp(right_id.as_ref()))
    });
    draws.into_iter().map(|(_, id)| id.clone()).collect()
}

pub fn choose<I: Clone>(
    ranking: &[I],
    enough: impl Fn(&[I]) -> bool,
    fits: impl Fn(&I) -> bool,
) -> Vec<I> {
    let mut taken = Vec::new();
    for id in ranking {
        if enough(&taken) {
            break;
        }
        if fits(id) {
            taken.push(id.clone());
        }
    }
    taken
}

struct Draw {
    hash: u64,
    distance: u64,
    weight: u64,
}

impl Draw {
    fn new(key: &[u8], id: &[u8], weight: u64) -> Self {
        let hash = hash(key, id);
        Self {
            hash,
            distance: distance(hash),
            weight,
        }
    }

    fn order(&self, other: &Self) -> Ordering {
        let by_weight = match (self.weight, other.weight) {
            (0, 0) => Ordering::Equal,
            (0, _) => Ordering::Greater,
            (_, 0) => Ordering::Less,
            (mine, theirs) => {
                let left = u128::from(self.distance) * u128::from(theirs);
                let right = u128::from(other.distance) * u128::from(mine);
                left.cmp(&right)
            }
        };
        by_weight.then_with(|| other.hash.cmp(&self.hash))
    }
}

fn hash(key: &[u8], id: &[u8]) -> u64 {
    let mut hasher = blake3::Hasher::new_derive_key("open-web-corpus ranking draw");
    hasher.update(&(key.len() as u64).to_le_bytes());
    hasher.update(key);
    hasher.update(id);
    let mut first = [0; 8];
    first.copy_from_slice(&hasher.finalize().as_bytes()[..8]);
    u64::from_le_bytes(first)
}

fn distance(hash: u64) -> u64 {
    (64 << FRACTION_BITS) - log2(u128::from(hash) + 1)
}

fn log2(value: u128) -> u64 {
    let whole = 127 - value.leading_zeros();
    let mut mantissa = ((value << (127 - whole)) >> 64) as u64;
    let mut fraction = 0;
    for _ in 0..FRACTION_BITS {
        let square = (u128::from(mantissa) * u128::from(mantissa)) >> 63;
        fraction <<= 1;
        if square >> 64 == 0 {
            mantissa = square as u64;
        } else {
            mantissa = (square >> 1) as u64;
            fraction |= 1;
        }
    }
    (u64::from(whole) << FRACTION_BITS) | fraction
}

#[cfg(test)]
mod tests {
    use super::*;

    fn board(peers: &[(&'static str, u64)]) -> Vec<Peer<&'static str>> {
        peers
            .iter()
            .map(|&(id, weight)| Peer { id, weight })
            .collect()
    }

    #[test]
    fn a_question_about_everything_asks_storage_peers_in_id_order() {
        let mut peers = board(&[("c", 5), ("b", 0), ("a", 1)]);
        let expected = board(&[("a", 1), ("c", 5)]);
        assert_eq!(peers_for_everything(&peers), [&expected[0], &expected[1]]);
        peers.reverse();
        assert_eq!(peers_for_everything(&peers), [&expected[0], &expected[1]]);
    }

    #[test]
    fn an_empty_board_names_nobody_for_a_question_about_everything() {
        assert!(peers_for_everything(&board(&[])).is_empty());
    }

    fn five() -> Vec<Peer<&'static str>> {
        board(&[
            ("a120", 100),
            ("b202", 250),
            ("c771", 500),
            ("j990", 1000),
            ("k310", 8000),
        ])
    }

    fn keys(count: usize) -> Vec<String> {
        (0..count)
            .map(|index| format!("site-{index}.test"))
            .collect()
    }

    #[test]
    fn one_peer_is_the_whole_ranking() {
        assert_eq!(ranking(&board(&[("a120", 1)]), b"example.com"), ["a120"]);
        assert!(ranking(&board(&[]), b"example.com").is_empty());
    }

    #[test]
    fn rankings_are_pinned() {
        let board = five();
        assert_eq!(
            ranking(&board, b"example.com"),
            ["b202", "k310", "c771", "j990", "a120"]
        );
        assert_eq!(
            ranking(&board, b"wikipedia.org"),
            ["k310", "j990", "b202", "c771", "a120"]
        );
        assert_eq!(
            ranking(&board, b"owc.test"),
            ["k310", "c771", "j990", "b202", "a120"]
        );
    }

    #[test]
    fn logarithms_are_pinned() {
        assert_eq!(log2(1), 0);
        assert_eq!(log2(2), 1 << 32);
        assert_eq!(log2(3), 6_807_362_105);
        assert_eq!(log2(1_000_000_007), 128_408_152_788);
        assert_eq!(log2(u128::from(u64::MAX)), 274_877_906_943);
        assert_eq!(log2(1 << 64), 64 << 32);
    }

    #[test]
    fn the_rest_keep_their_order_when_a_peer_joins_or_grows() {
        let before = five();
        let mut joined = before.clone();
        joined.push(Peer {
            id: "f400",
            weight: 2000,
        });
        let mut grown = before.clone();
        grown[1].weight *= 8;
        for key in keys(500) {
            let old = ranking(&before, key.as_bytes());
            let mut with_newcomer = ranking(&joined, key.as_bytes());
            with_newcomer.retain(|id| *id != "f400");
            assert_eq!(with_newcomer, old, "{key}");
            let without_grown = |ranking: Vec<&'static str>| -> Vec<&'static str> {
                ranking.into_iter().filter(|id| *id != "b202").collect()
            };
            assert_eq!(
                without_grown(ranking(&grown, key.as_bytes())),
                without_grown(old),
                "{key}"
            );
        }
    }

    #[test]
    fn first_place_follows_weight() {
        let board = board(&[("a120", 1), ("b202", 3)]);
        let keys = keys(20_000);
        let heavy_first = keys
            .iter()
            .filter(|key| ranking(&board, key.as_bytes())[0] == "b202")
            .count();
        assert!(
            (14_700..=15_300).contains(&heavy_first),
            "the peer with three quarters of the weight came first {heavy_first} times in 20000"
        );
    }

    #[test]
    fn a_peer_with_no_weight_comes_last() {
        let board = board(&[("a120", 0), ("b202", 1), ("c771", 1)]);
        for key in keys(200) {
            assert_eq!(ranking(&board, key.as_bytes())[2], "a120", "{key}");
        }
    }

    #[test]
    fn choose_takes_peers_that_fit_until_there_are_enough() {
        let ranking = ["a120", "b202", "c771", "j990"];
        let chosen = choose(&ranking, |taken| taken.len() >= 2, |id| *id != "b202");
        assert_eq!(chosen, ["a120", "c771"]);
        assert_eq!(
            choose(&ranking, |taken| taken.len() >= 9, |_| true),
            ranking
        );
    }
}
