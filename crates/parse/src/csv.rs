use std::sync::atomic::{AtomicBool, Ordering};

use crate::{ParseError, ParseLimits};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CsvRow {
    pub row_index: usize,
    pub cells: Vec<String>,
    pub raw: String,
}

#[cfg(test)]
pub(crate) fn csv_rows(text: &str) -> Option<Vec<CsvRow>> {
    csv_rows_with_limits(text, &ParseLimits::UNLIMITED, None)
        .expect("parse without stop flag cannot be stopped")
        .ok()
}

#[cfg(test)]
pub(crate) fn tsv_rows(text: &str) -> Option<Vec<CsvRow>> {
    tsv_rows_with_limits(text, &ParseLimits::UNLIMITED, None)
        .expect("parse without stop flag cannot be stopped")
        .ok()
}

pub(crate) fn csv_rows_with_limits(
    text: &str,
    limits: &ParseLimits,
    stop: Option<&AtomicBool>,
) -> Option<Result<Vec<CsvRow>, ParseError>> {
    rows(text, csv_record, limits.csv_cells, stop)
}

pub(crate) fn tsv_rows_with_limits(
    text: &str,
    limits: &ParseLimits,
    stop: Option<&AtomicBool>,
) -> Option<Result<Vec<CsvRow>, ParseError>> {
    rows(text, tsv_record, limits.csv_cells, stop)
}

type Record = fn(&str, usize, usize) -> Result<(Vec<String>, usize), ParseError>;

fn rows(
    text: &str,
    record: Record,
    max_cells: usize,
    stop: Option<&AtomicBool>,
) -> Option<Result<Vec<CsvRow>, ParseError>> {
    let mut rows = Vec::new();
    let mut total_cells = 0;
    let mut start = 0;
    while start < text.len() {
        if rows.len() & 1023 == 0 && stop.is_some_and(|flag| flag.load(Ordering::Relaxed)) {
            return None;
        }
        let remaining = max_cells.saturating_sub(total_cells);
        let (cells, end) = match record(text, start, remaining) {
            Ok(parsed) => parsed,
            Err(error) => return Some(Err(error)),
        };
        total_cells += cells.len();
        rows.push(CsvRow {
            row_index: rows.len(),
            cells,
            raw: text[start..end].to_owned(),
        });
        start = after_line_ending(text.as_bytes(), end);
    }
    Some(Ok(rows))
}

fn after_line_ending(bytes: &[u8], end: usize) -> usize {
    match &bytes[end..] {
        [b'\r', b'\n', ..] => end + 2,
        [b'\r' | b'\n', ..] => end + 1,
        _ => end,
    }
}

fn is_line_ending(byte: u8) -> bool {
    matches!(byte, b'\r' | b'\n')
}

fn scan(text: &str, from: usize, stops: impl Fn(u8) -> bool) -> usize {
    text.as_bytes()[from..]
        .iter()
        .position(|&byte| stops(byte))
        .map_or(text.len(), |at| from + at)
}

fn tsv_record(
    text: &str,
    start: usize,
    remaining: usize,
) -> Result<(Vec<String>, usize), ParseError> {
    let mut cells = Vec::new();
    let mut at = start;
    loop {
        if cells.len() >= remaining {
            return Err(ParseError::LimitExceeded);
        }
        let end = scan(text, at, |byte| byte == b'\t' || is_line_ending(byte));
        cells.push(text[at..end].to_owned());
        match text.as_bytes().get(end) {
            Some(b'\t') => at = end + 1,
            _ => return Ok((cells, end)),
        }
    }
}

fn csv_record(
    text: &str,
    start: usize,
    remaining: usize,
) -> Result<(Vec<String>, usize), ParseError> {
    let bytes = text.as_bytes();
    let mut cells = Vec::new();
    let mut at = start;
    loop {
        if cells.len() >= remaining {
            return Err(ParseError::LimitExceeded);
        }
        let (cell, after) = if bytes.get(at) == Some(&b'"') {
            quoted_cell(text, at + 1).ok_or(ParseError::Malformed)?
        } else {
            let end = scan(text, at, |byte| {
                byte == b',' || byte == b'"' || is_line_ending(byte)
            });
            (text[at..end].to_owned(), end)
        };
        cells.push(cell);
        match bytes.get(after) {
            Some(b',') => at = after + 1,
            Some(&byte) if is_line_ending(byte) => return Ok((cells, after)),
            None => return Ok((cells, after)),
            Some(_) => return Err(ParseError::Malformed),
        }
    }
}

