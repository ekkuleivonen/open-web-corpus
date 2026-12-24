use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::atomic::{AtomicBool, Ordering};

use url::Url;

use crate::visible::{spaced, title, visible_text};
use crate::{
    CsvRow, Dom, Format, JsonRow, LinkRow, characters, csv, dom, json, links, script_json,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ParseLimits {
    pub dom_nodes: usize,
    pub dom_depth: usize,
    pub dom_bytes: usize,
    pub element_attributes: usize,
    pub total_attributes: usize,
    pub json_values: usize,
    pub json_depth: usize,
    pub json_path_bytes: usize,
    pub csv_cells: usize,
}

#[cfg(test)]
impl ParseLimits {
    pub(crate) const UNLIMITED: ParseLimits = ParseLimits {
        dom_nodes: usize::MAX,
        dom_depth: usize::MAX,
        dom_bytes: usize::MAX,
        element_attributes: usize::MAX,
        total_attributes: usize::MAX,
        json_values: usize::MAX,
        json_depth: usize::MAX,
        json_path_bytes: usize::MAX,
        csv_cells: usize::MAX,
    };
}

impl Default for ParseLimits {
    fn default() -> ParseLimits {
        ParseLimits {
            dom_nodes: 2_000_000,
            dom_depth: 512,
            dom_bytes: 64 << 20,
            element_attributes: 2_048,
            total_attributes: 2_000_000,
            json_values: 2_500_000,
            json_depth: 512,
            json_path_bytes: 96 << 20,
            csv_cells: 4_000_000,
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Rows {
    pub dom: Option<Dom>,
    pub links: Vec<LinkRow>,
    pub json: Vec<JsonRow>,
    pub csv: Vec<CsvRow>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ParseError {
    LimitExceeded,
    Crashed,
    Malformed,
}

impl ParseError {
    pub fn as_str(self) -> &'static str {
        match self {
            ParseError::LimitExceeded => "parse_limit_exceeded",
            ParseError::Crashed => "parse_crashed",
            ParseError::Malformed => "document_malformed",
        }
    }
}

pub fn parse(
    document: &[u8],
    format: Format,
    content_type: Option<&str>,
    page: &Url,
) -> Result<Rows, ParseError> {
    parse_with_limits(document, format, content_type, page, ParseLimits::default())
}

pub fn parse_with_limits(
    document: &[u8],
    format: Format,
    content_type: Option<&str>,
    page: &Url,
    limits: ParseLimits,
) -> Result<Rows, ParseError> {
    parse_inner(document, format, content_type, page, limits, None)
        .expect("parse without stop flag cannot be stopped")
}

pub fn parse_until(
    document: &[u8],
    format: Format,
    content_type: Option<&str>,
    page: &Url,
    limits: ParseLimits,
    stop: &AtomicBool,
) -> Option<Result<Rows, ParseError>> {
    parse_inner(document, format, content_type, page, limits, Some(stop))
}

fn parse_tree(
    document: &[u8],
    format: Format,
    content_type: Option<&str>,
    limits: &ParseLimits,
    stop: Option<&AtomicBool>,
) -> Option<Result<Dom, ParseError>> {
    let characters = characters(document, format, content_type);
    match format {
        Format::Html => dom::html_with_limits(&characters, limits, stop),
        Format::Xml => dom::xml_with_limits(&characters, limits, stop),
        _ => unreachable!(),
    }
}

pub fn parse_links(
    document: &[u8],
    format: Format,
    content_type: Option<&str>,
    page: &Url,
    limits: ParseLimits,
    stop: Option<&AtomicBool>,
) -> Option<Result<Vec<LinkRow>, ParseError>> {
    if !matches!(format, Format::Html | Format::Xml) {
        return Some(Ok(Vec::new()));
    }
    if stop.is_some_and(|flag| flag.load(Ordering::Relaxed)) {
        return None;
    }
    match catch_unwind(AssertUnwindSafe(|| {
        let tree = match parse_tree(document, format, content_type, &limits, stop)? {
            Ok(tree) => tree,
            Err(error) => return Some(Err(error)),
        };
        if stop.is_some_and(|flag| flag.load(Ordering::Relaxed)) {
            return None;
        }
        Some(Ok(links(&tree, page)))
    })) {
        Ok(result) => result,
        Err(_) => Some(Err(ParseError::Crashed)),
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PageText {
    pub title: Option<String>,
    pub text: String,
}

pub fn page_text(
    document: &[u8],
    format: Format,
    content_type: Option<&str>,
    limits: ParseLimits,
    stop: &AtomicBool,
) -> Option<PageText> {
    let read = catch_unwind(AssertUnwindSafe(|| match format {
        Format::Html | Format::Xml => {
            let tree = parse_tree(document, format, content_type, &limits, Some(stop))?;
            Some(tree.map_or_else(
                |_| PageText::default(),
                |dom| PageText {
                    title: title(&dom),
                    text: visible_text(&dom),
                },
            ))
        }
        _ => Some(PageText {
            title: None,
            text: spaced(&characters(document, format, content_type).text),
        }),
    }));
    read.unwrap_or_else(|_| Some(PageText::default()))
}

fn parse_inner(
    document: &[u8],
    format: Format,
    content_type: Option<&str>,
    page: &Url,
    limits: ParseLimits,
    stop: Option<&AtomicBool>,
) -> Option<Result<Rows, ParseError>> {
    if stop.is_some_and(|flag| flag.load(Ordering::Relaxed)) {
        return None;
    }
    match catch_unwind(AssertUnwindSafe(|| {
        let tree = match format {
            Format::Html | Format::Xml => {
                match parse_tree(document, format, content_type, &limits, stop)? {
                    Ok(tree) => tree,
                    Err(error) => return Some(Err(error)),
                }
            }
            Format::Json => {
                let characters = characters(document, format, content_type);
                let json = json::json_rows_with_limits(&characters.text, 0, &limits, stop)?;
                return Some(json.map(|json| Rows {
                    json,
                    ..Rows::default()
                }));
            }
            Format::Csv | Format::Tsv => {
                let characters = characters(document, format, content_type);
                let csv = if format == Format::Csv {
                    csv::csv_rows_with_limits(&characters.text, &limits, stop)?
                } else {
                    csv::tsv_rows_with_limits(&characters.text, &limits, stop)?
                };
                return Some(csv.map(|csv| Rows {
                    csv,
                    ..Rows::default()
                }));
            }
            Format::Unparsed => return Some(Ok(Rows::default())),
        };
        if stop.is_some_and(|flag| flag.load(Ordering::Relaxed)) {
            return None;
        }
        let json = match script_json::script_json_rows_with_limits(&tree, &limits, stop)? {
            Ok(json) => json,
            Err(error) => return Some(Err(error)),
        };
        if stop.is_some_and(|flag| flag.load(Ordering::Relaxed)) {
            return None;
        }
        Some(Ok(Rows {
            links: links(&tree, page),
            json,
            dom: Some(tree),
            csv: Vec::new(),
        }))
    })) {
        Ok(result) => result,
        Err(_) => Some(Err(ParseError::Crashed)),
    }
}
