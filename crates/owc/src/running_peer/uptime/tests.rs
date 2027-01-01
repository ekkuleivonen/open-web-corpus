use std::fs;

use iroh::{
    Endpoint, RelayMode, endpoint::presets, test_utils::run_relay_server, tls::CaTlsConfig,
};
use rand::{RngExt, SeedableRng, rngs::StdRng};
use tempfile::TempDir;

use super::*;
use crate::network::Network;

const HOUR: u64 = 3600;
const WEEK: u64 = 7 * DAY;
const MONTH: u64 = 30 * DAY;
const UPDATE: u64 = LONGEST_UPDATE as u64;
const JOINED: u64 = 1_800_000_000;

struct Computer {
    dir: TempDir,
    now: Duration,
    ahead: i64,
    clock: Clock,
    uptime: Uptime,
}

impl Computer {
    fn new() -> Self {
        let mut computer = Self::unchecked();
        computer.check_clock();
        computer
    }

    fn unchecked() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let now = Duration::from_secs(JOINED);
        let clock = Clock::at(now, now);
        let uptime = Uptime::open(dir.path(), &clock, None);
        Self {
            dir,
            now,
            ahead: 0,
            clock,
            uptime,
        }
    }

    fn wall(&self) -> Duration {
        Duration::from_secs(self.now.as_secs().checked_add_signed(self.ahead).unwrap())
    }

    fn check_clock(&mut self) {
        self.clock.read(self.wall(), self.now);
        self.clock.checked(self.ahead);
    }

    fn sample(&mut self, online: bool) {
        self.clock.read(self.wall(), self.now);
        self.uptime.sample(&self.clock, online);
    }

    fn pass(&mut self, seconds: u64) {
        self.now += Duration::from_secs(seconds);
    }

    fn run(&mut self, seconds: u64, online: bool) {
        let minutes = seconds / 60;
        let every = u64::from(SAMPLES_PER_SAVE);
        for minute in 1..=minutes {
            self.pass(60);
            self.sample(online);
            if minute % every == 0 && minutes - minute < every {
                self.uptime.save();
            }
        }
    }

    fn start(&mut self) {
        self.clock = Clock::at(self.wall(), self.now);
        self.uptime = Uptime::open(self.dir.path(), &self.clock, None);
    }

    fn crash(&mut self, off: u64) {
        self.pass(off);
        self.start();
    }

    fn restart(&mut self, off: u64) {
        self.sample(true);
        self.uptime.save();
        self.crash(off);
    }

    fn restart_for_update(&mut self, off: u64) {
        self.restart(off);
        self.save_as_older_version();
        self.start();
    }

    fn save_as_older_version(&self) {
        let path = self.dir.path().join(FILE);
        let mut record = Record::parse(&fs::read(&path).unwrap()).unwrap();
        record.version = "0.0.1".into();
        record.save(&path).unwrap();
    }

    fn week(&self) -> (u64, u64) {
        let TimeOn {
            on_seconds,
            off_seconds,
        } = self.uptime.info().unwrap().last_7_days;
        (on_seconds, off_seconds)
    }

    fn since(&self) -> u64 {
        self.uptime.info().unwrap().since_seconds
    }
}

#[test]
fn hours_add_up_across_a_restart() {
    let mut computer = Computer::new();
    computer.run(2 * HOUR, true);
    assert_eq!(computer.week(), (2 * HOUR, 0));
    computer.restart(3 * HOUR + 1234);
    computer.check_clock();
    computer.run(HOUR, true);
    assert_eq!(computer.week(), (3 * HOUR, 3 * HOUR + 1234));
    assert_eq!(computer.since(), JOINED);
}

#[test]
fn a_crash_loses_only_the_minutes_since_the_last_save() {
    let mut computer = Computer::new();
    computer.run(10 * HOUR + 4 * 60, true);
    computer.crash(600);
    computer.check_clock();
    computer.run(60, true);
    assert_eq!(computer.week(), (10 * HOUR + 60, 14 * 60));
    assert_eq!(computer.since(), JOINED);
}

