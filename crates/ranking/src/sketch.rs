use crate::{ARCHIVE_SHARE, hash};

pub const PLACES: usize = 256;
pub type Sketch = [u8; PLACES];

const LOWEST: f64 = 32.0;
const MOST_FOR_ITS_OFFER: u64 = 2;

pub fn add_segment(sketch: &mut Sketch, key: &str, bytes: u64) {
    if bytes == 0 {
        return;
    }
    let mut seed = hash(b"sketch", key.as_bytes());
    for place in sketch {
        seed = seed.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = seed;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^= z >> 31;
        let draw = ((z >> 11) as f64 + 0.5) / (1u64 << 53) as f64;
        let quarters = 4.0 * (bytes as f64 / -draw.ln()).log2() + LOWEST;
        *place = (*place).max(quarters.round().clamp(1.0, 255.0) as u8);
    }
}

pub fn merge(sketch: &mut Sketch, other: &Sketch) {
    for (place, other) in sketch.iter_mut().zip(other) {
        *place = (*place).max(*other);
    }
}

fn archive_bytes(sketch: &Sketch) -> u64 {
    if sketch.contains(&0) {
        return 0;
    }
    let sum: f64 = sketch
        .iter()
        .map(|&place| ((LOWEST - f64::from(place)) / 4.0).exp2())
        .sum();
    ((PLACES - 1) as f64 / sum) as u64
}

pub fn one_copy(reports: impl Iterator<Item = (u64, Option<Sketch>)>) -> u64 {
    let mut all = [0; PLACES];
    let mut offered = 0u64;
    for (storage, sketch) in reports {
        offered = offered.saturating_add(storage);
        if let Some(sketch) = sketch
            && archive_bytes(&sketch) <= storage.saturating_mul(MOST_FOR_ITS_OFFER)
        {
            merge(&mut all, &sketch);
        }
    }
    archive_bytes(&all)
        .saturating_mul(ARCHIVE_SHARE)
        .min(offered)
}

#[cfg(test)]
mod tests {
    use super::*;

    const TIB: u64 = 1 << 40;

    fn sketch(segments: &[(String, u64)]) -> Sketch {
        let mut sketch = [0; PLACES];
        for (key, bytes) in segments {
            add_segment(&mut sketch, key, *bytes);
        }
        sketch
    }

    fn segments(trial: usize, count: usize) -> Vec<(String, u64)> {
        (0..count)
            .map(|n| {
                (
                    format!("site-{trial}-{n}.test"),
                    1000 << ((n * 7 + trial) % 18),
                )
            })
            .collect()
    }

    #[test]
    fn a_sketch_reads_the_size_within_a_quarter_nineteen_times_in_twenty() {
        for count in [1, 5, 200] {
            let near = (0..200).filter(|&trial| {
                let segments = segments(trial, count);
                let bytes: u64 = segments.iter().map(|(_, bytes)| bytes).sum();
                let read = archive_bytes(&sketch(&segments));
                (bytes * 3 / 4..=bytes * 5 / 4).contains(&read)
            });
            assert!(near.count() >= 190, "{count}");
        }
        assert_eq!(archive_bytes(&sketch(&[])), 0);
        assert_eq!(archive_bytes(&sketch(&segments(0, 0))), 0);
    }

    #[test]
    fn a_segment_counts_once_however_many_peers_hold_it() {
        let all = segments(0, 40);
        let one = one_copy([(TIB, Some(sketch(&all)))].into_iter());
        let holders = [&all[..30], &all[10..], &all[5..25], &all[..]];
        let many = one_copy(holders.map(|held| (TIB, Some(sketch(held)))).into_iter());
        assert_eq!(many, one);
        let mut grown = all.clone();
        grown[3].1 *= 2;
        let newer = one_copy([(TIB, Some(sketch(&grown)))].into_iter());
        let both = one_copy(
            [&all, &grown]
                .map(|held| (TIB, Some(sketch(held))))
                .into_iter(),
        );
        assert_eq!(both, newer);
    }

    #[test]
    fn an_absurd_sketch_is_left_out_and_the_offers_limit_the_total() {
        let held = segments(0, 40);
        let sane = [(TIB, Some(sketch(&held))), (2 * TIB, None)];
        let expected = one_copy(sane.into_iter());
        assert!((1..TIB).contains(&expected));
        let absurd = (TIB, Some([u8::MAX; PLACES]));
        let with = one_copy(sane.into_iter().chain([absurd]));
        assert_eq!(with, expected);
        let full = sketch(&[("large.test".into(), 3 * TIB)]);
        assert_eq!(one_copy([(4 * TIB, Some(full))].into_iter()), 4 * TIB);
        assert_eq!(one_copy([].into_iter()), 0);
    }
}
