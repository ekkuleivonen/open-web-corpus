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

type Record = fn(&mut Budget) -> Option<(Vec<String>, usize)>;

struct Budget<'a> {
    text: &'a str,
    start: usize,
    until: usize,
    left: usize,
    used: usize,
    most_cells: usize,
    cells_left: usize,
}

impl Budget<'_> {
    fn spend(&mut self, end: usize, bytes: usize) -> Option<()> {
        let total = end - self.start + self.used + bytes;
        if total > self.left {
            return None;
        }
        self.used += bytes;
        Some(())
    }

    fn room_for_a_cell(&self, cells: &[String]) -> Option<()> {
        (cells.len() < self.most_cells && cells.len() < self.cells_left).then_some(())
    }

    fn scan(&self, from: usize, stops: impl Fn(u8) -> bool) -> usize {
        self.text.as_bytes()[from..self.until]
            .iter()
            .position(|&byte| stops(byte))
            .map_or(self.until, |at| from + at)
    }

    fn plain(&mut self, from: usize, stops: impl Fn(u8) -> bool) -> Option<(String, usize)> {
        let end = self.scan(from, stops);
        self.spend(end, end - from)?;
        Some((self.text[from..end].to_owned(), end))
    }
}

fn rows(text: &str, limits: &Limits, record: Record) -> Option<Vec<CsvRow>> {
    let mut rows = Vec::new();
    let mut left = limits.text_bytes;
    let mut cells_left = limits.csv_cells;
    let mut start = 0;
    while start < text.len() {
        if rows.len() == limits.rows {
            return None;
        }
        let mut budget = Budget {
            text,
            start,
            until: text.len().min(start.saturating_add(left).saturating_add(1)),
            left,
            used: 0,
            most_cells: limits.attributes_or_cells,
            cells_left,
        };
        let (cells, end) = record(&mut budget)?;
        left -= end - start + budget.used;
        cells_left -= cells.len();
        rows.push(CsvRow {
            row_index: rows.len(),
            cells,
            raw: text[start..end].to_owned(),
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

fn tsv_record(budget: &mut Budget) -> Option<(Vec<String>, usize)> {
    let mut cells = Vec::new();
    let mut at = budget.start;
    loop {
        budget.room_for_a_cell(&cells)?;
        let (cell, end) = budget.plain(at, |byte| byte == b'\t' || is_line_ending(byte))?;
        cells.push(cell);
        match budget.text.as_bytes().get(end) {
            Some(b'\t') => at = end + 1,
            _ => return Some((cells, end)),
        }
    }
}

fn csv_record(budget: &mut Budget) -> Option<(Vec<String>, usize)> {
    let bytes = budget.text.as_bytes();
    let mut cells = Vec::new();
    let mut at = budget.start;
    loop {
        budget.room_for_a_cell(&cells)?;
        let (cell, after) = if at < budget.until && bytes[at] == b'"' {
            quoted_cell(budget, at + 1)?
        } else {
            budget.plain(at, |byte| {
                byte == b',' || byte == b'"' || is_line_ending(byte)
            })?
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

fn quoted_cell(budget: &mut Budget, from: usize) -> Option<(String, usize)> {
    let bytes = budget.text.as_bytes();
    let mut close = from;
    let mut doubled = 0;
    loop {
        close = budget.scan(close, |byte| byte == b'"');
        if close == budget.until {
            return None;
        }
        if close + 1 == budget.until || bytes[close + 1] != b'"' {
            break;
        }
        doubled += 1;
        close += 2;
    }
    budget.spend(close + 1, close - from - doubled)?;
    Some((budget.text[from..close].replace("\"\"", "\""), close + 1))
}

#[cfg(test)]
mod tests {
    use super::*;

    const NO_LIMITS: Limits = Limits {
        rows: usize::MAX,
        text_bytes: usize::MAX,
        json_rows: usize::MAX,
        json_text_bytes: usize::MAX,
        depth: usize::MAX,
        attributes_or_cells: usize::MAX,
        csv_cells: usize::MAX,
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
    fn a_document_gets_rows_only_when_its_text_fits_wherever_the_limit_falls() {
        for (reader, text, holds) in [
            (csv_rows as Reader, "a,\"b\"\"c\",\r\n\"d\ne\"\n,f", 24),
            (csv_rows, ",\"b\"", 5),
            (tsv_rows, "a\t\"b\"\r\n\tc\n", 12),
        ] {
            let read = |text_bytes| {
                reader(
                    text,
                    &Limits {
                        text_bytes,
                        ..NO_LIMITS
                    },
                )
            };
            assert!(read(holds).is_some(), "{text:?}");
            for text_bytes in 0..holds {
                assert_eq!(read(text_bytes), None, "{text:?} {text_bytes}");
            }
        }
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