#[test]
fn sleep_and_lost_internet_count_as_off() {
    let mut computer = Computer::new();
    computer.run(HOUR, true);
    computer.pass(8 * HOUR);
    computer.run(HOUR, true);
    assert_eq!(computer.week(), (2 * HOUR - 60, 8 * HOUR + 60));
    computer.run(5 * HOUR, false);
    assert_eq!(computer.week(), (2 * HOUR - 60, 13 * HOUR + 60));
    computer.run(HOUR, true);
    assert_eq!(computer.week(), (3 * HOUR - 60, 13 * HOUR + 60));
}

#[test]
fn a_clock_a_day_out_adds_and_removes_nothing() {
    for jump in [-(DAY as i64), DAY as i64] {
        let mut computer = Computer::new();
        computer.run(2 * HOUR, true);
        computer.ahead = jump;
        computer.run(HOUR, true);
        assert_eq!(computer.week(), (3 * HOUR, 0));
        computer.check_clock();
        computer.run(HOUR, true);
        assert_eq!(computer.week(), (4 * HOUR, 0), "locked for a wrong clock");
        computer.restart(6 * HOUR);
        computer.run(HOUR, true);
        assert_eq!(computer.uptime.info(), None, "the time is not checked yet");
        computer.check_clock();
        computer.run(60, true);
        assert_eq!(computer.week(), (5 * HOUR + 60, 6 * HOUR));
        computer.ahead = 0;
        computer.run(HOUR, true);
        computer.restart(HOUR);
        computer.check_clock();
        computer.run(HOUR, true);
        assert_eq!(computer.week(), (7 * HOUR + 60, 7 * HOUR));
        assert_eq!(computer.since(), JOINED);
    }
}

#[test]
fn time_without_a_checked_clock_waits_across_restarts() {
    let mut computer = Computer::new();
    computer.run(2 * HOUR, true);
    computer.restart(HOUR);
    computer.run(3 * HOUR, true);
    assert_eq!(computer.uptime.info(), None);
    computer.restart(HOUR);
    computer.run(HOUR, true);
    computer.check_clock();
    computer.run(60, true);
    assert_eq!(computer.week(), (6 * HOUR + 60, 2 * HOUR));
}

#[test]
fn only_a_short_restart_for_an_update_counts_as_on() {
    for (update, off, on) in [(true, 90, 90), (true, 180, 0), (false, 90, 0)] {
        let mut computer = Computer::new();
        computer.run(HOUR, true);
        if update {
            computer.restart_for_update(off);
        } else {
            computer.restart(off);
        }
        computer.check_clock();
        computer.run(60, true);
        assert_eq!(computer.week(), (HOUR + 60 + on, off - on));
    }
}

#[test]
fn the_record_forgets_what_is_older_than_thirty_days() {
    let mut computer = Computer::new();
    computer.run(5 * DAY, false);
    computer.run(28 * DAY, true);
    let info = computer.uptime.info().unwrap();
    assert_eq!(info.last_7_days.share(), 1.0);
    assert_eq!(info.last_30_days.on_seconds, 28 * DAY);
    assert_eq!(info.last_30_days.off_seconds, 2 * DAY);
    computer.run(3 * DAY, true);
    assert_eq!(computer.uptime.info().unwrap().last_30_days.share(), 1.0);
    computer.restart(40 * DAY);
    computer.check_clock();
    computer.run(60, true);
    let info = computer.uptime.info().unwrap();
    assert_eq!(info.last_30_days.on_seconds, 60);
    assert_eq!(info.since_seconds, JOINED);
    let size = fs::metadata(computer.dir.path().join(FILE)).unwrap().len();
    assert!(size < 8 << 10, "{size}");
}

#[test]
fn a_window_covers_all_its_seconds_and_no_more() {
    for window in [WEEK, MONTH] {
        let mut computer = Computer::new();
        computer.run(HOUR, false);
        computer.run(window - HOUR + 60, true);
        let info = computer.uptime.info().unwrap();
        let time = if window == WEEK {
            info.last_7_days
        } else {
            info.last_30_days
        };
        assert_eq!((time.on_seconds, time.off_seconds), (window - 3540, 3540));
    }
}

#[test]
fn time_off_before_the_first_checked_clock_counts() {
    for ahead in [0, 5 * HOUR as i64] {
        let mut computer = Computer::unchecked();
        computer.ahead = ahead;
        computer.start();
        computer.run(HOUR, true);
        computer.restart(DAY);
        computer.check_clock();
        computer.run(60, true);
        assert_eq!(computer.week(), (HOUR + 60, DAY));
        assert_eq!(computer.since(), JOINED);
    }
}

