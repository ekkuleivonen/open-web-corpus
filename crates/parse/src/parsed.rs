use minicbor::{Decode, Encode};
use url::Url;

use crate::{
    CsvRow, Dom, Format, JsonRow, LinkRow, characters, csv_rows, dom, json_rows, links,
    script_json_rows, tsv_rows,
};

#[derive(Clone, Debug, Default, PartialEq, Eq, Encode, Decode)]
pub struct Rows {
    #[n(0)]
    pub dom: Option<Dom>,
    #[n(1)]
    pub links: Vec<LinkRow>,
    #[n(2)]
    pub json: Vec<JsonRow>,
    #[n(3)]
    pub csv: Vec<CsvRow>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Encode, Decode)]
pub enum ParseError {
    #[n(0)]
    TimedOut,
    #[n(1)]
    MemoryExceeded,
    #[n(2)]
    Crashed,
    #[n(3)]
    Malformed,
}

impl ParseError {
    pub fn as_str(self) -> &'static str {
        match self {
            ParseError::TimedOut => "parse_timed_out",
            ParseError::MemoryExceeded => "parse_memory_exceeded",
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
    let characters = characters(document, format, content_type);
    let tree = match format {
        Format::Html => dom::html(&characters),
        Format::Xml => dom::xml(&characters).ok_or(ParseError::Malformed)?,
        Format::Json => {
            let json = json_rows(&characters.text, 0).ok_or(ParseError::Malformed)?;
            return Ok(Rows {
                json,
                ..Rows::default()
            });
        }
        Format::Csv | Format::Tsv => {
            let read = if format == Format::Csv {
                csv_rows
            } else {
                tsv_rows
            };
            let csv = read(&characters.text).ok_or(ParseError::Malformed)?;
            return Ok(Rows {
                csv,
                ..Rows::default()
            });
        }
        Format::Unparsed => return Ok(Rows::default()),
    };
    Ok(Rows {
        links: links(&tree, page),
        json: script_json_rows(&tree),
        dom: Some(tree),
        csv: Vec::new(),
    })
}
