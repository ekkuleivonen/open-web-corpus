use crate::Connections;
use owc_control::Client;
use serde::Serialize;
use serde_json::Value;
use tauri::State;

fn crawl_json(record: impl Serialize) -> Result<Value, String> {
    let mut data = serde_json::to_value(record).map_err(|e| e.to_string())?;
    for field in ["began", "ended", "updated"] {
        if let Some(nanos) = data[field].as_i64() {
            data[field] = Value::String(nanos.to_string());
        }
    }
    Ok(data)
}

#[tauri::command]
pub async fn list_crawls(
    state: State<'_, Connections>,
    generation: u64,
    network_id: String,
) -> Result<Vec<Value>, String> {
    state
        .session(generation)?
        .call(false, Some(&network_id), Client::list_crawls)
        .await?
        .into_iter()
        .map(crawl_json)
        .collect()
}

#[tauri::command]
pub async fn crawl_status(
    state: State<'_, Connections>,
    generation: u64,
    network_id: String,
    key: String,
) -> Result<Value, String> {
    let status = state
        .session(generation)?
        .call(false, Some(&network_id), |client| client.crawl_status(key))
        .await?;
    crawl_json(status)
}

#[tauri::command]
pub async fn watch_crawl(
    state: State<'_, Connections>,
    generation: u64,
    network_id: String,
    key: String,
) -> Result<Value, String> {
    let status = state
        .session(generation)?
        .call(true, Some(&network_id), |client| client.watch_crawl(key))
        .await?;
    crawl_json(status)
}

#[cfg(test)]
mod tests {
    use super::*;
    use owc_control::{CrawlState, CrawlStatus, FleetCrawl, HolderJob, HolderReadiness};

    #[test]
    fn neighbouring_nanoseconds_stay_distinct_in_desktop_json() {
        let began = 1_798_000_000_123_456_789;
        let fleet_crawl = FleetCrawl {
            site: "example.org".into(),
            name: "news".into(),
            pattern: None,
            from: None,
            limit: None,
            began: Some(began),
            starter: None,
            fleet_id: "fleet".into(),
        };
        let row = crawl_json(&fleet_crawl).unwrap();
        assert_eq!(row["began"], "1798000000123456789");
        assert!(row.get("ended").is_none());
        assert_eq!(row["fleet_id"], "fleet");
        let status = CrawlStatus {
            site: fleet_crawl.site,
            name: fleet_crawl.name,
            pattern: Some("https://example.org/*".into()),
            from: None,
            limit: Some(1),
            began: Some(began),
            ended: Some(began + 2),
            updated: Some(began + 1),
            state: CrawlState::Finished,
            partial: false,
            captures: 1,
            over_limit: Some(0),
            awaiting_indexing: 0,
            ready_captures: 1,
            crawl_copies: 1,
            end_note_copies: 1,
            dispatchers: 1,
            dispatch_answered: 1,
            archive_copies: 1,
            archivers: 1,
            archive_answered: 1,
            indexers: 1,
            index_answered: 1,
            holders: vec![HolderReadiness {
                peer_id: "laptop".into(),
                job: HolderJob::Both,
                ready: 1,
                archived: 1,
            }],
            text: String::new(),
        };
        let row = crawl_json(&status).unwrap();
        assert_eq!(row["began"], "1798000000123456789");
        assert_eq!(row["updated"], "1798000000123456790");
        assert_eq!(row["ended"], "1798000000123456791");
        assert_eq!(row["state"], "Finished");
        assert_eq!(row["holders"][0]["job"], "Both");
        assert_eq!(row["ready_captures"], 1);
        let pending = crawl_json(CrawlStatus {
            ended: None,
            ..status
        })
        .unwrap();
        assert_eq!(pending.get("ended"), Some(&Value::Null));
    }
}