#[test]
fn correcting_a_slow_clock_during_an_update_adds_no_time_off() {
    for (before, after) in [(-240, 0), (0, 240), (240, -240)] {
        let mut computer = Computer::new();
        computer.ahead = before;
        computer.check_clock();
        computer.run(HOUR, true);
        computer.ahead = after;
        computer.crash(60);
        computer.save_as_older_version();
        computer.start();
        computer.check_clock();
        computer.run(HOUR, true);
        assert_eq!(computer.week(), (2 * HOUR + 60, 0));
    }
}

#[test]
fn an_update_is_remembered_until_the_clock_is_checked() {
    for update_first in [true, false] {
        let mut computer = Computer::new();
        computer.run(HOUR, true);
        if update_first {
            computer.restart_for_update(90);
            computer.run(HOUR, true);
            computer.restart(HOUR);
        } else {
            computer.restart(HOUR);
            computer.run(HOUR, true);
            computer.restart_for_update(90);
        }
        computer.check_clock();
        computer.run(60, true);
        assert_eq!(computer.week(), (2 * HOUR + 150, HOUR));
    }
}

#[test]
fn a_clock_corrected_in_a_long_gap_leaves_the_update_as_it_was() {
    let mut computer = Computer::new();
    computer.run(HOUR, true);
    computer.ahead = -240;
    computer.crash(HOUR);
    computer.run(HOUR, true);
    computer.restart_for_update(60);
    computer.check_clock();
    computer.run(60, true);
    assert_eq!(computer.week(), (2 * HOUR + 120, HOUR));
}

#[test]
fn time_on_stays_in_its_day_while_the_clock_is_unchecked() {
    let mut computer = Computer::new();
    computer.run(HOUR, true);
    computer.restart(HOUR);
    computer.run(DAY, true);
    computer.restart(2 * DAY);
    computer.run(DAY, true);
    computer.check_clock();
    computer.run(60, true);
    let on = |days: u64| computer.uptime.last(days * DAY, 0).on_seconds;
    assert_eq!([1, 2, 3, 4].map(on), [DAY, DAY + 60, DAY + 60, 2 * DAY]);
    assert_eq!(computer.uptime.days_below(50), Some(2));
}

#[cfg(unix)]
#[test]
fn a_record_that_cannot_be_read_is_never_replaced() {
    use std::os::unix::fs::PermissionsExt;
    let mut computer = Computer::new();
    computer.run(2 * HOUR, true);
    let path = computer.dir.path().join(FILE);
    let kept = fs::read(&path).unwrap();
    let allow = |mode| fs::set_permissions(&path, fs::Permissions::from_mode(mode)).unwrap();
    allow(0);
    computer.start();
    computer.check_clock();
    computer.run(HOUR, true);
    assert!(computer.uptime.info().is_none());
    assert!(computer.uptime.problem().unwrap().contains("uptime.json"));
    allow(0o600);
    assert_eq!(fs::read(&path).unwrap(), kept);
    computer.start();
    computer.check_clock();
    computer.run(60, true);
    assert_eq!(computer.week(), (2 * HOUR + 60, HOUR));
}

#[test]
fn a_damaged_record_is_set_aside_and_starts_again() {
    let cut = |bytes: Vec<u8>| bytes[..bytes.len() / 2].to_vec();
    let digit = |old: &'static str, new: &'static str| {
        move |bytes: Vec<u8>| {
            let text = String::from_utf8(bytes).unwrap();
            assert_eq!(text.matches(old).count(), 1, "{text}");
            text.replace(old, new).into_bytes()
        }
    };
    for damage in [
        &cut as &dyn Fn(Vec<u8>) -> Vec<u8>,
        &digit("[7200]", "[7800]"),
        &digit("[7200]", "[18446744073709550000]"),
        &digit("\"until\":18000", "\"until\":18100"),
    ] {
        let mut computer = Computer::new();
        computer.run(2 * HOUR, true);
        let path = computer.dir.path().join(FILE);
        let damaged = damage(fs::read(&path).unwrap());
        fs::write(&path, &damaged).unwrap();
        computer.crash(HOUR);
        computer.check_clock();
        computer.run(HOUR, true);
        assert_eq!(computer.week(), (HOUR, 0));
        assert_eq!(computer.since(), JOINED + 3 * HOUR);
        let (kept, _) = disk::damaged_lists(computer.dir.path())
            .unwrap()
            .next()
            .unwrap();
        assert_eq!(fs::read(kept).unwrap(), damaged);
    }
}

