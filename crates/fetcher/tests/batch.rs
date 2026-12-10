#[allow(dead_code)]
#[path = "../../saved_responses.rs"]
mod saved_responses;

use owc_fetcher::text::is_text;
use saved_responses::saved_responses;

const BINARY_FORMATS: [&str; 5] = ["pdf", "jpeg", "zip", "ico", "png"];

#[test]
fn the_text_check_agrees_with_every_saved_response() {
    let saved = saved_responses();
    assert_eq!(saved.len(), 252);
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
    }
}