fn quoted_cell(text: &str, from: usize) -> Option<(String, usize)> {
    let bytes = text.as_bytes();
    let mut close = from;
    loop {
        close = scan(text, close, |byte| byte == b'"');
        if close == text.len() {
            return None;
        }
        if bytes.get(close + 1) != Some(&b'"') {
            break;
        }
        close += 2;
    }
    Some((text[from..close].replace("\"\"", "\""), close + 1))
}

#[cfg(test)]
mod tests {
    use super::*;

    type Reader = fn(&str) -> Option<Vec<CsvRow>>;

    fn read(read: Reader, text: &str) -> Option<Vec<(Vec<String>, String)>> {
        let rows = read(text)?;
        for (index, row) in rows.iter().enumerate() {
            assert_eq!(row.row_index, index);
            let again = read(&format!("{}\n", row.raw)).unwrap();
            assert_eq!(again.len(), 1, "{:?}", row.raw);
            assert_eq!(again[0].cells, row.cells, "{:?}", row.raw);
        }
        Some(rows.into_iter().map(|row| (row.cells, row.raw)).collect())
    }

    fn row(cells: &[&str], raw: &str) -> (Vec<String>, String) {
        (
            cells.iter().map(|cell| cell.to_string()).collect(),
            raw.to_owned(),
        )
    }

    #[test]
    fn each_kind_of_broken_quoting_refuses_the_whole_document() {
        for text in [
            "a,b\nc\"d,e\n",
            "a,b\ncd\",e\n",
            "a,b\n\"cd\"e,f\n",
            "a,b\n\"cd\" ,e\n",
            "a,b\n\"cd\"\"\n",
            "a,b\n\"cd,e\nf,g\n",
        ] {
            assert_eq!(read(csv_rows, text), None, "{text:?}");
        }
    }

    #[test]
    fn quotes_wrap_a_whole_cell_and_a_doubled_quote_is_one_quote() {
        assert_eq!(
            read(csv_rows, "\"a,b\",\"say \"\"hi\"\"\",\"\",c\n\"\"\"\""),
            Some(vec![
                row(
                    &["a,b", "say \"hi\"", "", "c"],
                    "\"a,b\",\"say \"\"hi\"\"\",\"\",c"
                ),
                row(&["\""], "\"\"\"\""),
            ])
        );
    }

    #[test]
    fn a_line_ending_inside_quotes_is_kept_as_written() {
        assert_eq!(
            read(csv_rows, "\"a\r\nb\",\"c\rd\ne\"\nf"),
            Some(vec![
                row(&["a\r\nb", "c\rd\ne"], "\"a\r\nb\",\"c\rd\ne\""),
                row(&["f"], "f"),
            ])
        );
    }

    #[test]
    fn a_record_ends_at_a_line_feed_a_carriage_return_or_both() {
        let expected = Some(vec![
            row(&["a"], "a"),
            row(&["b"], "b"),
            row(&["c"], "c"),
            row(&[""], ""),
            row(&[""], ""),
            row(&["d"], "d"),
        ]);
        assert_eq!(read(csv_rows, "a\nb\rc\r\n\n\rd"), expected);
        assert_eq!(read(tsv_rows, "a\nb\rc\r\n\n\rd"), expected);
    }

    #[test]
    fn only_a_line_ending_before_more_text_starts_another_record() {
        for reader in [csv_rows as Reader, tsv_rows] {
            assert_eq!(read(reader, ""), Some(vec![]));
            assert_eq!(read(reader, "a"), Some(vec![row(&["a"], "a")]));
            assert_eq!(read(reader, "a\r\n"), Some(vec![row(&["a"], "a")]));
            assert_eq!(
                read(reader, "a\n\n"),
                Some(vec![row(&["a"], "a"), row(&[""], "")])
            );
            assert_eq!(read(reader, "\n"), Some(vec![row(&[""], "")]));
        }
    }

    #[test]
    fn records_may_have_different_numbers_of_cells() {
        assert_eq!(
            read(csv_rows, "a,b,c\nd\n,\ne,"),
            Some(vec![
                row(&["a", "b", "c"], "a,b,c"),
                row(&["d"], "d"),
                row(&["", ""], ","),
                row(&["e", ""], "e,"),
            ])
        );
    }

    #[test]
    fn tsv_splits_on_tabs_and_has_no_quoting() {
        assert_eq!(
            read(tsv_rows, "\"a\tb\"\t\nc,d\t\"e\"\"f\n"),
            Some(vec![
                row(&["\"a", "b\"", ""], "\"a\tb\"\t"),
                row(&["c,d", "\"e\"\"f"], "c,d\t\"e\"\"f"),
            ])
        );
    }
}