#[test]
fn internet_that_comes_and_goes_all_month_keeps_the_file_readable() {
    let mut computer = Computer::new();
    for minute in 0..MONTH / 60 + 100 {
        computer.pass(60);
        computer.sample(minute % 2 == 0);
    }
    computer.uptime.save();
    let size = fs::metadata(computer.dir.path().join(FILE)).unwrap().len();
    assert!(size < 160 << 10, "{size}");
    let before = computer.uptime.info();
    computer.start();
    computer.check_clock();
    computer.sample(true);
    assert_eq!(computer.uptime.info(), before);
    assert_eq!(before.unwrap().last_30_days.share(), 0.5);
}

#[test]
fn stretches_of_a_few_seconds_are_joined_without_losing_time() {
    let mut computer = Computer::new();
    computer.run(HOUR, true);
    for _ in 0..HOUR / 10 {
        computer.pass(5);
        computer.sample(true);
        computer.pass(5);
        computer.sample(false);
    }
    assert_eq!(computer.week(), (HOUR + HOUR / 2, HOUR / 2));
    let stretches = computer.uptime.record.stretches.len();
    assert!(stretches < 125, "{stretches}");
}

#[test]
fn a_clock_corrected_while_running_adds_no_time_off() {
    let mut computer = Computer::unchecked();
    computer.ahead = -(DAY as i64);
    computer.start();
    computer.run(20 * 60, true);
    computer.restart(600);
    computer.run(60, true);
    computer.ahead = 0;
    computer.run(60, true);
    computer.check_clock();
    computer.run(60, true);
    assert_eq!(computer.week(), (23 * 60, 600));
    assert_eq!(computer.since(), JOINED);
}

#[test]
fn an_old_figure_is_not_shown_while_a_gap_waits() {
    let mut computer = Computer::new();
    computer.run(2 * DAY, true);
    assert_eq!(computer.uptime.days_below(50), Some(0));
    computer.restart(WEEK);
    computer.run(3 * HOUR, true);
    assert_eq!(computer.uptime.info(), None);
    assert_eq!(computer.uptime.days_below(50), None);
    computer.check_clock();
    computer.run(60, true);
    assert_eq!(computer.week(), (3 * HOUR + 60, WEEK - 3 * HOUR - 60));
}

#[test]
fn many_starts_without_a_checked_clock_stay_readable() {
    let mut computer = Computer::new();
    for minute in 0..MONTH / 60 {
        computer.pass(60);
        computer.sample(minute % 2 == 0);
    }
    computer.restart(HOUR);
    for _ in 0..13_000 {
        computer.pass(60);
        computer.sample(true);
        computer.pass(HOUR);
        computer.uptime.record.waiting.push(Run {
            gap: HOUR as i64,
            ..Run::default()
        });
        computer.uptime.record.join_oldest();
        computer.uptime.sampled = computer.now;
    }
    computer.uptime.save();
    computer.start();
    assert_eq!(computer.uptime.problem(), None);
    computer.check_clock();
    computer.run(60, true);
    assert_eq!(computer.since(), JOINED);
    let month = computer.uptime.info().unwrap().last_30_days;
    assert!(month.on_seconds.abs_diff(MONTH * 60 / (HOUR + 60)) <= 120);
}

#[test]
fn internet_that_comes_and_goes_without_a_checked_clock_stays_readable() {
    let mut computer = Computer::unchecked();
    for minute in 0..200 * DAY / 60 {
        computer.pass(60);
        computer.sample(minute % 2 == 0);
    }
    let entries = computer.uptime.record.waiting[0].stretches.len();
    assert!(entries < MOST_WAITING, "{entries}");
    computer.restart(HOUR);
    computer.check_clock();
    computer.run(60, true);
    assert_eq!(computer.since(), JOINED);
}

