const SLOW_FROM: u64 = 3000;
const FAST_UNDER: u64 = 1500;
const AGREEING_DAYS: u8 = 3;

pub fn next_disk_level(
    (slow, disagreed): (Option<bool>, u8),
    read_microseconds: u64,
) -> (Option<bool>, u8) {
    let border = match slow {
        Some(true) => FAST_UNDER,
        _ => SLOW_FROM,
    };
    let now = Some(read_microseconds >= border);
    if slow.is_some() && slow != now && disagreed + 1 < AGREEING_DAYS {
        (slow, disagreed + 1)
    } else {
        (now, 0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn after(first: u64, days: &[u64]) -> Option<bool> {
        let start = next_disk_level((None, 0), first);
        days.iter()
            .fold(start, |level, &read| next_disk_level(level, read))
            .0
    }

    #[test]
    fn three_days_past_the_far_border_change_the_level_and_two_do_not() {
        assert_eq!(after(2999, &[]), Some(false));
        assert_eq!(after(3000, &[]), Some(true));
        for (first, there, back) in [(200, 3000, 2999), (9000, 1499, 1500)] {
            let before = after(first, &[]);
            assert_eq!(after(first, &[there, there, back, there, there]), before);
            assert_ne!(after(first, &[there, there, there]), before);
        }
    }

    #[test]
    fn readings_around_the_middle_leave_every_level_alone() {
        for first in [200, 9000] {
            let mut level = next_disk_level((None, 0), first);
            for read in [2010, 2010, 2010, 2010, 1990, 1990, 1990].repeat(9) {
                level = next_disk_level(level, read);
                assert_eq!(level, next_disk_level((None, 0), first));
            }
        }
    }
}
