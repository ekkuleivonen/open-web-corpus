use crate::Limits;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CsvRow {
    pub row_index: usize,
    pub cells: Vec<String>,
    pub raw: String,
}

pub fn csv_rows(text: &str, limits: &Limits) -> Option<Vec<CsvRow>> {
    rows(text, limits, csv_record)
}

pub fn tsv_rows(text: &str, limits: &Limits) -> Option<Vec<CsvRow>> {
    rows(text, limits, tsv_record)
}

type Record = fn(&str, usize) -> Option<(Vec<String>, usize)>;

fn rows(text: &str, limits: &Limits, record: Record) -> Option<Vec<CsvRow>> {
    let mut rows = Vec::new();
    let mut text_bytes = 0;
    let mut start = 0;
    while start < text.len() {
        if rows.len() == limits.rows {
            return None;
        }
        let (cells, end) = record(text, start)?;
        let raw = &text[start..end];
        text_bytes += raw.len() + cells.iter().map(String::len).sum::<usize>();
        if text_bytes > limits.text_bytes {
            return None;
        }
        rows.push(CsvRow {
            row_index: rows.len(),
            cells,
            raw: raw.to_owned(),
        });
        start = after_line_ending(text.as_bytes(), end);
    }
    Some(rows)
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

fn tsv_record(text: &str, start: usize) -> Option<(Vec<String>, usize)> {
    let bytes = text.as_bytes();
    let end = bytes[start..]
        .iter()
        .position(|&byte| is_line_ending(byte))
        .map_or(text.len(), |at| start + at);
    let cells = text[start..end].split('\t').map(str::to_owned).collect();
    Some((cells, end))
}

fn csv_record(text: &str, start: usize) -> Option<(Vec<String>, usize)> {
    let bytes = text.as_bytes();
    let mut cells = Vec::new();
    let mut at = start;
    loop {
        let (cell, after) = if bytes.get(at) == Some(&b'"') {
            quoted_cell(text, at + 1)?
        } else {
            plain_cell(text, at)
        };
        cells.push(cell);
        match bytes.get(after) {
            Some(b',') => at = after + 1,
            Some(&byte) if is_line_ending(byte) => return Some((cells, after)),
            None => return Some((cells, after)),
            Some(_) => return None,
        }
    }
}

fn plain_cell(text: &str, start: usize) -> (String, usize) {
    let end = text.as_bytes()[start..]
        .iter()
        .position(|&byte| byte == b',' || byte == b'"' || is_line_ending(byte))
        .map_or(text.len(), |at| start + at);
    (text[start..end].to_owned(), end)
}

fn quoted_cell(text: &str, start: usize) -> Option<(String, usize)> {
    let bytes = text.as_bytes();
    let mut cell = String::new();
    let mut from = start;
    loop {
        let quote = from + bytes[from..].iter().position(|&byte| byte == b'"')?;
        cell.push_str(&text[from..quote]);
        if bytes.get(quote + 1) != Some(&b'"') {
            return Some((cell, quote + 1));
        }
        cell.push('"');
        from = quote + 2;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const NO_LIMITS: Limits = Limits {
        rows: usize::MAX,
        text_bytes: usize::MAX,
        depth: usize::MAX,
    };

    type Reader = fn(&str, &Limits) -> Option<Vec<CsvRow>>;

    fn read(read: Reader, text: &str) -> Option<Vec<(Vec<String>, String)>> {
        let rows = read(text, &NO_LIMITS)?;
        for (index, row) in rows.iter().enumerate() {
            assert_eq!(row.row_index, index);
            let again = read(&format!("{}\n", row.raw), &NO_LIMITS).unwrap();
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