#[test]
fn the_record_begins_on_joining_and_not_in_solo_mode() {
    let now = || SystemTime::UNIX_EPOCH.elapsed().unwrap();
    let network = || Network::new(None).unwrap();
    let joined = tempfile::tempdir().unwrap();
    let solo = tempfile::tempdir().unwrap();
    let before = now().as_secs();
    network().initialise(joined.path()).unwrap();
    let mut saved = network().initialise_solo(solo.path()).unwrap();
    assert!(!solo.path().join(FILE).exists());
    saved.promote(solo.path(), None).unwrap();
    let after = now().as_secs();
    for dir in [&joined, &solo] {
        let start = now() + Duration::from_secs(HOUR);
        let mut clock = Clock::at(start, start);
        let mut uptime = Uptime::open(dir.path(), &clock, None);
        clock.checked(0);
        uptime.sample(&clock, true);
        let info = uptime.info().unwrap();
        assert!((before..=after).contains(&info.since_seconds));
        assert!((HOUR..HOUR + 60).contains(&info.last_7_days.off_seconds));
    }
}

struct Lost {
    from: u64,
    to: u64,
    seconds: u64,
}

struct History {
    computer: Computer,
    random: StdRng,
    truth: Vec<(u64, u64, bool)>,
    lost: Vec<Lost>,
    saved: Record,
    saved_at: u64,
    online: bool,
    unsampled: u64,
    samples: u32,
    clock_changed: bool,
    check_first: bool,
}

impl History {
    fn new(seed: u64) -> Self {
        let mut random = StdRng::seed_from_u64(seed);
        let mut computer = Computer::unchecked();
        computer.ahead = random.random_range(-1..=1) * random.random_range(0..2 * DAY as i64);
        computer.start();
        Self {
            saved: computer.uptime.record.clone(),
            saved_at: JOINED,
            computer,
            random,
            truth: vec![],
            lost: vec![],
            online: true,
            unsampled: 0,
            samples: 0,
            clock_changed: false,
            check_first: false,
        }
    }

    fn now(&self) -> u64 {
        self.computer.now.as_secs()
    }

    fn pass(&mut self, seconds: u64, on: bool) {
        let from = self.now();
        self.computer.pass(seconds);
        self.truth.push((from, from + seconds, on));
    }

    fn sample(&mut self) {
        self.computer.sample(self.online);
        self.unsampled = 0;
    }

    fn save(&mut self) {
        self.saved = self.computer.uptime.record.clone();
        self.saved_at = self.now();
        self.clock_changed = false;
    }

    fn run(&mut self, mut seconds: u64) {
        while seconds > 0 {
            let part = seconds.min(60 - self.unsampled);
            self.pass(part, self.online);
            self.unsampled += part;
            seconds -= part;
            if self.unsampled == 60 {
                self.sample();
                self.samples += 1;
                if self.samples.is_multiple_of(SAMPLES_PER_SAVE) {
                    self.save();
                }
            }
        }
    }

    fn change_clock(&mut self) {
        let far = [240, 2 * HOUR as i64, 3 * DAY as i64][self.random.random_range(0..3)];
        self.computer.ahead = self.random.random_range(-far..=far);
        self.clock_changed = true;
    }

    fn time_is_saved(&self) -> bool {
        self.saved.since.is_some() && self.saved.waiting.is_empty()
    }

    fn stop(&mut self) {
        if self.check_first {
            self.computer.check_clock();
            self.sample();
            self.save();
        }
        let crash = self.random.random_ratio(1, 3) && (!self.clock_changed || self.time_is_saved());
        if !crash {
            self.sample();
            self.save();
        }
        let update = self.random.random_ratio(1, 3);
        let longest = [150, 2 * HOUR, 3 * DAY][self.random.random_range(0..3)];
        let gap = self.random.random_range(1..=longest);
        let on = update && gap <= UPDATE;
        let lost = self.now() - self.saved_at;
        self.pass(gap, on);
        if crash {
            self.lost.push(Lost {
                from: self.saved_at,
                to: self.now(),
                seconds: lost + if on { gap } else { 0 },
            });
        }
        if update {
            self.saved.version = "0.0.1".into();
        }
        if self.time_is_saved() && self.random.random_ratio(1, 4) {
            self.change_clock();
        }
        self.check_first = self.clock_changed;
        let path = self.computer.dir.path().join(FILE);
        let file = (self.saved.hash().unwrap(), &self.saved);
        fs::write(path, serde_json::to_vec(&file).unwrap()).unwrap();
        self.computer.start();
        self.save();
        self.online = true;
        self.unsampled = 0;
        self.samples = 0;
        let seconds = self.random.random_range(60..HOUR);
        self.run(seconds);
    }

