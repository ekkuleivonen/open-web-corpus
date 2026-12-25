use crate::{ARCHIVE_SHARE, HIGHEST_STEP, Job, MOST_HOLDERS, Offer, Weight};

const PART_OF_COPY: usize = 256;
const FEWEST: usize = 3 * PART_OF_COPY;
const MOST: usize = MOST_HOLDERS * PART_OF_COPY;
const HALVINGS_OF_ALL_OFF_IN_THOUSANDTHS: [u128; 4] = [0, 415, 1152, 4322];
const LIKELY_ENOUGH: u128 = 4322;
const SMALLEST_TOTAL: u64 = 1 << 20;
const TABLE_LIMIT_BITS: u32 = 16;
const TABLE_LIMIT: u128 = 8 << TABLE_LIMIT_BITS;
const SLOW_DISK: u128 = 8;

const FULL_COPY: u8 = 2;
const PART: u8 = 1;
pub(crate) const REST: u8 = 0;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Plan {
    pub copies: [usize; 2],
    pub weights: Vec<[Weight; 2]>,
}

pub(crate) fn holders(copies: usize, key: &[u8]) -> usize {
    let one_more = usize::from(blake3::hash(key).as_bytes()[0]) < copies % PART_OF_COPY;
    copies / PART_OF_COPY + usize::from(one_more)
}

impl Plan {
    pub fn new<I>(offers: &[Offer<I>]) -> Self {
        let copies = [FEWEST; 2];
        let rest: Vec<_> = offers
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
            return Self {
                copies,
                weights: rest,
            };
        };
        let total = total_bytes(middle).max(SMALLEST_TOTAL);
        let archive = total / ARCHIVE_SHARE;
        let one = [archive, total - archive].map(u128::from);
        let at_step = |step| {
            staying
                .iter()
                .copied()
                .filter(move |&i| offers[i].step() == step)
        };
        let disk = |i: usize| u128::from(offers[i].storage);
        let link = |i: usize| u128::from(offers[i].link());
        let speed = |i: usize| u128::from(offers[i].table_speed());
        let pull = |i: usize, job, weight: u128| match offers[i].slow_disk && job == 1 {
            true => weight.div_ceil(SLOW_DISK),
            false => weight,
        };
        let mut fit = vec![0; offers.len()];
        for step in 0..=HIGHEST_STEP {
            let amount = at_step(step).map(disk).sum::<u128>() * 4 / 5;
            let peers = at_step(step).map(|i| (i, pull(i, 1, speed(i)), disk(i) * 9 / 10));
            for (i, tables) in share_out(amount, peers.collect()) {
                fit[i] = tables;
            }
        }
        let most = |i: usize, limit: u128| (speed(i) * limit) >> TABLE_LIMIT_BITS;
        let tables = |i: usize, limit: u128| fit[i].min(most(i, limit)) * 4 / 5;
        let whole = u128::from(total);
        let room: u128 = staying
            .iter()
            .map(|&i| (disk(i) * 13 / 20).min(whole))
            .sum();
        let room = (room * PART_OF_COPY as u128 / whole).clamp(FEWEST as u128, MOST as u128);
        let fill = |copies: [usize; 2]| {
            let mut weights = rest.clone();
            let mut wanted = copies;
            let amounts = [0, 1].map(|job| {
                let copies = copies[job].min(staying.len() * PART_OF_COPY);
                one[job] * copies as u128 / PART_OF_COPY as u128
            });
            let mut limit = TABLE_LIMIT;
            while staying
                .iter()
                .map(|&i| tables(i, limit).min(one[1]))
                .sum::<u128>()
                < amounts[1]
                && staying.iter().any(|&i| most(i, limit) < fit[i])
            {
                limit = limit * 11 / 10;
            }
            for job in 0..2 {
                let mut left = amounts[job];
                let mut sure = 0;
                for step in (0..=HIGHEST_STEP).rev() {
                    let peers: Vec<_> = at_step(step)
                        .map(|i| {
                            let tables = tables(i, limit);
                            let room = [disk(i) * 4 / 5 - tables, tables][job];
                            let weight = pull(i, job, room) * link(i);
                            (i, weight, room.min(one[job]))
                        })
                        .collect();
                    let amount = left.min(peers.iter().map(|&(_, _, most)| most).sum());
                    left -= amount;
                    for (i, share) in share_out(amount, peers) {
                        sure += share * HALVINGS_OF_ALL_OFF_IN_THOUSANDTHS[usize::from(step)];
                        if share == one[job] {
                            let weight = [disk(i), pull(i, 1, weights[i][1].1.into())][job];
                            weights[i][job] = (FULL_COPY, weight as u64);
                        } else if share > 0 {
                            weights[i][job] = (PART, share as u64);
                        }
                    }
                }
                let enough = FEWEST as u128 * LIKELY_ENOUGH * one[job] / sure.max(1);
                wanted[job] = enough.clamp(FEWEST as u128, room) as usize;
            }
            (weights, wanted)
        };
        let (mut weights, wanted) = fill(copies);
        if wanted != copies {
            weights = fill(wanted).0;
        }
        Self {
            copies: wanted,
            weights,
        }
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

#[cfg(test)]
mod tests;
