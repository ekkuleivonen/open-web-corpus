use owc_browser::RenderedPage;
use reqwest::header::HeaderMap;
use url::Url;

use crate::capture::Flag;
use crate::html::{HtmlAnalysis, extract_title};

pub fn assess_http(
    url: &Url,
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
    if is_login_wall(
        url,
        url,
        &analysis.title,
        &analysis.visible_spaced,
        raw_html,
    ) {
        return Some(Flag::LoginWall);
    }
    if is_paywall(&analysis.visible_spaced) {
        return Some(Flag::Paywall);
    }
    None
}

pub fn assess_rendered(
    requested_url: &Url,
    rendered: &RenderedPage,
    max_document_bytes: u64,
) -> Option<Flag> {
    if rendered.navigation_error.is_some() || rendered.final_url.starts_with("chrome-error://") {
        let err = rendered.navigation_error.as_deref().unwrap_or("");
        if is_refused_navigation_error(err) {
            return Some(Flag::Refused);
        }
        return Some(Flag::NetworkError);
    }

    if rendered.transfer_capped || rendered.html.len() as u64 > max_document_bytes {
        return Some(Flag::DocumentTooLarge);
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
        if is_proxy_refusal_403(status, &rendered.response_headers, &rendered.visible_text) {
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

    let final_url = Url::parse(&rendered.final_url).unwrap_or_else(|_| requested_url.clone());
    if is_login_wall(
        requested_url,
        &final_url,
        &title,
        &rendered.visible_text,
        &rendered.html,
    ) {
        return Some(Flag::LoginWall);
    }

    if is_paywall(&rendered.visible_text) {
        return Some(Flag::Paywall);
    }

    if is_empty_shell(rendered) {
        return Some(Flag::EmptyShell);
    }

    None
}

fn is_refused_navigation_error(err: &str) -> bool {
    err.contains("ERR_TUNNEL_CONNECTION_FAILED")
        || err.contains("ERR_BLOCKED_BY_CLIENT")
        || err.contains("ERR_BLOCKED_BY_RESPONSE")
}

fn is_proxy_refusal_403(status: u16, headers: &[(String, String)], visible_text: &str) -> bool {
    if status != 403 || !visible_text.trim().is_empty() {
        return false;
    }
    let has_zero_length = headers
        .iter()
        .any(|(k, v)| k.eq_ignore_ascii_case("content-length") && v.trim() == "0");
    let only_proxy_headers = headers.iter().all(|(k, _)| {
        k.eq_ignore_ascii_case("content-length") || k.eq_ignore_ascii_case("connection")
    });
    has_zero_length && only_proxy_headers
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
    if header_value(headers, "x-sucuri-block").is_some() {
        return true;
    }

    let visible_chars = visible_text.trim().chars().count();
    let lower_text = visible_text.to_lowercase();
    let lower_html = raw_html.to_lowercase();

    if title == "just a moment..."
        && (lower_html.contains("cdn-cgi/challenge-platform")
            || lower_html.contains("_cf_chl_opt")
            || lower_html.contains("cf-browser-verification")
            || lower_text.contains("checking your browser")
            || lower_text.contains("verify you are human")
            || lower_text.contains("verifying you are human")
            || lower_text.contains("enable javascript and cookies to continue"))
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
            || (lower_html.contains("anubis_challenge") && lower_html.contains("anubis_version"))
            || (title.contains("making sure you're not a bot") && lower_html.contains("anubis"))
        {
            return true;
        }
        if lower_html.contains("geo.captcha-delivery.com")
            || lower_html.contains("datadome.co/captcha")
        {
            return true;
        }
        if lower_html.contains("id=\"px-captcha\"")
            || lower_html.contains("/_px/captcha")
            || (lower_html.contains("window._pxappid")
                && (title.contains("access to this page has been denied")
                    || title.contains("human verification")))
        {
            return true;
        }
        if lower_html.contains("/_incapsula_resource")
            || lower_html.contains("awswafintegration")
            || lower_html.contains("aws-waf-captcha")
        {
            return true;
        }
    }

    visible_chars < 600
        && (title == "attention required! | cloudflare"
            || title == "ddos-guard"
            || (title == "access denied"
                && (lower_text.contains("akamai") || lower_text.contains("reference #")))
            || lower_text.contains("checking if the site connection is secure")
            || lower_text.contains("checking your browser before accessing")
            || lower_text.contains("please complete the security check")
            || lower_text.contains("verify you are human")
            || lower_text.contains("verifying you are human"))
}

fn is_login_path(url: &Url) -> bool {
    let path = url.path().to_ascii_lowercase();
    let trimmed = path.trim_end_matches('/');
    matches!(
        trimmed,
        "/login"
            | "/signin"
            | "/sign-in"
            | "/log-in"
            | "/auth/login"
            | "/auth/signin"
            | "/account/login"
            | "/accounts/login"
            | "/users/sign_in"
            | "/sso/login"
            | "/oauth/authorize"
    )
}

fn is_login_wall(
    requested_url: &Url,
    final_url: &Url,
    title: &str,
    visible_text: &str,
    raw_html: &str,
) -> bool {
    let visible_chars = visible_text.trim().chars().count();
    if !is_login_path(requested_url) && is_login_path(final_url) && visible_chars < 1500 {
        return true;
    }
    if visible_chars >= 800 {
        return false;
    }
    let lower_text = visible_text.to_lowercase();
    let lower_html = raw_html.to_lowercase();
    let has_password_input =
        lower_html.contains("type=\"password\"") || lower_html.contains("type='password'");
    let explicit_wall_phrase = [
        "sign in to continue",
        "log in to continue",
        "login to continue",
        "please sign in to view",
        "please log in to view",
        "you must be logged in",
        "you must be signed in",
        "sign in to view this",
        "log in to view this",
        "sign in to access",
        "log in to access",
        "authentication required",
    ]
    .iter()
    .any(|phrase| lower_text.contains(phrase));

    if explicit_wall_phrase {
        return true;
    }
    if has_password_input
        && visible_chars < 400
        && (title.contains("sign in") || title.contains("log in") || title.contains("login"))
        && !is_login_path(requested_url)
    {
        return true;
    }
    false
}

fn is_paywall(visible_text: &str) -> bool {
    let visible_chars = visible_text.trim().chars().count();
    if visible_chars >= 1200 {
        return false;
    }
    let lower_text = visible_text.to_lowercase();
    let hard_phrases = [
        "subscribe to continue reading",
        "subscribe to read the full",
        "this article is for subscribers only",
        "this content is for subscribers only",
        "become a subscriber to read",
        "unlock this article",
        "you have reached your limit of free articles",
        "you've reached your limit of free articles",
        "paid subscribers only",
        "members-only story",
    ];
    if hard_phrases
        .iter()
        .any(|phrase| lower_text.contains(phrase))
    {
        return true;
    }
    visible_chars < 600 && lower_text.contains("already a subscriber? sign in")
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
    if rendered.has_loading_placeholders && stripped_chars < 200 {
        return true;
    }
    let failed_data = rendered
        .data_requests
        .iter()
        .any(|(_, status)| matches!(status, 404 | 410 | 500..=599));
    if failed_data && stripped_chars < 100 {
        return true;
    }
    stripped_chars == 0 && visible_chars < 20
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
            transfer_capped: false,
            bytes_transferred: html.len() as u64,
            data_requests: Vec::new(),
            navigation_error: None,
            took: Duration::from_millis(50),
        }
    }

    #[test]
    fn detects_cloudflare_datadome_and_anubis_challenges() {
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
    }

    #[test]
    fn normal_article_with_signin_and_subscribe_buttons_is_not_flagged() {
        let body = "Sign in | Subscribe | ".to_owned()
            + &"This is a genuine long-form article about open web archiving and distributed systems. "
                .repeat(20);
        let html = format!(
            "<html><head><title>Open Web Archiving</title></head><body><nav><a href=\"/login\">Sign in</a><a href=\"/subscribe\">Subscribe</a></nav><article><p>{body}</p></article></body></html>"
        );
        let info = analyze_str(&html, &url("https://example.com/article"));
        assert_eq!(
            assess_http(
                &url("https://example.com/article"),
                Some(200),
                &HeaderMap::new(),
                &info,
                &html
            ),
            None
        );
    }

    #[test]
    fn detects_dedicated_login_wall_and_paywall() {
        let login_html = "<html><head><title>Sign in</title></head><body><h1>Sign in to continue</h1><form><input type=\"password\"></form></body></html>";
        let info = analyze_str(login_html, &url("https://example.com/docs"));
        assert_eq!(
            assess_http(
                &url("https://example.com/docs"),
                Some(200),
                &HeaderMap::new(),
                &info,
                login_html
            ),
            Some(Flag::LoginWall)
        );

        let paywall_html = "<html><body><h1>Breaking News</h1><p>Subscribe to continue reading this article.</p></body></html>";
        let p_info = analyze_str(paywall_html, &url("https://example.com/news/1"));
        assert_eq!(
            assess_http(
                &url("https://example.com/news/1"),
                Some(200),
                &HeaderMap::new(),
                &p_info,
                paywall_html
            ),
            Some(Flag::Paywall)
        );
    }

    #[test]
    fn assesses_rendered_navigation_errors_empty_shell_and_small_valid_spa() {
        let mut refused = base_rendered("chrome-error://chromewebdata/", "", "");
        refused.navigation_error = Some("net::ERR_TUNNEL_CONNECTION_FAILED".to_owned());
        assert_eq!(
            assess_rendered(&url("https://example.com/"), &refused, 1024),
            Some(Flag::Refused)
        );

        let mut net_err = base_rendered("chrome-error://chromewebdata/", "", "");
        net_err.navigation_error = Some("net::ERR_CONNECTION_REFUSED".to_owned());
        assert_eq!(
            assess_rendered(&url("https://example.com/"), &net_err, 1024),
            Some(Flag::NetworkError)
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

        let oversized = base_rendered(
            "https://example.com/big",
            &"a".repeat(200),
            "Some visible content here",
        );
        assert_eq!(
            assess_rendered(&url("https://example.com/big"), &oversized, 100),
            Some(Flag::DocumentTooLarge)
        );

        let mut capped = base_rendered(
            "https://example.com/capped",
            "<html><body><p>Truncated content</p></body></html>",
            "Truncated content",
        );
        capped.transfer_capped = true;
        assert_eq!(
            assess_rendered(&url("https://example.com/capped"), &capped, 1024 * 1024),
            Some(Flag::DocumentTooLarge)
        );

        let empty_html = base_rendered("https://example.com/empty", "   \n\t  ", "Some text");
        assert_eq!(
            assess_rendered(&url("https://example.com/empty"), &empty_html, 1024),
            Some(Flag::EmptyShell)
        );
    }
}
