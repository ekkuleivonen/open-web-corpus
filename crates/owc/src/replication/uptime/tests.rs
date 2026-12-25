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
        let mut saved: serde_json::Value =
            serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        saved["version"] = "0.0.1".into();
        fs::write(path, saved.to_string()).unwrap();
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
        assert_eq!(
            computer.week(),
            (4 * HOUR, 0),
            "the time is not checked yet"
        );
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
    assert_eq!(computer.week(), (2 * HOUR, 0));
    assert_eq!(computer.uptime.info().unwrap().waiting_seconds, 3 * HOUR);
    computer.restart(HOUR);
    computer.run(HOUR, true);
    computer.check_clock();
    computer.run(60, true);
    assert_eq!(computer.week(), (6 * HOUR + 60, 2 * HOUR));
    assert_eq!(computer.uptime.info().unwrap().waiting_seconds, 0);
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
    assert_eq!(computer.uptime.days_below(50), 2);
}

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
    let digit = |bytes: Vec<u8>| {
        let text = String::from_utf8(bytes).unwrap();
        assert!(text.contains("[7200]"), "{text}");
        text.replace("[7200]", "[7800]").into_bytes()
    };
    let huge = |bytes: Vec<u8>| {
        let text = String::from_utf8(bytes).unwrap();
        text.replace("[7200]", "[18446744073709550000]")
            .into_bytes()
    };
    for damage in [&cut as &dyn Fn(Vec<u8>) -> Vec<u8>, &digit, &huge] {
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

struct Error {
    from: u64,
    to: u64,
    seconds: u64,
}

struct History {
    computer: Computer,
    random: StdRng,
    truth: Vec<(u64, u64, bool)>,
    errors: Vec<Error>,
    saved: Record,
    online: bool,
    checked: bool,
    confirmed_time_saved: bool,
    unsampled: u64,
    samples: u32,
    gaps: Vec<u64>,
    clock_changed: bool,
    placed_until: u64,
    saved_gaps: (Vec<u64>, u64),
    saved_at: u64,
}

impl History {
    fn new(seed: u64) -> Self {
        let mut random = StdRng::seed_from_u64(seed);
        let mut computer = Computer::unchecked();
        computer.ahead = random.random_range(-1..=1) * random.random_range(0..2 * DAY as i64);
        computer.start();
        Self {
            saved: computer.uptime.record.clone(),
            computer,
            random,
            truth: vec![],
            errors: vec![],
            online: true,
            checked: false,
            confirmed_time_saved: false,
            unsampled: 0,
            samples: 0,
            gaps: vec![],
            clock_changed: false,
            placed_until: JOINED,
            saved_gaps: (vec![], JOINED),
            saved_at: JOINED,
        }
    }

    fn now(&self) -> u64 {
        self.computer.now.as_secs()
    }

    fn uncertain(&mut self, seconds: u64) {
        let now = self.now();
        self.errors.push(Error {
            from: now.saturating_sub(seconds),
            to: now,
            seconds,
        });
    }

    fn pass(&mut self, seconds: u64, on: bool) {
        let from = self.now();
        self.computer.pass(seconds);
        self.truth.push((from, from + seconds, on));
    }

    fn sample(&mut self) {
        self.computer.sample(self.online);
        self.unsampled = 0;
        if self.checked {
            if self.clock_changed && self.gaps.len() > 1 {
                self.errors.push(Error {
                    from: self.placed_until,
                    to: self.now(),
                    seconds: self.gaps.iter().map(|gap| gap + UPDATE).sum(),
                });
            }
            self.gaps.clear();
            self.placed_until = self.now();
        }
    }

    fn save(&mut self) {
        self.saved = self.computer.uptime.record.clone();
        self.saved_gaps = (self.gaps.clone(), self.placed_until);
        self.saved_at = self.now();
        self.clock_changed &= !self.checked;
        self.confirmed_time_saved = self.saved.since.is_some();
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
        if self.confirmed_time_saved {
            let far = [240, 2 * HOUR as i64, 3 * DAY as i64][self.random.random_range(0..3)];
            self.computer.ahead = self.random.random_range(-far..=far);
            self.clock_changed = true;
        }
    }

    fn stop(&mut self) {
        let crash = self.random.random_ratio(1, 3);
        if crash {
            self.uncertain(6 * 60 + UPDATE);
        } else {
            self.sample();
            self.save();
        }
        let update = self.random.random_ratio(1, 3);
        let longest = [100, 2 * HOUR, 3 * DAY][self.random.random_range(0..3)];
        let gap = self.random.random_range(1..=longest);
        self.pass(gap, update && gap <= UPDATE);
        if update {
            self.saved.version = "0.0.1".into();
        }
        if self.random.random_ratio(1, 4) {
            self.change_clock();
        }
        (self.gaps, self.placed_until) = self.saved_gaps.clone();
        self.gaps.push(self.now() - self.saved_at);
        let path = self.computer.dir.path().join(FILE);
        fs::write(path, serde_json::to_vec(&self.saved).unwrap()).unwrap();
        self.computer.start();
        self.checked = false;
        self.online = true;
        self.unsampled = 0;
        self.samples = 0;
    }

    fn event(&mut self) {
        match self.random.random_range(0..12) {
            0..5 => {
                let longest = [90, 3 * HOUR, 2 * DAY][self.random.random_range(0..3)];
                let seconds = self.random.random_range(1..=longest);
                self.run(seconds);
            }
            5 => {
                self.uncertain(60);
                self.online = !self.online;
            }
            6 => {
                self.uncertain(60);
                let seconds = self.random.random_range(1..12 * HOUR);
                self.pass(seconds, false);
                self.uncertain(seconds.min(LONGEST_SAMPLE));
                self.sample();
            }
            7 => self.change_clock(),
            8..10 => {
                self.computer.check_clock();
                self.checked = true;
            }
            _ => self.stop(),
        }
        self.uncertain(60);
    }

    fn within(&self, longest: u64, latest: u64) -> (u64, u64, u64) {
        let (from, to) = (self.now() - longest, self.now() - latest);
        let mut time = [0, 0];
        for &(start, end, on) in &self.truth {
            time[usize::from(on)] += end.min(to).saturating_sub(start.max(from));
        }
        let error = self
            .errors
            .iter()
            .filter(|error| error.from <= to + 600 && error.to + 600 >= from)
            .map(|error| error.seconds)
            .sum();
        (time[1], time[0], error)
    }

    fn compare(&mut self) {
        if !self.checked {
            return;
        }
        self.sample();
        let info = self.computer.uptime.info().unwrap();
        let history = self.now() - JOINED;
        assert!(info.since_seconds.abs_diff(JOINED) <= 6 * 60);
        let known = info.last_30_days.on_seconds + info.last_30_days.off_seconds;
        assert!(known.abs_diff(history.min(MONTH)) <= 6 * 60);
        for (window, got) in [(WEEK, info.last_7_days), (MONTH, info.last_30_days)] {
            let (on, off, error) = self.within(window.min(history), 0);
            assert!(got.on_seconds.abs_diff(on) <= error, "{got:?} {on} {error}");
            assert!(
                got.off_seconds.abs_diff(off) <= error,
                "{got:?} {off} {error}"
            );
        }
        let edge = (history + 600) % DAY < 1200;
        for percent in [20, 50, 90] {
            let (mut surely, mut perhaps) = (0, 0);
            for day in 0..(history / DAY).min(30) {
                let (on, _, error) = self.within((day + 1) * DAY, day * DAY);
                surely += u32::from((on + error) * 100 < percent * DAY);
                perhaps += u32::from(on.saturating_sub(error) * 100 < percent * DAY);
            }
            let days = self.computer.uptime.days_below(percent);
            let edge = u32::from(edge);
            assert!(
                days + edge >= surely && days <= perhaps + edge,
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
        self.uptime.step().unwrap()
    }

    fn days(&mut self, count: usize, hours: u64) -> Vec<u8> {
        (0..count).map(|_| self.day(hours)).collect()
    }
}

#[test]
fn a_newcomer_starts_at_step_1_and_earns_more_by_the_hours_it_is_on() {
    let mut computer = Computer::new();
    assert_eq!(computer.uptime.step().unwrap(), 1);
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
    assert_eq!(computer.uptime.step().unwrap(), 3);
    computer.restart(10 * DAY);
    assert_eq!(computer.uptime.step().unwrap(), 3);
    computer.check_clock();
    computer.run(60, true);
    assert_eq!(computer.uptime.step().unwrap(), 0);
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
        uptime.step().unwrap()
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
        while peer.online().await != online {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    };
    let limit = Duration::from_secs(20);
    tokio::time::timeout(limit, becomes(true)).await.unwrap();
    assert!(!direct.online().await);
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
    peer.replication.clock.lock().unwrap().checked(0);
    tokio::time::pause();
    let mut running = Box::pin(peer.reporting());
    let minute = SAMPLED_EVERY + Duration::from_secs(1);
    let read = || disk::read::<Record>(&path).unwrap();
    assert!(
        tokio::time::timeout(Duration::from_secs(1), &mut running)
            .await
            .is_err()
    );
    assert!(path.exists());
    for _ in 0..5 {
        assert!(read().stretches.is_empty());
        peer.replication.clock.lock().unwrap().slept += SAMPLED_EVERY;
        assert!(tokio::time::timeout(minute, &mut running).await.is_err());
    }
    let saved = read();
    let [seconds] = saved.stretches[..] else {
        panic!("{:?}", saved.stretches)
    };
    assert!((-310..=-300).contains(&seconds), "{seconds}");
}
