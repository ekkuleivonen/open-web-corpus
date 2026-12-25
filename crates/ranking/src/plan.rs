use crate::{ARCHIVE_SHARE, HIGHEST_STEP, Job, Offer, Weight};

const COPIES: usize = 3;
const SMALLEST_TOTAL: u64 = 1 << 20;
const TABLE_LIMIT_BITS: u32 = 16;
const TABLE_LIMIT: u128 = 4 << TABLE_LIMIT_BITS;

const FULL_COPY: u8 = 2;
const PART: u8 = 1;
pub(crate) const REST: u8 = 0;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Plan {
    pub copies: usize,
    pub weights: Vec<[Weight; 2]>,
}

impl Plan {
    pub fn new<I>(offers: &[Offer<I>]) -> Self {
        let copies = COPIES;
        let mut weights: Vec<_> = offers
            .iter()
            .map(|offer| [Job::Archive, Job::Index].map(|job| (REST, offer.weight(job))))
            .collect();
        let staying: Vec<_> = (0..offers.len())
            .filter(|&i| offers[i].storage > 0)
            .collect();
        let mut totals: Vec<_> = staying
            .iter()
            .filter_map(|&i| offers[i].total_step)
            .collect();
        totals.sort_unstable();
        let Some(&middle) = totals.get(totals.len().saturating_sub(1) / 2) else {
            return Self { copies, weights };
        };
        let total = total_bytes(middle).max(SMALLEST_TOTAL);
        let archive = total / ARCHIVE_SHARE;
        let one = [archive, total - archive].map(u128::from);
        let kept = copies.min(staying.len()) as u128;
        let at_step = |step| {
            staying
                .iter()
                .copied()
                .filter(move |&i| offers[i].step() == step)
        };
        let disk = |i: usize| u128::from(offers[i].storage);
        let served = |i: usize| u128::from(offers[i].weight(Job::Index));
        let mut fit = vec![0; offers.len()];
        for step in 0..=HIGHEST_STEP {
            let amount = at_step(step).map(disk).sum::<u128>() * 4 / 5;
            let peers = at_step(step).map(|i| (i, served(i), disk(i) * 9 / 10));
            for (i, tables) in share_out(amount, peers.collect()) {
                fit[i] = tables;
            }
        }
        let most = |i: usize, limit: u128| (served(i) * limit) >> TABLE_LIMIT_BITS;
        let tables = |i: usize, limit: u128| fit[i].min(most(i, limit)) * 4 / 5;
        let mut limit = TABLE_LIMIT;
        while staying
            .iter()
            .map(|&i| tables(i, limit).min(one[1]))
            .sum::<u128>()
            < one[1] * kept
            && staying.iter().any(|&i| most(i, limit) < fit[i])
        {
            limit = limit * 11 / 10;
        }
        for job in 0..2 {
            let mut left = one[job] * kept;
            for step in (0..=HIGHEST_STEP).rev() {
                let peers: Vec<_> = at_step(step)
                    .map(|i| {
                        let tables = tables(i, limit);
                        let room = [disk(i) * 4 / 5 - tables, tables][job];
                        (i, room, room.min(one[job]))
                    })
                    .collect();
                let amount = left.min(peers.iter().map(|&(_, _, most)| most).sum());
                left -= amount;
                for (i, share) in share_out(amount, peers) {
                    if share == one[job] {
                        weights[i][job].0 = FULL_COPY;
                    } else if share > 0 {
                        weights[i][job] = (PART, share as u64);
                    }
                }
            }
        }
        Self { copies, weights }
    }
}

fn share_out(mut amount: u128, mut peers: Vec<(usize, u128, u128)>) -> Vec<(usize, u128)> {
    peers.retain(|&(_, weight, _)| weight > 0);
    peers.sort_by(|(_, a, most_a), (_, b, most_b)| (most_a * b).cmp(&(most_b * a)));
    let mut weights: u128 = peers.iter().map(|&(_, weight, _)| weight).sum();
    peers
        .into_iter()
        .map(|(i, weight, most)| {
            let share = amount * weight / weights;
            if share < most {
                return (i, share);
            }
            amount -= most;
            weights -= weight;
            (i, most)
        })
        .collect()
}

fn total_steps() -> impl Iterator<Item = u64> {
    std::iter::successors(Some(1), |&bytes: &u64| {
        let next = (u128::from(bytes) * 11).div_ceil(10);
        (bytes < u64::MAX).then(|| next.min(u64::MAX.into()) as u64)
    })
}

pub fn total_bytes(step: u16) -> u64 {
    total_steps().nth(step.into()).unwrap_or(u64::MAX)
}

pub fn next_total_step(previous: Option<u16>, bytes: u64) -> u16 {
    let steps: Vec<_> = total_steps().collect();
    let edge = |step: usize| steps[step] + (steps[step + 1] - steps[step]).div_ceil(2);
    let margin = |step: usize| (steps[step + 1] - steps[step]) / 4 * u64::from(previous.is_some());
    let last = steps.len() - 1;
    let mut step = usize::from(previous.unwrap_or(0)).min(last);
    while step < last && bytes >= edge(step) + margin(step) {
        step += 1;
    }
    while step > 0 && bytes < edge(step - 1) - margin(step - 1) {
        step -= 1;
    }
    step as u16
}

pub fn one_copy(reports: impl Iterator<Item = (u64, Option<u64>)>) -> u64 {
    let (mut peers, mut stored, mut first) = (0, 0u64, 0u64);
    for (bytes, named_first) in reports {
        peers += 1;
        stored = stored.saturating_add(bytes);
        first = first.saturating_add(named_first.unwrap_or_default());
    }
    let copies = COPIES.min(peers).max(1) as u64;
    first.saturating_mul(ARCHIVE_SHARE).max(stored / copies)
}

#[cfg(test)]
mod tests;
