use std::fs;

use iroh::{
    Endpoint, RelayMode, endpoint::presets, test_utils::run_relay_server, tls::CaTlsConfig,
};
use tempfile::TempDir;

use super::*;
use crate::network::Network;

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
        let dir = tempfile::tempdir().unwrap();
        let now = Duration::from_secs(JOINED);
        let clock = Clock::at(now, now);
        let uptime = Uptime::open(dir.path(), &clock, None);
        let mut computer = Self {
            dir,
            now,
            ahead: 0,
            clock,
            uptime,
        };
        computer.check_clock();
        computer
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
    for (older, off, on) in [(true, 90, 90), (true, 180, 0), (false, 90, 0)] {
        let mut computer = Computer::new();
        computer.run(HOUR, true);
        computer.restart(off);
        if older {
            computer.save_as_older_version();
            computer.start();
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
fn a_damaged_record_is_set_aside_and_starts_again() {
    let cut = |bytes: Vec<u8>| bytes[..bytes.len() / 2].to_vec();
    let empty = r#"{"seconds":0,"on":[]}"#;
    let endless = format!(
        r#"{{"seconds":18446744073709550000,"on":{:?}}}"#,
        vec![0; KEPT_HOURS]
    );
    let short = r#"{"seconds":9,"on":[]}"#;
    let wrong = |hours: &str, waiting: &str| {
        let text = format!(r#"{{"version":"1","until":9,"hours":{hours},"waiting":{waiting}}}"#);
        move |_: Vec<u8>| text.clone().into_bytes()
    };
    for damage in [
        &cut as &dyn Fn(Vec<u8>) -> Vec<u8>,
        &wrong(short, empty),
        &wrong(empty, &endless),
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

impl Computer {
    fn day(&mut self, hours: u64) -> u8 {
        self.run(hours * HOUR, true);
        self.run((24 - hours) * HOUR, false);
        self.uptime.step()
    }

    fn days(&mut self, count: usize, hours: u64) -> Vec<u8> {
        (0..count).map(|_| self.day(hours)).collect()
    }
}

#[test]
fn a_newcomer_starts_at_step_1_and_earns_more_by_the_hours_it_is_on() {
    let mut computer = Computer::new();
    assert_eq!(computer.uptime.step(), 1);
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
    assert_eq!(computer.uptime.step(), 3);
    computer.restart(10 * DAY);
    assert_eq!(computer.uptime.step(), 3);
    computer.check_clock();
    computer.run(60, true);
    assert_eq!(computer.uptime.step(), 0);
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
        uptime.step()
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
    let saved = || dir.path().join(FILE).exists();
    tokio::time::pause();
    let mut running = Box::pin(peer.reporting());
    for (seconds, expected) in [(290, false), (15, true)] {
        let time = Duration::from_secs(seconds);
        assert!(tokio::time::timeout(time, &mut running).await.is_err());
        assert_eq!(saved(), expected);
    }
}
