use crate::Connections;
use owc_control::Client;
use owc_crawl::{BadPattern, CEILING, Pattern};
use serde::Serialize;
use serde_json::Value;
use tauri::State;

#[tauri::command]
pub fn check_pattern(pattern: &str) -> Option<BadPattern> {
    Pattern::parse(pattern).err()
}

#[tauri::command]
pub fn pattern_start(pattern: &str) -> Option<String> {
    Pattern::parse(pattern)
        .ok()
        .map(|pattern| pattern.start().to_string())
}

pub fn check_capture_limit(limit: Option<u64>) -> Result<(), String> {
    match limit {
        Some(0) => Err("Capture limit must be at least 1.".into()),
        Some(limit) if limit > CEILING => Err(format!("Capture limit can be at most {CEILING}.")),
        _ => Ok(()),
    }
}

#[derive(Serialize)]
#[serde(tag = "kind", content = "name", rename_all = "lowercase")]
enum Collect {
    Page,
    Folder(String),
    Host(String),
    Site(String),
}

#[derive(Serialize)]
pub struct Choice {
    #[serde(flatten)]
    collect: Collect,
    pattern: String,
}

#[tauri::command]
pub fn crawl_choices(start: &str) -> Result<Vec<Choice>, &'static str> {
    let page = Pattern::parse(start).map_err(|error| error.reason)?;
    if page.has_wildcard() {
        return Err("Enter a starting address without * or choose Edit to write a pattern.");
    }
    let address = page.start();
    let host = address.host_str().ok_or("Enter a host.")?;
    let site = page.single_site().ok_or("Enter a site.")?;
    let path = address.path();
    let mut pattern = format!("{host}{path}");
    if let Some(query) = address.query() {
        pattern.push('?');
        pattern.push_str(query);
    }
    let mut choices = vec![Choice {
        collect: Collect::Page,
        pattern,
    }];
    if let Some((folder, _)) = path.rsplit_once('/')
        && !folder.is_empty()
    {
        choices.push(Choice {
            collect: Collect::Folder(format!("{folder}/")),
            pattern: format!("{host}{folder}/*"),
        });
    }
    if host.strip_prefix("www.") != Some(&site) {
        choices.push(Choice {
            collect: Collect::Host(host.to_owned()),
            pattern: format!("{host}/*"),
        });
    }
    if address.domain().is_some() {
        let pattern = format!("*.{site}/*");
        if Pattern::parse(&pattern).is_ok_and(|p| p.single_site().is_some()) {
            choices.push(Choice {
                collect: Collect::Site(site),
                pattern,
            });
        }
    }
    Ok(choices)
}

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

    fn patterns(start: &str) -> Vec<String> {
        crawl_choices(start)
            .unwrap()
            .into_iter()
            .map(|choice| {
                assert!(check_pattern(&choice.pattern).is_none());
                choice.pattern
            })
            .collect()
    }

    #[test]
    fn the_root_folder_does_not_repeat_the_host() {
        assert_eq!(
            patterns("https://news.small.co.uk/"),
            ["news.small.co.uk/", "news.small.co.uk/*", "*.small.co.uk/*"]
        );
    }

    #[test]
    fn only_the_page_includes_the_query_and_the_folder_ends_at_the_last_slash() {
        assert_eq!(
            patterns("https://books.toscrape.com/catalogue/page-2.html?p=2"),
            [
                "books.toscrape.com/catalogue/page-2.html?p=2",
                "books.toscrape.com/catalogue/*",
                "books.toscrape.com/*",
                "*.toscrape.com/*",
            ]
        );
    }

    #[test]
    fn the_site_covers_its_www_host() {
        assert_eq!(
            patterns("www.example.org/docs/"),
            [
                "www.example.org/docs/",
                "www.example.org/docs/*",
                "*.example.org/*"
            ]
        );
    }

    #[test]
    fn the_site_name_still_offers_a_choice_about_subdomains() {
        assert_eq!(
            patterns("example.org"),
            ["example.org/", "example.org/*", "*.example.org/*"]
        );
    }

    #[test]
    fn a_saved_pattern_starts_where_its_own_choices_offer_it_again() {
        for pattern in [
            "books.toscrape.com/*",
            "*.toscrape.com/*",
            "books.toscrape.com/catalogue/*",
            "books.toscrape.com/catalogue/page-2.html",
        ] {
            let start = pattern_start(pattern).unwrap();
            assert!(
                patterns(&start).contains(&pattern.to_owned()),
                "{pattern} from {start}"
            );
        }
        assert_eq!(pattern_start("*books.toscrape.com/*"), None);
    }

    #[test]
    fn an_ip_address_has_no_subdomains() {
        assert_eq!(
            patterns("http://192.168.1.10/"),
            ["192.168.1.10/", "192.168.1.10/*"]
        );
        assert_eq!(patterns("http://[::1]/"), ["[::1]/", "[::1]/*"]);
    }

    #[test]
    fn a_registry_suffix_has_no_site_choice_and_a_port_stays_out_of_the_patterns() {
        assert_eq!(patterns("https://co.uk/"), ["co.uk/", "co.uk/*"]);
        assert_eq!(
            patterns("http://localhost:3000/a/b"),
            ["localhost/a/b", "localhost/a/*", "localhost/*"]
        );
    }

    #[test]
    fn a_capture_limit_the_peer_would_refuse_is_explained_without_cli_options() {
        assert_eq!(check_capture_limit(None), Ok(()));
        assert_eq!(check_capture_limit(Some(CEILING)), Ok(()));
        assert_eq!(
            check_capture_limit(Some(0)),
            Err("Capture limit must be at least 1.".into())
        );
        assert!(check_capture_limit(Some(CEILING + 1)).is_err());
    }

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
            places: 0,
            redirects: 0,
            flagged: 0,
            moved: None,
            lost: false,
            awaiting_indexing: 0,
            ready_captures: 1,
            crawl_copies: 1,
            end_note_copies: 1,
            dispatchers: 1,
            dispatch_answered: 1,
            archive_copies: 1,
            archive_fleets: 1,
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
