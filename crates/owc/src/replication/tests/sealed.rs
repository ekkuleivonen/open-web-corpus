use super::*;
use crate::parse_program;
use owc_query::{Answer, QueryLimits, Value};
use owc_store::{CaptureRecord, RowsBuilder, RowsPolicy, Segment};

const SITE: &str = "example.com";
const SQL: &str = "SELECT c.capture_id,c.url,c.observed_at,c.http_status,c.peer,d.text,t.text FROM captures c JOIN dom d USING(capture_id) JOIN documents t USING(capture_id) WHERE c.site='example.com' AND d.name='h2' ORDER BY c.observed_at";

fn settings(peer: &Peer, json: &str) -> Result<()> {
    fs::write(peer.dir.path().join("contribution.json"), json)?;
    Ok(())
}

fn attach(peer: &Peer) -> Result<Arc<CrawlStore>> {
    peer.attach()
}

fn add_capture(store: &CrawlStore, n: usize) -> Result<()> {
    let mut record = CaptureRecord::new("https://example.com/terms", n as i64, "terms");
    record.format = Some("html".into());
    record.http_status = Some(200);
    let body = format!("<h2>Cancellation {n}</h2><p>Full text</p>");
    store.with_store(|s| {
        s.record_response(
            &Segment::from_key(SITE),
            record,
            Some(body.as_bytes()),
            Some(body.as_bytes()),
        )
    })?;
    Ok(())
}

async fn build(peer: &Peer, store: &CrawlStore, policy: RowsPolicy) -> Result<()> {
    let builder = RowsBuilder::start_with(
        peer.dir.path().into(),
        parse_program::parse_program(Default::default()),
        store.readers().clone(),
        policy,
        |e| panic!("{e}"),
    );
    timeout(Duration::from_secs(20), async {
        while !builder.is_waiting() {
            tokio::task::yield_now().await;
        }
    })
    .await?;
    Ok(())
}

async fn rows(mut answer: Answer) -> Vec<Vec<Value>> {
    let mut result = Vec::new();
    while let Some(batch) = answer.next_rows().await {
        result.extend(batch.unwrap());
    }
    result
}

pub(super) mod distributed;
