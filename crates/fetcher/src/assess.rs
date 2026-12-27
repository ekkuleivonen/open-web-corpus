use owc_browser::RenderedPage;
use reqwest::header::HeaderMap;
use url::Url;

use crate::capture::Flag;
use crate::html::{HtmlAnalysis, extract_title};

const STEPPING_STONE_CHARS: usize = 500;
const STEPPING_STONE_WORDS: &str = "if you are not redirected";

pub fn assess_http(
    _url: &Url,
    status: Option<u16>,
    headers: &HeaderMap,
    analysis: &HtmlAnalysis,
    raw_html: &str,
) -> Option<Flag> {
    let header_pairs: Vec<(&str, String)> = headers
        .iter()
        .map(|(k, v)| {
            (
                k.as_str(),
                String::from_utf8_lossy(v.as_bytes()).into_owned(),
            )
        })
        .collect();
    if is_bot_challenge(
        status,
        &header_pairs,
        &analysis.title,
        &analysis.visible_spaced,
        raw_html,
    ) {
        return Some(Flag::Blocked);
    }
    None
}

pub fn assess_rendered(
    _requested_url: &Url,
    rendered: &RenderedPage,
    max_document_bytes: u64,
) -> Option<Flag> {
    if rendered.document_too_large || rendered.html.len() as u64 > max_document_bytes {
        return Some(Flag::DocumentTooLarge);
    }

    if rendered.transfer_capped {
        return Some(Flag::TransferLimit);
    }

    if rendered.navigation_error.is_some() || rendered.final_url.starts_with("chrome-error://") {
        if rendered.proxy_blocked_requests > 0
            && rendered.http_status.is_none_or(|status| status == 403)
            && rendered.visible_text.trim().is_empty()
        {
            return Some(Flag::Refused);
        }
        return Some(Flag::NetworkError);
    }

    let title = extract_title(&rendered.html);
    let header_pairs: Vec<(&str, String)> = rendered
        .response_headers
        .iter()
        .map(|(k, v)| (k.as_str(), v.clone()))
        .collect();

    if let Some(status) = rendered.http_status
        && (400..=599).contains(&status)
    {
        if is_bot_challenge(
            Some(status),
            &header_pairs,
            &title,
            &rendered.visible_text,
            &rendered.html,
        ) {
            return Some(Flag::Blocked);
        }
        if status == 403
            && rendered.proxy_blocked_requests > 0
            && rendered.visible_text.trim().is_empty()
        {
            return Some(Flag::Refused);
        }
        return Some(Flag::HttpError);
    }

    if is_bot_challenge(
        rendered.http_status,
        &header_pairs,
        &title,
        &rendered.visible_text,
        &rendered.html,
    ) {
        return Some(Flag::Blocked);
    }

    if is_empty_shell(rendered) {
        return Some(Flag::EmptyShell);
    }

    None
}

fn header_value<'a>(headers: &'a [(&str, String)], name: &str) -> Option<&'a str> {
    headers
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case(name))
        .map(|(_, v)| v.as_str())
}

fn is_bot_challenge(
    status: Option<u16>,
    headers: &[(&str, String)],
    title: &str,
    visible_text: &str,
    raw_html: &str,
) -> bool {
    if header_value(headers, "cf-mitigated")
        .is_some_and(|v| v.to_ascii_lowercase().contains("challenge"))
    {
        return true;
    }
    if header_value(headers, "x-amzn-waf-action").is_some_and(|v| {
        let lower = v.trim().to_ascii_lowercase();
        lower == "challenge" || lower == "captcha"
    }) {
        return true;
    }
    if status == Some(403)
        && header_value(headers, "x-datadome")
            .is_some_and(|v| v.trim().eq_ignore_ascii_case("protected"))
    {
        return true;
    }

    let visible_chars = visible_text.trim().chars().count();
    let lower_html = raw_html.to_lowercase();

    if title == "just a moment..."
        && (lower_html.contains("cdn-cgi/challenge-platform")
            || lower_html.contains("_cf_chl_opt")
            || lower_html.contains("cf-browser-verification")
            || matches!(status, Some(403 | 503)))
    {
        return true;
    }

    if visible_chars < 1500 {
        if lower_html.contains("cdn-cgi/challenge-platform")
            || lower_html.contains("id=\"cf-challenge-running\"")
            || lower_html.contains("class=\"cf-browser-verification\"")
            || lower_html.contains("_cf_chl_opt")
        {
            return true;
        }
        if lower_html.contains("id=\"anubis_challenge\"")
            || lower_html.contains("id='anubis_challenge'")
            || (lower_html.contains("anubis_challenge") && lower_html.contains("anubis_version"))
        {
            return true;
        }
        if title == "client challenge" && lower_html.contains("/_fs-ch-") {
            return true;
        }
    }

    false
}

