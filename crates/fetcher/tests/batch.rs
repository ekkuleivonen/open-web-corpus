#[allow(dead_code)]
#[path = "../../saved_responses.rs"]
mod saved_responses;

use owc_fetcher::assess::assess_http;
use owc_fetcher::capture::Flag;
use owc_fetcher::html::analyze;
use owc_parse::{Format, is_binary_type, is_text, media_type_essence};
use reqwest::header::{HeaderMap, HeaderName, HeaderValue};
use saved_responses::saved_responses;
use url::Url;

const BINARY_FORMATS: [&str; 5] = ["pdf", "jpeg", "zip", "ico", "png"];

#[test]
fn the_text_check_agrees_with_every_saved_response() {
    let saved = saved_responses();
    assert!(!saved.is_empty());
    for response in saved {
        let binary = response.tags.iter().any(|tag| tag == "not-text");
        let binary_format = response
            .actual
            .as_deref()
            .is_some_and(|actual| BINARY_FORMATS.contains(&actual));
        assert_eq!(
            binary, binary_format,
            "{}: tag and format disagree",
            response.id
        );
        assert_eq!(is_text(&response.body), !binary, "{}", response.id);
        let declared = response.content_type.as_deref().unwrap_or_default();
        assert_eq!(
            is_binary_type(&media_type_essence(declared)),
            binary,
            "{}: {declared}",
            response.id
        );
    }
}

#[test]
fn only_known_bot_challenges_among_the_saved_pages_are_blocked() {
    let blocked: Vec<&str> = saved_responses()
        .iter()
        .filter(|saved| saved.is_text() && saved.format() == Format::Html)
        .filter(|saved| !saved.tags.iter().any(|tag| tag == "large"))
        .filter(|saved| {
            let url = Url::parse(&saved.url).unwrap();
            let headers: HeaderMap = saved
                .response_headers
                .iter()
                .map(|(name, value)| {
                    (
                        HeaderName::from_bytes(name.as_bytes()).unwrap(),
                        HeaderValue::from_str(value).unwrap(),
                    )
                })
                .collect();
            let analysis = analyze(&saved.body, saved.content_type.as_deref(), &url);
            let flag = assess_http(
                &url,
                saved.status,
                &headers,
                &analysis,
                &analysis.decoded_text,
            );
            flag == Some(Flag::Blocked)
        })
        .map(|saved| saved.id.as_str())
        .collect();
    assert_eq!(
        blocked,
        [
            "batch-001/r012",
            "batch-001/r040",
            "batch-001/r078",
            "batch-001/r115",
            "batch-001/r127",
            "batch-001/r146",
            "batch-001/r165",
            "batch-001/r192",
            "batch-001/r196",
            "batch-001/r198",
            "batch-001/r238",
            "batch-003/r001"
        ]
    );
}