    fn event(&mut self) {
        match self.random.random_range(0..12) {
            0..5 => {
                let longest = [90, 3 * HOUR, 2 * DAY][self.random.random_range(0..3)];
                let seconds = self.random.random_range(60..=longest);
                self.run(seconds);
            }
            5 => {
                self.sample();
                self.online = !self.online;
                self.run(60);
            }
            6 => {
                self.sample();
                let seconds = self.random.random_range(LONGEST_SAMPLE + 1..12 * HOUR);
                self.pass(seconds, false);
                self.sample();
            }
            7 => self.change_clock(),
            8..10 => self.computer.check_clock(),
            _ => self.stop(),
        }
    }

    fn within(&self, longest: u64, latest: u64) -> (u64, u64, u64) {
        let (from, to) = (self.now() - longest, self.now() - latest);
        let mut time = [0, 0];
        for &(start, end, on) in &self.truth {
            time[usize::from(on)] += end.min(to).saturating_sub(start.max(from));
        }
        let lost = self.lost.iter().filter(|l| l.from < to && l.to > from);
        (time[1], time[0], lost.map(|l| l.seconds).sum())
    }

    fn compare(&mut self) {
        if self.computer.clock.true_time().is_none() {
            assert_eq!(self.computer.uptime.info(), None);
            assert_eq!(self.computer.uptime.days_below(50), None);
            return;
        }
        self.sample();
        let info = self.computer.uptime.info().unwrap();
        assert_eq!(info.since_seconds, JOINED);
        let history = self.now() - JOINED;
        for (window, got) in [(WEEK, info.last_7_days), (MONTH, info.last_30_days)] {
            let (on, off, lost) = self.within(window.min(history), 0);
            assert_eq!(got.on_seconds + got.off_seconds, on + off);
            assert!(got.on_seconds.abs_diff(on) <= lost, "{got:?} {on} {lost}");
        }
        for percent in [20, 50, 90] {
            let (mut surely, mut perhaps) = (0, 0);
            for day in 0..(history / DAY).min(30) {
                let (on, _, lost) = self.within((day + 1) * DAY, day * DAY);
                surely += u32::from((on + lost) * 100 < percent * DAY);
                perhaps += u32::from(on.saturating_sub(lost) * 100 < percent * DAY);
            }
            let days = self.computer.uptime.days_below(percent).unwrap();
            assert!(
                (surely..=perhaps).contains(&days),
                "below {percent}%: {days}, not {surely} to {perhaps}"
            );
        }
    }
}

#[test]
fn every_figure_matches_the_truth_in_random_histories() {
    for seed in 0..12 {
        println!("seed {seed}");
        let mut history = History::new(seed);
        while history.now() < JOINED + 40 * DAY {
            history.event();
            history.compare();
        }
    }
}

impl Computer {
    fn day(&mut self, hours: u64) -> u8 {
        self.run(hours * HOUR, true);
        self.run((24 - hours) * HOUR, false);
        self.uptime.step(None).unwrap()
    }

    fn days(&mut self, count: usize, hours: u64) -> Vec<u8> {
        (0..count).map(|_| self.day(hours)).collect()
    }
}

#[test]
fn a_newcomer_starts_at_step_1_and_earns_more_by_the_hours_it_is_on() {
    let mut computer = Computer::new();
    assert_eq!(computer.uptime.step(None).unwrap(), 1);
    assert_eq!(computer.days(8, 24), [1, 1, 1, 2, 2, 2, 3, 3]);
    let mut laptop = Computer::new();
    assert_eq!(laptop.days(8, 8), [1; 8]);
    let mut desktop = Computer::new();
    assert_eq!(desktop.days(8, 16), [1, 1, 1, 1, 1, 2, 2, 2]);
    let mut seldom = Computer::new();
    assert_eq!(seldom.days(6, 3), [1, 1, 1, 1, 0, 0]);
}