fn is_empty_shell(rendered: &RenderedPage) -> bool {
    if rendered.html.trim().is_empty() || rendered.has_empty_mount {
        return true;
    }
    let stripped_chars = rendered.clutter_stripped_text.trim().chars().count();
    let visible_chars = rendered.visible_text.trim().chars().count();
    if visible_chars == 0 {
        return true;
    }
    if visible_chars < STEPPING_STONE_CHARS
        && rendered
            .visible_text
            .to_lowercase()
            .contains(STEPPING_STONE_WORDS)
    {
        return true;
    }
    if rendered.has_loading_placeholders && stripped_chars < 200 {
        return true;
    }
    let failed_data = rendered
        .data_requests
        .iter()
        .any(|(_, status)| matches!(status, 404 | 410 | 500..=599));
    failed_data && stripped_chars < 100
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use reqwest::header::{HeaderName, HeaderValue};

    use crate::html::analyze_str;

    use super::*;

    fn url(s: &str) -> Url {
        Url::parse(s).unwrap()
    }

    fn base_rendered(final_url: &str, html: &str, visible: &str) -> RenderedPage {
        RenderedPage {
            browser: "HeadlessChrome/147.0.0.0".to_owned(),
            final_url: final_url.to_owned(),
            http_status: Some(200),
            response_headers: Vec::new(),
            html: html.to_owned(),
            visible_text: visible.to_owned(),
            clutter_stripped_text: visible.to_owned(),
            content_iframes: Vec::new(),
            iframes_inspected: true,
            has_empty_mount: false,
            has_loading_placeholders: false,
            document_too_large: false,
            transfer_capped: false,
            bytes_transferred: html.len() as u64,
            largest_downloads: Vec::new(),
            proxy_blocked_requests: 0,
            data_requests: Vec::new(),
            navigation_error: None,
            took: Duration::from_millis(50),
        }
    }

    #[test]
    fn detects_unmistakable_vendor_bot_challenges() {
        let mut headers = HeaderMap::new();
        headers.insert(
            HeaderName::from_static("cf-mitigated"),
            HeaderValue::from_static("challenge"),
        );
        let html = "<html><head><title>Just a moment...</title></head><body>Checking your browser</body></html>";
        let info = analyze_str(html, &url("https://example.com/"));
        assert_eq!(
            assess_http(
                &url("https://example.com/"),
                Some(403),
                &headers,
                &info,
                html
            ),
            Some(Flag::Blocked)
        );

        let mut waf = HeaderMap::new();
        waf.insert(
            HeaderName::from_static("x-amzn-waf-action"),
            HeaderValue::from_static("challenge"),
        );
        assert_eq!(
            assess_http(&url("https://example.com/"), Some(202), &waf, &info, ""),
            Some(Flag::Blocked)
        );

        let mut dd = HeaderMap::new();
        dd.insert(
            HeaderName::from_static("x-datadome"),
            HeaderValue::from_static("protected"),
        );
        let dd_info = analyze_str(
            "<html><body>Access denied</body></html>",
            &url("https://example.com/"),
        );
        assert_eq!(
            assess_http(&url("https://example.com/"), Some(403), &dd, &dd_info, ""),
            Some(Flag::Blocked)
        );

        let anubis_html = "<html><head><title>Making sure you're not a bot!</title></head><body><script id=\"anubis_challenge\" type=\"application/json\">{}</script><script id=\"anubis_version\">1</script></body></html>";
        let anubis_info = analyze_str(anubis_html, &url("https://example.com/"));
        assert_eq!(
            assess_http(
                &url("https://example.com/"),
                Some(200),
                &HeaderMap::new(),
                &anubis_info,
                anubis_html
            ),
            Some(Flag::Blocked)
        );

        let cf_html = "<html><head><title>Just a moment...</title></head><body><script src=\"/cdn-cgi/challenge-platform/h/b/orchestrate/chl_page/v1\"></script></body></html>";
        let cf_info = analyze_str(cf_html, &url("https://example.com/"));
        assert_eq!(
            assess_http(
                &url("https://example.com/"),
                Some(200),
                &HeaderMap::new(),
                &cf_info,
                cf_html
            ),
            Some(Flag::Blocked)
        );

        for (title, script) in [
            ("Client Challenge", "/challenge.js"),
            ("How we met Fastly", "/_fs-ch-1T1wmsGaOgGaSxcX/script.js"),
        ] {
            let html = format!(
                "<html><head><title>{title}</title></head><body><p>A short page</p><script src=\"{script}\"></script></body></html>"
            );
            let info = analyze_str(&html, &url("https://example.com/"));
            assert_eq!(
                assess_http(
                    &url("https://example.com/"),
                    Some(200),
                    &HeaderMap::new(),
                    &info,
                    &html
                ),
                None,
                "{title}"
            );
        }

        let mut sucuri = HeaderMap::new();
        sucuri.insert(
            HeaderName::from_static("x-sucuri-block"),
            HeaderValue::from_static("1"),
        );
        let generic_html = "<html><body><p>Please complete the security check to verify you are human.</p></body></html>";
        let generic_info = analyze_str(generic_html, &url("https://example.com/"));
        assert_eq!(
            assess_http(
                &url("https://example.com/"),
                Some(200),
                &sucuri,
                &generic_info,
                generic_html
            ),
            None
        );
    }

    #[test]
    fn short_pages_with_login_or_subscribe_wording_are_not_flagged_at_fetch_time() {
        let login_html = "<html><head><title>Sign in</title></head><body><h1>Sign in to access</h1><form><input type=\"password\"></form></body></html>";
        let info = analyze_str(login_html, &url("https://example.com/docs"));
        assert_eq!(
            assess_http(
                &url("https://example.com/docs"),
                Some(200),
                &HeaderMap::new(),
                &info,
                login_html
            ),
            None
        );
        let login_rendered = base_rendered(
            "https://example.com/docs",
            login_html,
            "Sign in to access this documentation portal",
        );
        assert_eq!(
            assess_rendered(&url("https://example.com/docs"), &login_rendered, 4096),
            None
        );

        let paywall_html = "<html><body><h1>Breaking News</h1><p>Subscribe to read the full story today.</p></body></html>";
        let p_info = analyze_str(paywall_html, &url("https://example.com/news/1"));
        assert_eq!(
            assess_http(
                &url("https://example.com/news/1"),
                Some(200),
                &HeaderMap::new(),
                &p_info,
                paywall_html
            ),
            None
        );
        let paywall_rendered = base_rendered(
            "https://example.com/news/1",
            paywall_html,
            "Breaking News Subscribe to read the full story today.",
        );
        assert_eq!(
            assess_rendered(&url("https://example.com/news/1"), &paywall_rendered, 4096),
            None
        );
    }

    #[test]
    fn assesses_rendered_navigation_errors_proxy_blocks_oversized_and_empty_shell() {
        let mut tunnel_502 = base_rendered("chrome-error://chromewebdata/", "", "");
        tunnel_502.navigation_error = Some("net::ERR_TUNNEL_CONNECTION_FAILED".to_owned());
        tunnel_502.proxy_blocked_requests = 0;
        assert_eq!(
            assess_rendered(&url("https://example.com/"), &tunnel_502, 1024),
            Some(Flag::NetworkError)
        );

        let mut proxy_refused = base_rendered("chrome-error://chromewebdata/", "", "");
        proxy_refused.http_status = None;
        proxy_refused.navigation_error = Some("net::ERR_TUNNEL_CONNECTION_FAILED".to_owned());
        proxy_refused.proxy_blocked_requests = 1;
        assert_eq!(
            assess_rendered(&url("https://example.com/"), &proxy_refused, 1024),
            Some(Flag::Refused)
        );

        let mut empty_mount = base_rendered(
            "https://example.com/app",
            "<html><body><div id=\"app\"></div></body></html>",
            "",
        );
        empty_mount.has_empty_mount = true;
        assert_eq!(
            assess_rendered(&url("https://example.com/app"), &empty_mount, 1024),
            Some(Flag::EmptyShell)
        );

        let small_valid_spa = base_rendered(
            "https://example.com/quote",
            "<html><body><div id=\"app\"><h1>Quote of the Day</h1><p>Knowledge belongs to everyone.</p></div></body></html>",
            "Quote of the Day\nKnowledge belongs to everyone.",
        );
        assert_eq!(
            assess_rendered(&url("https://example.com/quote"), &small_valid_spa, 4096),
            None
        );

        for (padding, flag) in [(0, Some(Flag::EmptyShell)), (500, None)] {
            let words = format!(
                "Continue to external site\nIf you are not redirected automatically, click here{}",
                " more".repeat(padding / 5)
            );
            let html = format!("<html><body><p>{words}</p></body></html>");
            assert_eq!(
                assess_rendered(
                    &url("https://example.com/terms"),
                    &base_rendered("https://example.com/terms", &html, &words),
                    4096
                ),
                flag,
                "{padding}"
            );
        }

        let short_cjk = base_rendered(
            "https://example.com/jp",
            "<html><body><p>東京天気</p></body></html>",
            "東京天気",
        );
        assert_eq!(
            assess_rendered(&url("https://example.com/jp"), &short_cjk, 4096),
            None
        );

        let oversized = base_rendered(
            "https://example.com/big",
            &"a".repeat(200),
            "Some visible content here",
        );
        assert_eq!(
            assess_rendered(&url("https://example.com/big"), &oversized, 100),
            Some(Flag::DocumentTooLarge)
        );

        let mut doc_too_large = base_rendered(
            "https://example.com/too-large",
            "<html><body><p>Truncated content here</p></body></html>",
            "Truncated content here",
        );
        doc_too_large.document_too_large = true;
        assert_eq!(
            assess_rendered(
                &url("https://example.com/too-large"),
                &doc_too_large,
                1024 * 1024
            ),
            Some(Flag::DocumentTooLarge)
        );

        let mut capped = base_rendered(
            "https://example.com/capped",
            "<html><body><p>Truncated content here</p></body></html>",
            "Truncated content here",
        );
        capped.transfer_capped = true;
        assert_eq!(
            assess_rendered(&url("https://example.com/capped"), &capped, 1024 * 1024),
            Some(Flag::TransferLimit)
        );

        let empty_html = base_rendered("https://example.com/empty", "   \n\t  ", "Some text");
        assert_eq!(
            assess_rendered(&url("https://example.com/empty"), &empty_html, 1024),
            Some(Flag::EmptyShell)
        );
    }
}
