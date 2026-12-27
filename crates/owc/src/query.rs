use std::net::Ipv4Addr;

use owc_control::{QueryHit, QueryMode, QueryReply, QueryStatus};
use owc_crawl::{Pattern, split_scheme};
use owc_query::Value;
use owc_store::Search;
use url::{Host, Url};

pub const DEFAULT_LIMIT: u32 = 50;
pub const MIN_LIMIT: u32 = 1;
pub const MAX_LIMIT: u32 = 200;

const COMMON_FILE_EXTENSIONS: [&str; 22] = [
    "html", "htm", "json", "csv", "tsv", "xml", "txt", "pdf", "md", "js", "css", "png", "jpg",
    "jpeg", "gif", "svg", "webp", "ico", "zip", "gz", "tar", "sql",
];

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PageFilter {
    pub url: String,
    pub explicit_scheme: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ParsedQuery {
    Navigation {
        url: String,
        site: String,
        explicit_scheme: bool,
    },
    Search {
        sites: Vec<String>,
        pages: Vec<PageFilter>,
        patterns: Vec<Pattern>,
        terms: Vec<String>,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CompiledQuery {
    pub mode: QueryMode,
    pub target_url: Option<String>,
    pub sql: String,
    pub searches: bool,
}

pub fn parse_omnibox(input: &str) -> Result<ParsedQuery, String> {
    let trimmed = input.trim();
    if trimmed.is_empty() {
        return Err("enter a URL or query terms".to_owned());
    }
    if is_navigation_candidate(trimmed) {
        if let Some((scheme, _)) = split_scheme(trimmed) {
            if !scheme.eq_ignore_ascii_case("http") && !scheme.eq_ignore_ascii_case("https") {
                return Err("only http and https addresses are supported".to_owned());
            }
            let (url, site) = parse_explicit_http_url(trimmed)?;
            return Ok(ParsedQuery::Navigation {
                url,
                site,
                explicit_scheme: true,
            });
        }
        if let Some((url, site)) = parse_scheme_optional_navigation(trimmed) {
            return Ok(ParsedQuery::Navigation {
                url,
                site,
                explicit_scheme: false,
            });
        }
    }
    parse_search(trimmed)
}

pub fn compile_omnibox(input: &str, limit: Option<u32>) -> Result<CompiledQuery, String> {
    let parsed = parse_omnibox(input)?;
    let limit = limit.unwrap_or(DEFAULT_LIMIT).clamp(MIN_LIMIT, MAX_LIMIT);
    Ok(compile_parsed(&parsed, limit))
}

pub fn compile_parsed(parsed: &ParsedQuery, limit: u32) -> CompiledQuery {
    let limit = limit.clamp(MIN_LIMIT, MAX_LIMIT);
    match parsed {
        ParsedQuery::Navigation {
            url,
            site,
            explicit_scheme,
        } => CompiledQuery {
            mode: QueryMode::Navigation,
            target_url: Some(url.clone()),
            sql: compile_navigation(url, site, *explicit_scheme, limit),
            searches: false,
        },
        ParsedQuery::Search {
            sites,
            pages,
            patterns,
            terms,
        } => CompiledQuery {
            mode: QueryMode::Search,
            target_url: None,
            searches: !terms.is_empty(),
            sql: if terms.is_empty() {
                compile_filters(sites, pages, patterns, limit)
            } else {
                compile_search(sites, pages, patterns, terms, limit)
            },
        },
    }
}

pub async fn answer<Ask>(
    compiled: &CompiledQuery,
    mut ask: impl FnMut(String) -> Ask,
) -> Result<QueryReply, String>
where
    Ask: Future<Output = Result<(Vec<Vec<Value>>, QueryStatus), String>>,
{
    let (mut rows, mut status) = ask(compiled.sql.clone()).await?;
    if compiled.searches && !rows.is_empty() {
        let (others, counted) = ask(other_captures(&rows)?).await?;
        add_missing(&mut status, &counted);
        rows = with_captures(rows, &others)?;
    }
    Ok(QueryReply {
        mode: compiled.mode,
        target_url: compiled.target_url.clone(),
        results: rows
            .into_iter()
            .map(hit_from_row)
            .collect::<Result<_, _>>()?,
        status,
    })
}

fn add_missing(status: &mut QueryStatus, counted: &QueryStatus) {
    if let (
        QueryStatus::Holders {
            expected,
            missing,
            handing_over,
            unconfirmed_segments,
            different_indexers,
            moving,
            unchecked_versions,
            damaged,
            captures,
            ..
        },
        QueryStatus::Holders {
            missing: more,
            handing_over: other,
            unconfirmed_segments: uncertain,
            different_indexers: different,
            moving: also_moving,
            unchecked_versions: unchecked,
            damaged: other_damage,
            captures: additional,
            ..
        },
    ) = (status, counted)
    {
        *handing_over = (*handing_over).max(*other);
        *unconfirmed_segments |= *uncertain;
        *different_indexers |= *different;
        *moving |= *also_moving;
        *unchecked_versions |= *unchecked;
        if damaged.is_none() {
            damaged.clone_from(other_damage);
        }
        let awaiting = captures
            .archived
            .saturating_sub(captures.ready)
            .max(additional.archived.saturating_sub(additional.ready));
        captures.archived = captures.archived.max(additional.archived);
        captures.ready = captures.archived - awaiting;
        for site in more {
            if !missing.contains(site) {
                missing.push(site.clone());
                *expected += 1;
            }
        }
    }
}

fn other_captures(found: &[Vec<Value>]) -> Result<String, String> {
    let mut urls = Vec::new();
    let mut ids = Vec::new();
    for row in found {
        let [Value::Text(url), _, _, _, _, _, Value::Text(id)] = row.as_slice() else {
            return Err("unexpected search result".to_owned());
        };
        urls.push(sql_string(url));
        ids.push(sql_string(id));
    }
    Ok(format!(
        "SELECT url, count(*) FROM captures \
        WHERE url IN ({}) AND capture_id NOT IN ({}) GROUP BY url",
        urls.join(", "),
        ids.join(", ")
    ))
}

fn with_captures(found: Vec<Vec<Value>>, others: &[Vec<Value>]) -> Result<Vec<Vec<Value>>, String> {
    found
        .into_iter()
        .map(|mut row| {
            let url = row.first();
            let other = others.iter().find(|other| other.first() == url);
            let captures = match other.and_then(|other| other.get(1)) {
                Some(Value::Integer(count)) => count + 1,
                Some(_) => return Err("unexpected capture count".to_owned()),
                None => 1,
            };
            row.pop();
            row.insert(5, Value::Integer(captures));
            Ok(row)
        })
        .collect()
}

fn hit_from_row(row: Vec<Value>) -> Result<QueryHit, String> {
    let [url, site, title, format, observed_at, captures, snippet]: [Value; 7] = row
        .try_into()
        .map_err(|_| "unexpected query column count".to_owned())?;
    Ok(QueryHit {
        url: require_text(url, "url")?,
        site: require_text(site, "site")?,
        title: optional_text(title, "title")?.and_then(clean_text),
        format: optional_text(format, "format")?.unwrap_or_else(|| "unparsed".to_owned()),
        observed_at: require_text(observed_at, "observed_at")?,
        captures: require_u64(captures, "captures")?,
        snippet: optional_text(snippet, "snippet")?.and_then(clean_text),
    })
}

fn require_text(value: Value, name: &str) -> Result<String, String> {
    match value {
        Value::Text(text) => Ok(text),
        _ => Err(format!("unexpected {name} value in query result")),
    }
}

fn optional_text(value: Value, name: &str) -> Result<Option<String>, String> {
    match value {
        Value::Null => Ok(None),
        Value::Text(text) => Ok(Some(text)),
        _ => Err(format!("unexpected {name} value in query result")),
    }
}

fn require_u64(value: Value, name: &str) -> Result<u64, String> {
    match value {
        Value::Integer(number) => {
            u64::try_from(number).map_err(|_| format!("negative {name} value in query result"))
        }
        _ => Err(format!("unexpected {name} value in query result")),
    }
}

fn clean_text(text: String) -> Option<String> {
    let collapsed = text.split_whitespace().collect::<Vec<_>>().join(" ");
    (!collapsed.is_empty()).then_some(collapsed)
}

fn is_navigation_candidate(trimmed: &str) -> bool {
    !trimmed.chars().any(char::is_whitespace)
        && !trimmed.contains('"')
        && !trimmed.contains('*')
        && !has_filter_prefix(trimmed)
}

fn has_filter_prefix(token: &str) -> bool {
    strip_prefix_ascii(token, "site:").is_some()
        || strip_prefix_ascii(token, "page:").is_some()
        || strip_prefix_ascii(token, "pattern:").is_some()
}

fn strip_prefix_ascii<'a>(value: &'a str, prefix: &str) -> Option<&'a str> {
    let head = value.get(..prefix.len())?;
    head.eq_ignore_ascii_case(prefix)
        .then(|| &value[prefix.len()..])
}

fn parse_explicit_http_url(raw: &str) -> Result<(String, String), String> {
    let url = Url::parse(raw).map_err(|_| "enter a valid web address".to_owned())?;
    if !url.username().is_empty() || url.password().is_some() {
        return Err("remove the user name and password from the address".to_owned());
    }
    let host = url
        .host_str()
        .ok_or_else(|| "enter a valid web address".to_owned())?;
    let site = owc_address::site(host).ok_or_else(|| "enter a valid web address".to_owned())?;
    let normal = owc_parse::normal_form(&url);
    Ok((normal.to_string(), site))
}

fn parse_scheme_optional_navigation(trimmed: &str) -> Option<(String, String)> {
    if trimmed.contains('\\') || trimmed.contains('@') {
        return None;
    }
    let url = Url::parse(&format!("https://{trimmed}")).ok()?;
    if !url.username().is_empty() || url.password().is_some() {
        return None;
    }
    let authority = trimmed.split(['/', '?', '#']).next().unwrap_or_default();
    let accepted = match url.host()? {
        Host::Ipv4(_) => {
            let host_part = authority.split(':').next().unwrap_or_default();
            host_part.parse::<Ipv4Addr>().is_ok()
        }
        Host::Ipv6(_) => authority.starts_with('['),
        Host::Domain("localhost") => trimmed.contains(':') || trimmed.contains('/'),
        Host::Domain(domain) => {
            let domain = domain.trim_end_matches('.');
            if !domain.contains('.') {
                false
            } else {
                let labels: Vec<&str> = domain.split('.').collect();
                let valid_labels = labels.iter().all(|label| {
                    !label.is_empty()
                        && !label.starts_with('-')
                        && !label.ends_with('-')
                        && label
                            .bytes()
                            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
                });
                let last = labels.last().copied().unwrap_or_default();
                let valid_tld =
                    last.len() >= 2 && last.bytes().all(|byte| byte.is_ascii_alphabetic());
                if !valid_labels || !valid_tld {
                    false
                } else {
                    let has_path = trimmed.contains('/');
                    let has_port = authority.contains(':') || url.port().is_some();
                    if !has_path && !has_port && labels.len() == 2 {
                        !COMMON_FILE_EXTENSIONS.contains(&last.to_ascii_lowercase().as_str())
                    } else {
                        true
                    }
                }
            }
        }
    };
    if !accepted {
        return None;
    }
    let host = url.host_str()?;
    let site = owc_address::site(host)?;
    let normal = owc_parse::normal_form(&url);
    Some((normal.to_string(), site))
}

enum Token {
    Word(String),
    Quoted(String),
}

fn tokenise(input: &str) -> Vec<Token> {
    let mut tokens = Vec::new();
    let mut chars = input.chars().peekable();
    while let Some(&ch) = chars.peek() {
        if ch.is_whitespace() {
            chars.next();
            continue;
        }
        if ch == '"' {
            chars.next();
            let mut phrase = String::new();
            for next in chars.by_ref() {
                if next == '"' {
                    break;
                }
                phrase.push(next);
            }
            if !phrase.trim().is_empty() {
                tokens.push(Token::Quoted(phrase));
            }
        } else {
            let mut word = String::new();
            while let Some(&next) = chars.peek() {
                if next.is_whitespace() {
                    break;
                }
                word.push(next);
                chars.next();
            }
            if !word.is_empty() {
                tokens.push(Token::Word(word));
            }
        }
    }
    tokens
}

fn parse_search(input: &str) -> Result<ParsedQuery, String> {
    let mut sites = Vec::new();
    let mut pages = Vec::new();
    let mut patterns = Vec::new();
    let mut terms = Vec::new();
    for token in tokenise(input) {
        match token {
            Token::Quoted(phrase) => terms.push(format!("\"{phrase}\"")),
            Token::Word(word) => {
                if let Some(value) = strip_prefix_ascii(&word, "site:") {
                    sites.push(parse_site_filter(value)?);
                } else if let Some(value) = strip_prefix_ascii(&word, "page:") {
                    pages.push(parse_page_filter(value)?);
                } else if let Some(value) = strip_prefix_ascii(&word, "pattern:") {
                    let pattern = Pattern::parse(value).map_err(|error| error.to_string())?;
                    patterns.push(pattern);
                } else {
                    terms.push(word);
                }
            }
        }
    }
    if terms.is_empty() {
        if sites.is_empty() && pages.is_empty() && patterns.is_empty() {
            return Err("enter a URL or query terms".to_owned());
        }
    } else {
        Search::parse(&terms.join(" "))?;
    }
    Ok(ParsedQuery::Search {
        sites,
        pages,
        patterns,
        terms,
    })
}

fn parse_site_filter(raw: &str) -> Result<String, String> {
    let rest = match split_scheme(raw) {
        Some((scheme, rest))
            if scheme.eq_ignore_ascii_case("http") || scheme.eq_ignore_ascii_case("https") =>
        {
            rest
        }
        Some(_) => return Err("site: only supports http and https addresses".to_owned()),
        None => raw,
    };
    let authority = rest.split(['/', '?', '#']).next().unwrap_or_default();
    if authority.is_empty()
        || authority.contains('@')
        || authority.contains('\\')
        || authority.contains('*')
    {
        return Err("site: expects a valid host name or site".to_owned());
    }
    let url = Url::parse(&format!("https://{authority}"))
        .map_err(|_| "site: expects a valid host name or site".to_owned())?;
    if !url.username().is_empty() || url.password().is_some() {
        return Err("site: expects a valid host name or site".to_owned());
    }
    let host = url
        .host_str()
        .ok_or_else(|| "site: expects a valid host name or site".to_owned())?;
    owc_address::site(host).ok_or_else(|| "site: expects a valid host name or site".to_owned())
}

fn parse_page_filter(raw: &str) -> Result<PageFilter, String> {
    if raw.is_empty() || raw.contains('\\') {
        return Err("page: expects a valid web address".to_owned());
    }
    let (url, explicit_scheme) = match split_scheme(raw) {
        Some((scheme, _))
            if scheme.eq_ignore_ascii_case("http") || scheme.eq_ignore_ascii_case("https") =>
        {
            (
                Url::parse(raw).map_err(|_| "page: expects a valid web address".to_owned())?,
                true,
            )
        }
        Some(_) => return Err("page: only supports http and https addresses".to_owned()),
        None => (
            Url::parse(&format!("https://{raw}"))
                .map_err(|_| "page: expects a valid web address".to_owned())?,
            false,
        ),
    };
    if !url.username().is_empty() || url.password().is_some() {
        return Err("remove the user name and password from the address".to_owned());
    }
    let host = url
        .host_str()
        .ok_or_else(|| "page: expects a valid web address".to_owned())?;
    owc_address::site(host).ok_or_else(|| "page: expects a valid web address".to_owned())?;
    let normal = owc_parse::normal_form(&url);
    Ok(PageFilter {
        url: normal.to_string(),
        explicit_scheme,
    })
}

fn sql_string(value: &str) -> String {
    format!("'{}'", value.replace('\'', "''"))
}

fn escape_like_literal(value: &str) -> String {
    let mut escaped = String::with_capacity(value.len());
    for ch in value.chars() {
        match ch {
            '\\' | '%' | '_' => {
                escaped.push('\\');
                escaped.push(ch);
            }
            other => escaped.push(other),
        }
    }
    escaped
}

fn escape_like_wildcard(value: &str) -> String {
    let mut escaped = String::with_capacity(value.len());
    for ch in value.chars() {
        match ch {
            '\\' | '%' | '_' => {
                escaped.push('\\');
                escaped.push(ch);
            }
            '*' => escaped.push('%'),
            other => escaped.push(other),
        }
    }
    escaped
}

fn http_variant(url: &str) -> String {
    format!("http://{}", url.strip_prefix("https://").unwrap_or(url))
}

fn url_predicate(column: &str, url: &str, explicit_scheme: bool) -> String {
    if explicit_scheme {
        format!("{column} = {}", sql_string(url))
    } else {
        format!(
            "({column} = {} OR {column} = {})",
            sql_string(url),
            sql_string(&http_variant(url))
        )
    }
}

fn dedup_strings(values: impl IntoIterator<Item = String>) -> Vec<String> {
    let mut unique = Vec::new();
    for value in values {
        if !unique.contains(&value) {
            unique.push(value);
        }
    }
    unique
}

fn sql_equals_or_in(column: &str, values: &[String]) -> Option<String> {
    match values {
        [] => None,
        [single] => Some(format!("{column} = {}", sql_string(single))),
        many => {
            let list = many
                .iter()
                .map(|value| sql_string(value))
                .collect::<Vec<_>>()
                .join(", ");
            Some(format!("{column} IN ({list})"))
        }
    }
}

fn pages_predicate(column: &str, pages: &[PageFilter]) -> Option<String> {
    let urls = dedup_strings(pages.iter().flat_map(|page| {
        let http = (!page.explicit_scheme).then(|| http_variant(&page.url));
        std::iter::once(page.url.clone()).chain(http)
    }));
    sql_equals_or_in(column, &urls)
}

fn join_or(predicates: Vec<String>) -> Option<String> {
    let mut unique = dedup_strings(predicates);
    match unique.len() {
        0 => None,
        1 => unique.pop(),
        _ => Some(format!("({})", unique.join(" OR "))),
    }
}

fn page_pattern_predicate(pattern: &Pattern) -> String {
    let host = host_predicate("host", pattern);
    match pattern.single_site() {
        Some(site) => format!("(site = {} AND {host})", sql_string(&site)),
        None => host,
    }
}

fn capture_pattern_predicate(pattern: &Pattern) -> String {
    let mut parts = Vec::new();
    if let Some(site) = pattern.single_site() {
        parts.push(format!("c.site = {}", sql_string(&site)));
    }
    parts.push(host_predicate("c.host", pattern));
    if let Some(pq_pred) = pattern_path_query_predicate("c", pattern) {
        parts.push(pq_pred);
    }
    if parts.len() == 1 {
        parts.pop().unwrap()
    } else {
        format!("({})", parts.join(" AND "))
    }
}

fn host_predicate(column: &str, pattern: &Pattern) -> String {
    let host = pattern.host();
    if pattern.any_subdomain() {
        let suffix = format!("%.{}", escape_like_literal(host));
        format!(
            "({column} = {} OR {column} LIKE {} ESCAPE '\\')",
            sql_string(host),
            sql_string(&suffix)
        )
    } else {
        format!("{column} = {}", sql_string(host))
    }
}

fn pattern_path_query_predicate(alias: &str, pattern: &Pattern) -> Option<String> {
    let pq = pattern.path_and_query();
    if pq == "/*" {
        return None;
    }
    if !pq.contains('*') && !pq.contains('?') {
        return Some(format!(
            "{alias}.path = {} AND {alias}.query IS NULL",
            sql_string(pq)
        ));
    }
    if let Some(prefix) = pq.strip_suffix('*')
        && !prefix.contains('*')
        && !prefix.contains('?')
    {
        let like = format!("{}%", escape_like_literal(prefix));
        return Some(format!(
            "{alias}.path LIKE {} ESCAPE '\\'",
            sql_string(&like)
        ));
    }
    if let Some((path, query)) = pq.split_once('?')
        && !path.contains('*')
        && !query.contains('?')
    {
        let query_pred = if query.contains('*') {
            format!(
                "{alias}.query LIKE {} ESCAPE '\\'",
                sql_string(&escape_like_wildcard(query))
            )
        } else {
            format!("{alias}.query = {}", sql_string(query))
        };
        return Some(format!(
            "{alias}.path = {} AND {alias}.query IS NOT NULL AND {query_pred}",
            sql_string(path)
        ));
    }
    Some(format!(
        "(CASE WHEN {alias}.query IS NULL THEN {alias}.path ELSE concat({alias}.path, '?', {alias}.query) END) LIKE {} ESCAPE '\\'",
        sql_string(&escape_like_wildcard(pq))
    ))
}

fn compile_navigation(url: &str, site: &str, explicit_scheme: bool, limit: u32) -> String {
    let site_pred = format!("c.site = {}", sql_string(site));
    let url_pred = url_predicate("c.url", url, explicit_scheme);
    format!(
        "WITH matched AS (\
            SELECT c.url, c.site, c.capture_id, c.format, c.observed_at, c.flagged, \
            row_number() OVER (PARTITION BY c.url ORDER BY c.observed_at DESC, c.capture_id) AS latest, \
            row_number() OVER (PARTITION BY c.url ORDER BY CASE WHEN NOT c.flagged THEN 0 ELSE 1 END, c.observed_at DESC, c.capture_id) AS preferred \
            FROM captures c \
            WHERE {site_pred} AND {url_pred}\
        ), \
        counts AS (\
            SELECT url, count(*) AS captures \
            FROM matched \
            GROUP BY url\
        ), \
        titles AS (\
            SELECT d.capture_id, d.text AS title, \
            row_number() OVER (PARTITION BY d.capture_id ORDER BY d.node_index) AS first_title \
            FROM dom d \
            JOIN captures c USING (capture_id) \
            WHERE {site_pred} AND {url_pred} AND d.kind = 'element' AND d.name = 'title'\
        ) \
        SELECT latest.url, latest.site, t.title, COALESCE(latest.format, 'unparsed') AS format, \
        latest.observed_at, counts.captures, CAST(NULL AS VARCHAR) AS snippet \
        FROM matched latest \
        JOIN counts ON counts.url = latest.url \
        JOIN matched preferred ON preferred.url = latest.url AND preferred.preferred = 1 \
        LEFT JOIN titles t ON t.capture_id = preferred.capture_id AND NOT preferred.flagged AND t.first_title = 1 \
        WHERE latest.latest = 1 \
        ORDER BY CASE WHEN latest.url LIKE 'https://%' THEN 0 ELSE 1 END, latest.observed_at DESC, latest.url ASC \
        LIMIT {limit}"
    )
}

fn compile_filters(
    sites: &[String],
    pages: &[PageFilter],
    patterns: &[Pattern],
    limit: u32,
) -> String {
    let unique_sites = dedup_strings(sites.iter().cloned());
    let page_preds: Vec<String> = [
        sql_equals_or_in("site", &unique_sites),
        pages_predicate("url", pages),
        join_or(patterns.iter().map(page_pattern_predicate).collect()),
    ]
    .into_iter()
    .flatten()
    .collect();
    let capture_preds: Vec<String> = [
        sql_equals_or_in("c.site", &unique_sites),
        pages_predicate("c.url", pages),
        join_or(patterns.iter().map(capture_pattern_predicate).collect()),
    ]
    .into_iter()
    .flatten()
    .collect();
    let pages_where = join_where(&page_preds);
    let captures_where = join_where(&capture_preds);
    let joined = capture_preds.join(" AND ");
    format!(
        "WITH current_pages AS (\
            SELECT url, host, site, capture_id, observed_at \
            FROM pages{pages_where}\
        ), \
        matched AS (\
            SELECT c.capture_id, c.format \
            FROM captures c{captures_where}\
        ), \
        counts AS (\
            SELECT c.url, count(*) AS captures \
            FROM captures c{captures_where} \
            GROUP BY c.url\
        ), \
        titles AS (\
            SELECT d.capture_id, d.text AS title, \
            row_number() OVER (PARTITION BY d.capture_id ORDER BY d.node_index) AS first_title \
            FROM dom d \
            JOIN captures c USING (capture_id) \
            WHERE {joined} AND d.kind = 'element' AND d.name = 'title'\
        ) \
        SELECT p.url, p.site, t.title, COALESCE(m.format, 'unparsed') AS format, \
        p.observed_at, counts.captures, CAST(NULL AS VARCHAR) AS snippet \
        FROM current_pages p \
        JOIN matched m ON m.capture_id = p.capture_id \
        JOIN counts ON counts.url = p.url \
        LEFT JOIN titles t ON t.capture_id = p.capture_id AND t.first_title = 1 \
        ORDER BY p.observed_at DESC, p.url ASC \
        LIMIT {limit}"
    )
}

const PATH_AND_QUERY: &str = "substr(url, strpos(substr(url, 9), '/') + 8)";

fn search_pattern_predicate(pattern: &Pattern) -> String {
    let page = page_pattern_predicate(pattern);
    match pattern.path_and_query() {
        "/*" => page,
        path if path.contains('*') => format!(
            "({page} AND {PATH_AND_QUERY} LIKE {} ESCAPE '\\')",
            sql_string(&escape_like_wildcard(path))
        ),
        path => format!("({page} AND {PATH_AND_QUERY} = {})", sql_string(path)),
    }
}

fn compile_search(
    sites: &[String],
    pages: &[PageFilter],
    patterns: &[Pattern],
    terms: &[String],
    limit: u32,
) -> String {
    let filters: Vec<String> = [
        sql_equals_or_in("site", &dedup_strings(sites.iter().cloned())),
        pages_predicate("url", pages),
        join_or(patterns.iter().map(search_pattern_predicate).collect()),
    ]
    .into_iter()
    .flatten()
    .collect();
    format!(
        "SELECT url, site, title, format, observed_at, snippet, capture_id FROM search({}){} \
        ORDER BY score DESC LIMIT {limit}",
        sql_string(&terms.join(" ")),
        join_where(&filters)
    )
}

fn join_where(predicates: &[String]) -> String {
    if predicates.is_empty() {
        String::new()
    } else {
        format!(" WHERE {}", predicates.join(" AND "))
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;
    use std::sync::Arc;
    use std::sync::atomic::AtomicBool;

    use owc_query::{QueryLimits, ask, distributed};
    use owc_store::{
        CaptureRecord, Readers, Segment, Store, build_missing_rows, build_missing_text,
    };

    use super::*;

    #[test]
    fn navigation_detection_handles_schemes_bare_domains_ports_ips_and_file_extensions() {
        assert_eq!(
            parse_omnibox("https://Books.ToScrape.COM:443/catalogue/page-1.html?utm_source=x#top")
                .unwrap(),
            ParsedQuery::Navigation {
                url: "https://books.toscrape.com/catalogue/page-1.html".into(),
                site: "toscrape.com".into(),
                explicit_scheme: true,
            }
        );
        assert_eq!(
            parse_omnibox("http://small.co.uk:8080/item?b=2&a=1").unwrap(),
            ParsedQuery::Navigation {
                url: "http://small.co.uk:8080/item?a=1&b=2".into(),
                site: "small.co.uk".into(),
                explicit_scheme: true,
            }
        );
        assert_eq!(
            parse_omnibox("books.toscrape.com").unwrap(),
            ParsedQuery::Navigation {
                url: "https://books.toscrape.com/".into(),
                site: "toscrape.com".into(),
                explicit_scheme: false,
            }
        );
        assert_eq!(
            parse_omnibox("example.test").unwrap(),
            ParsedQuery::Navigation {
                url: "https://example.test/".into(),
                site: "example.test".into(),
                explicit_scheme: false,
            }
        );
        assert_eq!(
            parse_omnibox("example.com/terms.csv").unwrap(),
            ParsedQuery::Navigation {
                url: "https://example.com/terms.csv".into(),
                site: "example.com".into(),
                explicit_scheme: false,
            }
        );
        assert_eq!(
            parse_omnibox("localhost:8080/api").unwrap(),
            ParsedQuery::Navigation {
                url: "https://localhost:8080/api".into(),
                site: "localhost".into(),
                explicit_scheme: false,
            }
        );
        assert_eq!(
            parse_omnibox("127.0.0.1:8080/health").unwrap(),
            ParsedQuery::Navigation {
                url: "https://127.0.0.1:8080/health".into(),
                site: "127.0.0.1".into(),
                explicit_scheme: false,
            }
        );
        assert_eq!(
            parse_omnibox("[::1]:8080/").unwrap(),
            ParsedQuery::Navigation {
                url: "https://[::1]:8080/".into(),
                site: "::1".into(),
                explicit_scheme: false,
            }
        );

        for text_query in [
            "terms.csv",
            "index.html",
            "report.pdf",
            "schema.json",
            "localhost",
            "2026",
            "v1.2",
            "a.b",
            "user@example.com",
            "light",
        ] {
            assert_eq!(
                parse_omnibox(text_query).unwrap(),
                ParsedQuery::Search {
                    sites: vec![],
                    pages: vec![],
                    patterns: vec![],
                    terms: vec![text_query.to_owned()],
                },
                "{text_query}"
            );
        }
    }

    #[test]
    fn parse_search_handles_filters_quotes_and_rejects_invalid_inputs() {
        let parsed = parse_omnibox(
            r#"SITE:https://books.toscrape.com/foo page:small.co.uk/item?b=2&a=1 PATTERN:*.big.test/guide/* "light in the attic" poetry"#,
        )
        .unwrap();
        assert_eq!(
            parsed,
            ParsedQuery::Search {
                sites: vec!["toscrape.com".into()],
                pages: vec![PageFilter {
                    url: "https://small.co.uk/item?a=1&b=2".into(),
                    explicit_scheme: false,
                }],
                patterns: vec![Pattern::parse("*.big.test/guide/*").unwrap()],
                terms: vec!["\"light in the attic\"".into(), "poetry".into()],
            }
        );

        assert_eq!(
            parse_omnibox(r#""""#).unwrap_err(),
            "enter a URL or query terms"
        );
        assert_eq!(
            parse_omnibox("   ").unwrap_err(),
            "enter a URL or query terms"
        );
        assert_eq!(
            parse_omnibox("ftp://example.com/file").unwrap_err(),
            "only http and https addresses are supported"
        );
        assert_eq!(
            parse_omnibox("https://user:secret@example.com/").unwrap_err(),
            "remove the user name and password from the address"
        );
        assert!(parse_omnibox("site:").is_err());
        assert!(parse_omnibox("site:ftp://example.com").is_err());
        assert!(parse_omnibox("page:").is_err());
        assert!(parse_omnibox("page:ftp://example.com/a").is_err());
        assert!(parse_omnibox("pattern:*books.toscrape.com/*").is_err());
        assert!(parse_omnibox("pattern:").is_err());

        assert_eq!(
            parse_omnibox(r#"site:example.com "unclosed phrase"#).unwrap(),
            ParsedQuery::Search {
                sites: vec!["example.com".into()],
                pages: vec![],
                patterns: vec![],
                terms: vec!["\"unclosed phrase\"".into()],
            }
        );
        assert_eq!(
            parse_omnibox(r#""site:example.com""#).unwrap(),
            ParsedQuery::Search {
                sites: vec![],
                pages: vec![],
                patterns: vec![],
                terms: vec!["\"site:example.com\"".into()],
            }
        );
    }

    #[test]
    fn a_quoted_phrase_stays_quoted_even_without_a_space() {
        for (input, expected) in [
            (r#""low-cost" fares"#, r#"search('"low-cost" fares')"#),
            ("low-cost", "search('low-cost')"),
        ] {
            let compiled = compile_omnibox(input, None).unwrap();
            assert!(compiled.sql.contains(expected), "{}", compiled.sql);
        }
    }

    #[tokio::test]
    async fn sites_missing_from_the_capture_counts_are_reported() {
        let compiled = compile_omnibox("terms", None).unwrap();
        let text = |text: &str| Value::Text(text.into());
        let hit = |site: &str| {
            vec![
                text(&format!("https://{site}/")),
                text(site),
                Value::Null,
                text("html"),
                text("time"),
                text("terms"),
                text(&format!("id of {site}")),
            ]
        };
        let status = |missing: &[&str]| QueryStatus::Holders {
            handing_over: 0,
            unconfirmed_segments: false,
            different_indexers: false,
            moving: false,
            unchecked_versions: false,
            damaged: None,
            expected: 1 + missing.len() as u64,
            answered: 1,
            missing: missing.iter().map(|&site| site.to_owned()).collect(),
            captures: Default::default(),
            holders: Default::default(),
        };
        let counts = vec![vec![text("https://b.test/"), Value::Integer(4)]];
        let mut answers = vec![
            (vec![hit("a.test"), hit("b.test")], status(&[])),
            (counts, status(&["a.test"])),
        ]
        .into_iter();
        let reply = answer(&compiled, |_| {
            std::future::ready(Ok(answers.next().unwrap()))
        })
        .await
        .unwrap();
        let captures: Vec<u64> = reply.results.iter().map(|hit| hit.captures).collect();
        assert_eq!(captures, [1, 5]);
        assert_eq!(reply.status, status(&["a.test"]));
        let mut counted = status(&[]);
        let QueryStatus::Holders { captures, .. } = &mut counted else {
            unreachable!()
        };
        captures.ready = 4;
        captures.archived = 6;
        let mut first = status(&[]);
        add_missing(&mut first, &counted);
        assert!(!first.is_complete());
        assert!(first.to_string().contains("2 awaiting indexing"));
    }

    #[tokio::test]
    async fn compiled_sql_preserves_named_site_routing_and_distributes_cleanly() {
        let limits = QueryLimits::of_this_machine().unwrap();
        for (input, expected_sites) in [
            ("books.toscrape.com", Some(vec!["toscrape.com"])),
            ("https://small.co.uk/about", Some(vec!["small.co.uk"])),
            ("site:books.toscrape.com", Some(vec!["toscrape.com"])),
            (
                "site:books.toscrape.com site:small.co.uk",
                Some(vec!["toscrape.com", "small.co.uk"]),
            ),
            (
                r#"site:books.toscrape.com "light in the attic""#,
                Some(vec!["toscrape.com"]),
            ),
            ("page:small.co.uk/item?id=1", Some(vec!["small.co.uk"])),
            (
                "page:books.toscrape.com/a page:small.co.uk/b",
                Some(vec!["toscrape.com", "small.co.uk"]),
            ),
            ("pattern:*.big.test/guide/* guide", Some(vec!["big.test"])),
            (
                "pattern:*.big.test/guide/* pattern:*.small.co.uk/docs/*",
                Some(vec!["big.test", "small.co.uk"]),
            ),
            (
                "site:small.co.uk pattern:*.co.uk/docs/*",
                Some(vec!["small.co.uk"]),
            ),
            (
                "site:books.toscrape.com site:small.co.uk page:small.co.uk/item?id=1",
                Some(vec!["small.co.uk"]),
            ),
            ("light in the attic", None),
            ("pattern:*.co.uk/*", None),
            ("pattern:*.big.test/guide/* pattern:*.co.uk/*", None),
        ] {
            let compiled = compile_omnibox(input, Some(25)).unwrap();
            let question = distributed::question(&compiled.sql, limits)
                .await
                .unwrap_or_else(|error| panic!("{input}: {error}\n{}", compiled.sql));
            let sites = question.sites().await;
            let expected = expected_sites.map(|names| {
                names
                    .into_iter()
                    .map(str::to_owned)
                    .collect::<BTreeSet<_>>()
            });
            assert_eq!(sites, expected, "{input}\n{}", compiled.sql);
            let distributed = question
                .distribute()
                .unwrap_or_else(|error| panic!("{input}: {error}\n{}", compiled.sql));
            assert!(
                !distributed.fragments.is_empty(),
                "{input} had no fragments"
            );
        }

        let multi_page =
            compile_omnibox("page:https://books.toscrape.com/a page:small.co.uk/b", None).unwrap();
        let multi_page_q = distributed::question(&multi_page.sql, limits)
            .await
            .unwrap();
        assert_eq!(
            multi_page_q.site_targets().await,
            Some(std::collections::BTreeMap::from([
                (
                    "small.co.uk".to_owned(),
                    distributed::SiteScope::Urls(BTreeSet::from([
                        "http://small.co.uk/b".to_owned(),
                        "https://small.co.uk/b".to_owned(),
                    ])),
                ),
                (
                    "toscrape.com".to_owned(),
                    distributed::SiteScope::Urls(BTreeSet::from([
                        "https://books.toscrape.com/a".to_owned(),
                    ])),
                ),
            ]))
        );
    }

    #[tokio::test]
    async fn compiled_sql_executes_against_real_tables_across_formats_and_special_chars() {
        let dir = tempfile::tempdir().unwrap();
        crate::network::Network::new(None)
            .unwrap()
            .initialise(dir.path())
            .unwrap();
        let mut store = Store::open(dir.path()).unwrap();

        let record_page = |store: &mut Store,
                           site: &str,
                           url: &str,
                           at: i64,
                           format: &str,
                           status: u16,
                           body: &[u8]| {
            let mut record = CaptureRecord::new(url, at, "qtest");
            record.http_status = Some(status);
            if status >= 400 {
                record.flag = Some("http_error".into());
            }
            record.format = Some(format.into());
            store
                .record_response(&Segment::from_key(site), record, Some(body), Some(body))
                .unwrap();
        };

        record_page(
            &mut store,
            "books.test",
            "https://books.test/",
            1_000,
            "html",
            200,
            b"<html><head><title>  Book   Store  </title></head><body><h1>A Light in the Attic</h1><p>100% O'Reilly_edition \\ slash</p></body></html>",
        );
        record_page(
            &mut store,
            "books.test",
            "https://books.test/",
            2_000,
            "html",
            500,
            b"<html><head><title>Error</title></head><body>Server error</body></html>",
        );
        record_page(
            &mut store,
            "books.test",
            "http://books.test/",
            1_500,
            "html",
            200,
            b"<html><head><title>HTTP Home</title></head><body>Plain HTTP</body></html>",
        );
        record_page(
            &mut store,
            "books.test",
            "https://books.test/only-failed",
            3_000,
            "html",
            404,
            b"<html><head><title>Not Found</title></head><body>Missing</body></html>",
        );
        record_page(
            &mut store,
            "books.test",
            "https://api.books.test/catalog.json",
            4_000,
            "json",
            200,
            br#"{"book":"A Light in the Attic","price":51.77}"#,
        );
        record_page(
            &mut store,
            "data.test",
            "https://data.test/terms.csv",
            5_000,
            "csv",
            200,
            b"name,notes\nAttic,Light in the Attic\n",
        );
        drop(store);

        let readers = Readers::new();
        let running = AtomicBool::new(false);
        build_missing_rows(dir.path(), &running).unwrap();
        build_missing_text(dir.path(), &readers, &running).unwrap();
        let limits = QueryLimits::of_this_machine().unwrap();
        let run = |input: &str| {
            let dir = dir.path().to_path_buf();
            let readers = Arc::clone(&readers);
            let input = input.to_owned();
            async move {
                let compiled = compile_omnibox(&input, None).unwrap();
                answer(&compiled, |sql| {
                    let (dir, readers) = (dir.clone(), Arc::clone(&readers));
                    async move {
                        let mut answer = ask(&dir, &sql, limits, &readers).await?;
                        let mut rows = Vec::new();
                        while let Some(batch) = answer.next_rows().await {
                            rows.extend(batch?);
                        }
                        Ok((rows, QueryStatus::Local))
                    }
                })
                .await
                .unwrap()
            }
        };

        let store_page = run("store").await;
        assert_eq!(store_page.results.len(), 1);
        assert_eq!(store_page.results[0].captures, 2);

        let bare = run("books.test").await;
        assert_eq!(bare.mode, QueryMode::Navigation);
        assert_eq!(bare.target_url.as_deref(), Some("https://books.test/"));
        assert_eq!(bare.results.len(), 2);
        assert_eq!(bare.results[0].url, "https://books.test/");
        assert_eq!(bare.results[0].title.as_deref(), Some("Book Store"));
        assert_eq!(bare.results[0].captures, 2);
        assert_eq!(bare.results[1].url, "http://books.test/");

        let failed_nav = run("https://books.test/only-failed").await;
        assert_eq!(failed_nav.mode, QueryMode::Navigation);
        assert_eq!(failed_nav.results.len(), 1);
        assert_eq!(failed_nav.results[0].captures, 1);
        assert_eq!(failed_nav.results[0].title, None);

        let missing_nav = run("https://books.test/never-captured").await;
        assert_eq!(missing_nav.mode, QueryMode::Navigation);
        assert_eq!(
            missing_nav.target_url.as_deref(),
            Some("https://books.test/never-captured")
        );
        assert!(missing_nav.results.is_empty());

        let search_all = run(r#""light in the attic""#).await;
        assert_eq!(search_all.mode, QueryMode::Search);
        assert_eq!(search_all.results.len(), 3);
        let formats: BTreeSet<&str> = search_all
            .results
            .iter()
            .map(|hit| hit.format.as_str())
            .collect();
        assert_eq!(formats, BTreeSet::from(["csv", "json", "html"]));
        assert!(search_all.results.iter().all(|hit| hit.snippet.is_some()));

        let csv_name = run("terms.csv").await;
        assert_eq!(csv_name.mode, QueryMode::Search);
        assert_eq!(csv_name.results.len(), 1);
        assert_eq!(csv_name.results[0].url, "https://data.test/terms.csv");

        let escaped = run(r#"100% O'Reilly_edition \ slash"#).await;
        assert_eq!(escaped.results.len(), 1);
        assert_eq!(escaped.results[0].url, "https://books.test/");

        let not_wildcard = run("1000").await;
        assert!(not_wildcard.results.is_empty());

        for (input, expected) in [
            ("pattern:*.books.test/catalog* attic", 1),
            ("pattern:*.books.test/catalog.json attic", 1),
            ("pattern:*.books.test/other* attic", 0),
            ("pattern:data.test/* pattern:api.books.test/*.json attic", 2),
        ] {
            assert_eq!(run(input).await.results.len(), expected, "{input}");
        }
        assert!(parse_omnibox("site:books.test &").is_err());

        let site_only = run("site:api.books.test").await;
        assert_eq!(site_only.results.len(), 3);

        let multi_site = run("site:books.test site:data.test").await;
        let multi_site_urls: BTreeSet<&str> = multi_site
            .results
            .iter()
            .map(|hit| hit.url.as_str())
            .collect();
        assert_eq!(
            multi_site_urls,
            BTreeSet::from([
                "http://books.test/",
                "https://api.books.test/catalog.json",
                "https://books.test/",
                "https://data.test/terms.csv",
            ])
        );

        let multi_site_term = run("site:books.test site:data.test attic").await;
        let multi_site_term_urls: BTreeSet<&str> = multi_site_term
            .results
            .iter()
            .map(|hit| hit.url.as_str())
            .collect();
        assert_eq!(
            multi_site_term_urls,
            BTreeSet::from([
                "https://api.books.test/catalog.json",
                "https://books.test/",
                "https://data.test/terms.csv",
            ])
        );

        let multi_page = run("page:https://books.test/ page:data.test/terms.csv").await;
        let multi_page_urls: BTreeSet<&str> = multi_page
            .results
            .iter()
            .map(|hit| hit.url.as_str())
            .collect();
        assert_eq!(
            multi_page_urls,
            BTreeSet::from(["https://books.test/", "https://data.test/terms.csv"])
        );

        let pattern_sub = run("pattern:*.books.test/*.json").await;
        assert_eq!(pattern_sub.results.len(), 1);
        assert_eq!(
            pattern_sub.results[0].url,
            "https://api.books.test/catalog.json"
        );

        let multi_pattern = run("pattern:api.books.test/*.json pattern:data.test/*.csv").await;
        let multi_pattern_urls: BTreeSet<&str> = multi_pattern
            .results
            .iter()
            .map(|hit| hit.url.as_str())
            .collect();
        assert_eq!(
            multi_pattern_urls,
            BTreeSet::from([
                "https://api.books.test/catalog.json",
                "https://data.test/terms.csv",
            ])
        );

        let no_cross_pattern = run("pattern:books.test/terms.csv pattern:data.test/").await;
        assert!(no_cross_pattern.results.is_empty());

        let site_and_pattern = run("site:books.test pattern:*.books.test/*.json").await;
        assert_eq!(site_and_pattern.results.len(), 1);
        assert_eq!(
            site_and_pattern.results[0].url,
            "https://api.books.test/catalog.json"
        );

        let disjoint_site_and_page = run("site:books.test page:data.test/terms.csv").await;
        assert!(disjoint_site_and_page.results.is_empty());
    }
}