#[test]
fn a_step_falls_only_after_five_poor_days_and_is_earned_back_over_a_month() {
    let mut server = Computer::new();
    server.days(30, 24);
    assert_eq!(server.days(3, 0), [3; 3]);
    assert_eq!(server.days(4, 24), [3; 4]);
    assert_eq!(server.days(2, 0), [3, 2]);
    assert_eq!(server.days(7, 24)[6], 2);
    let later = server.days(30, 24);
    assert_eq!(later[20..22], [2, 3]);
}

#[test]
fn a_step_is_saved_and_time_off_counts_when_the_peer_returns() {
    let mut computer = Computer::new();
    computer.days(8, 24);
    computer.restart(60);
    assert_eq!(computer.uptime.step(None).unwrap(), 3);
    computer.restart(10 * DAY);
    assert_eq!(computer.uptime.step(None).unwrap(), 3);
    computer.check_clock();
    computer.run(60, true);
    assert_eq!(computer.uptime.step(None).unwrap(), 0);
}

#[test]
fn fewer_than_24_known_hours_in_a_week_leave_the_connection_unknown() {
    let on = |computer: &mut Computer, hours: u64| {
        for _ in 0..hours * 60 {
            computer.run(60, true);
            computer.uptime.note_connection(Connection::Direct);
        }
    };
    let mut seldom = Computer::new();
    for _ in 0..14 {
        on(&mut seldom, 3);
        seldom.run(21 * HOUR, false);
        assert_eq!(seldom.uptime.connection(), None);
    }
    let mut lonely = Computer::new();
    on(&mut lonely, 7 * 24);
    assert_eq!(lonely.uptime.connection(), Some(Connection::Direct));
    lonely.run(7 * DAY, true);
    assert_eq!(lonely.uptime.connection(), None);
    let mut away = Computer::new();
    on(&mut away, 7 * 24);
    away.restart(8 * DAY);
    away.check_clock();
    away.run(60, true);
    assert_eq!(away.uptime.connection(), None);
}

#[test]
fn the_steady_connection_comes_from_the_hours_on_and_survives_a_restart() {
    let mut computer = Computer::new();
    let hours = |computer: &mut Computer, count: u64, connection| {
        for _ in 0..count * 60 {
            computer.run(60, true);
            computer.uptime.note_connection(connection);
        }
    };
    hours(&mut computer, 22, Connection::Relayed);
    computer.run(3 * HOUR, true);
    assert_eq!(computer.uptime.connection(), None);
    hours(&mut computer, 24, Connection::Relayed);
    assert_eq!(computer.uptime.connection(), Some(Connection::Relayed));
    computer.restart(HOUR);
    assert_eq!(computer.uptime.connection(), Some(Connection::Relayed));
    hours(&mut computer, 30, Connection::Direct);
    assert_eq!(
        computer.uptime.connection(),
        Some(Connection::Relayed),
        "the clock is not checked"
    );
    computer.check_clock();
    hours(&mut computer, 23, Connection::Direct);
    assert_eq!(computer.uptime.connection(), Some(Connection::Relayed));
    hours(&mut computer, 7 * 24, Connection::Direct);
    assert_eq!(computer.uptime.connection(), Some(Connection::Direct));
}

#[test]
fn a_step_is_left_out_after_a_day_without_a_checked_clock() {
    let mut computer = Computer::new();
    computer.days(8, 24);
    computer.restart(2 * DAY);
    assert_eq!(computer.uptime.step(Some(3)), Some(3));
    computer.run(DAY - HOUR, true);
    assert_eq!(computer.uptime.step(Some(3)), Some(3));
    computer.restart(HOUR);
    computer.run(2 * HOUR, true);
    assert_eq!(computer.uptime.step(Some(3)), None);
    computer.restart(HOUR);
    assert_eq!(computer.uptime.step(Some(3)), None);
    computer.check_clock();
    computer.run(60, true);
    assert_eq!(computer.uptime.step(None), Some(3));
}

#[cfg(unix)]
#[test]
fn a_step_is_left_out_a_day_after_the_record_was_last_readable() {
    use std::os::unix::fs::PermissionsExt;
    let mut computer = Computer::new();
    computer.days(8, 24);
    computer.uptime.save();
    let path = computer.dir.path().join(FILE);
    let file = fs::File::open(&path).unwrap();
    file.set_modified(std::time::UNIX_EPOCH + computer.now)
        .unwrap();
    fs::set_permissions(&path, fs::Permissions::from_mode(0o000)).unwrap();
    computer.crash(HOUR);
    computer.check_clock();
    computer.run(20 * HOUR, true);
    assert_eq!(computer.uptime.step(Some(3)), Some(3));
    assert_eq!(computer.uptime.step(None), None);
    computer.run(4 * HOUR, true);
    assert_eq!(computer.uptime.step(Some(3)), None);
    computer.crash(60);
    assert_eq!(computer.uptime.step(Some(3)), None);
}

