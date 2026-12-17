use super::*;
use futures::{StreamExt, stream};
use owc_fetcher::rate::FrontierPace;
use tokio::time::{Instant, sleep};

async fn arrivals(server: &TestServer, host: &str) -> Vec<i64> {
    let mut times: Vec<_> = server
        .log()
        .await
        .into_iter()
        .filter(|r| r["host"].as_str().unwrap().split(':').next() == Some(host))
        .map(|r| {
            chrono::DateTime::parse_from_rfc3339(r["time"].as_str().unwrap())
                .unwrap()
                .timestamp_micros()
        })
        .collect();
    times.sort();
    times
}

#[tokio::test]
async fn frontier_limits_bunched_arrivals_in_every_sliding_second() -> Result<()> {
    let dir = tempfile::tempdir()?;
    fs::write(dir.path().join("ranking"), [])?;
    let server = TestServer::start().await;
    let fetcher = server.fetcher();
    for n in [1u32, 10, 100] {
        let keep = keep::Keep::read(dir.path())?.unwrap();
        let host = format!("{n}.test");
        let url = format!("http://{host}:{}/", server.main).parse()?;
        let sent = n + 2;
        stream::iter(0..sent)
            .for_each_concurrent(None, |i| {
                let pace = keep.pace(&host, n.try_into().unwrap());
                let fetcher = &fetcher;
                let url = &url;
                async move {
                    let mut place = pace.start().await;
                    place.lent(Instant::now() + owc_crawl::work::SILENCE);
                    if i < (n / 4).max(1) {
                        sleep(Duration::from_millis(400)).await;
                    }
                    let (capture, outcome) = fetcher.lent(url).await;
                    assert!(capture.http_status.is_some());
                    place.finish(outcome);
                }
            })
            .await;
        let times = arrivals(&server, &host).await;
        assert_eq!(times.len(), sent as usize);
        for (a, b) in times.iter().zip(times.iter().skip(n as usize)) {
            assert!(b - a >= 1_000_000, "{n} requests/s: {times:?}");
        }
    }
    Ok(())
}

#[tokio::test]
async fn frontier_retry_after_delays_one_site_but_not_another() -> Result<()> {
    let dir = tempfile::tempdir()?;
    fs::write(dir.path().join("ranking"), [])?;
    let keep = keep::Keep::read(dir.path())?.unwrap();
    let server = TestServer::start().await;
    let fetcher = server.fetcher();
    let request = |host: &'static str, path: &'static str| {
        let pace = keep.pace(host, 100.try_into().unwrap());
        let url = format!("http://{host}:{}{path}", server.main)
            .parse()
            .unwrap();
        let fetcher = &fetcher;
        async move {
            let place = pace.start().await;
            let (capture, outcome) = fetcher.lent(&url).await;
            place.finish(outcome);
            capture.http_status
        }
    };
    assert_eq!(request("status.test", "/code/429").await, Some(429));
    let (a, b) = tokio::join!(
        request("status.test", "/"),
        request("other.test", "/landing")
    );
    assert!(a.is_some() && b.is_some());
    let times = arrivals(&server, "status.test").await;
    assert!(times[1] - times[0] >= 2_000_000);
    assert!(arrivals(&server, "other.test").await[0] < times[1]);
    Ok(())
}

#[tokio::test(start_paused = true)]
async fn frontier_takeover_can_overlap_only_the_tail_of_a_normal_loan_on_matching_boards()
-> Result<()> {
    let dir = tempfile::tempdir()?;
    fs::write(dir.path().join("ranking"), [])?;
    let keep = keep::Keep::read(dir.path())?.unwrap();
    let old = SecretKey::from_bytes(&[1; 32]).public();
    let new = SecretKey::from_bytes(&[2; 32]).public();
    let loan = owc_crawl::work::SILENCE;
    keep.refresh(offers(&[old]));
    tokio::time::advance(loan).await;
    let limit = 1.try_into()?;
    let previous = FrontierPace::new(limit);
    let mut place = previous.start().await;
    place.lent(Instant::now() + loan);
    keep.refresh(offers(&[new]));
    tokio::time::advance(loan - Duration::from_millis(10)).await;
    let last = Instant::now();
    place.finish(owc_fetcher::rate::Outcome::Answered(Duration::ZERO));
    tokio::time::sleep_until(keep.pause("status.test").unwrap()).await;
    assert!(keep.pause("status.test").is_none());
    let next = keep.pace("status.test", limit);
    next.start()
        .await
        .finish(owc_fetcher::rate::Outcome::Answered(Duration::ZERO));
    assert_eq!(last.elapsed(), Duration::from_millis(10));
    let _second = next.start().await;
    assert!(last.elapsed() >= Duration::from_secs(1));
    Ok(())
}