#[test]
fn a_returning_peer_learns_once_that_its_step_fell() {
    let mut computer = Computer::new();
    computer.days(8, 24);
    computer.restart(10 * DAY);
    assert!(!computer.uptime.fell_below(Some(3)));
    computer.check_clock();
    computer.run(60, true);
    assert!(computer.uptime.fell_below(Some(3)));
    assert!(!computer.uptime.fell_below(Some(3)));
    computer.days(30, 24);
    computer.restart(HOUR);
    computer.check_clock();
    computer.run(60, true);
    assert!(!computer.uptime.fell_below(Some(1)));
    computer.days(5, 0);
    assert!(!computer.uptime.fell_below(Some(3)));
}

#[test]
fn a_test_can_set_the_days_but_not_the_step() {
    let dir = tempfile::tempdir().unwrap();
    let now = Duration::from_secs(JOINED);
    let mut clock = Clock::at(now, now);
    clock.checked(0);
    let open = |days| {
        let mut uptime = Uptime::open(dir.path(), &clock, Some(days));
        uptime.sample(&clock, true);
        uptime.save();
        uptime.step(None).unwrap()
    };
    let mut days = [24; 30];
    assert_eq!(open([8; 30]), 1);
    assert_eq!(open(days), 3);
    days[27..].fill(0);
    assert_eq!(open(days), 3);
    days[25..].fill(0);
    assert_eq!(open(days), 1);
}

#[tokio::test]
async fn a_connected_home_relay_is_enough_and_a_lone_direct_peer_is_off() {
    let (map, _, relay) = run_relay_server().await.unwrap();
    let open = |builder| async {
        let dir = tempfile::tempdir().unwrap();
        let network = Network::new(None).unwrap();
        let peer = Discovery::with_builder(dir.path(), network, builder)
            .await
            .unwrap();
        (dir, peer)
    };
    let (_direct_dir, direct) = open(Endpoint::builder(presets::Minimal)).await;
    let (_dir, peer) = open(
        Endpoint::builder(presets::Minimal)
            .relay_mode(RelayMode::Custom(map))
            .ca_tls_config(CaTlsConfig::insecure_skip_verify()),
    )
    .await;
    let becomes = async |online| {
        while peer.online(&peer.connections().await) != online {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    };
    let limit = Duration::from_secs(20);
    tokio::time::timeout(limit, becomes(true)).await.unwrap();
    assert!(!direct.online(&direct.connections().await));
    relay.shutdown().await.unwrap();
    tokio::time::timeout(limit, becomes(false)).await.unwrap();
}

#[tokio::test]
async fn a_running_peer_saves_its_record_within_five_minutes() {
    let dir = tempfile::tempdir().unwrap();
    let network = Network::new(None).unwrap();
    let peer = Discovery::with_builder(dir.path(), network, Endpoint::builder(presets::Minimal))
        .await
        .unwrap();
    let path = dir.path().join(FILE);
    peer.running_peer.clock.lock().unwrap().checked(0);
    tokio::time::pause();
    let mut running = Box::pin(peer.reporting());
    let minute = SAMPLED_EVERY + Duration::from_secs(1);
    let read = || Record::parse(&fs::read(&path).unwrap()).unwrap();
    assert!(
        tokio::time::timeout(Duration::from_secs(1), &mut running)
            .await
            .is_err()
    );
    assert!(path.exists());
    for _ in 0..5 {
        assert!(read().stretches.is_empty());
        peer.running_peer.clock.lock().unwrap().slept += SAMPLED_EVERY;
        assert!(tokio::time::timeout(minute, &mut running).await.is_err());
    }
    let saved = read();
    let [seconds] = saved.stretches[..] else {
        panic!("{:?}", saved.stretches)
    };
    assert!((-310..=-300).contains(&seconds), "{seconds}");
}
