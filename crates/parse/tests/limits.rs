use owc_parse::{
    Characters, JsonOutcome, Limits, ScriptJsonOutcome, csv_rows, dom, json_rows, script_json_rows,
    tsv_rows,
};

const NO_LIMITS: Limits = Limits {
    rows: usize::MAX,
    text_bytes: usize::MAX,
    depth: usize::MAX,
    attributes_or_cells: usize::MAX,
};

struct Random(u64);

impl Random {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }
    fn below(&mut self, n: usize) -> usize {
        (self.next() % n as u64) as usize
    }
    fn text(&mut self, pieces: &[&str], most: usize) -> String {
        let count = self.below(most);
        (0..count)
            .map(|_| pieces[self.below(pieces.len())])
            .collect()
    }
}

#[test]
fn csv_and_tsv_limits_agree_with_the_unlimited_answer() {
    let pieces = [
        "a", "é", "日", "😀", ",", ",", "\"", "\"\"", "\n", "\r", "\r\n", "\t", " ",
    ];
    let mut random = Random(0x9E3779B97F4A7C15);
    let mut kept = 0;
    for round in 0..300_000 {
        let text = random.text(&pieces, 14);
        let read = if round % 2 == 0 { csv_rows } else { tsv_rows };
        let full = read(&text, &NO_LIMITS);
        let (rows, bytes, cells) = match &full {
            Some(rows) => (
                rows.len(),
                rows.iter()
                    .map(|row| row.raw.len() + row.cells.iter().map(String::len).sum::<usize>())
                    .sum::<usize>(),
                rows.iter().map(|row| row.cells.len()).max().unwrap_or(0),
            ),
            None => (0, 0, 0),
        };
        for _ in 0..4 {
            let limits = Limits {
                rows: random.below(rows + 3),
                text_bytes: random.below(bytes + 4),
                depth: 0,
                attributes_or_cells: random.below(cells + 3),
            };
            let got = read(&text, &limits);
            let expected = full.clone().filter(|_| {
                limits.rows >= rows
                    && limits.text_bytes >= bytes
                    && limits.attributes_or_cells >= cells
            });
            assert_eq!(got, expected, "{text:?} {limits:?}");
            kept += usize::from(got.is_some());
        }
    }
    assert!(kept > 10_000, "{kept}");
}

#[test]
fn json_limits_agree_with_the_unlimited_answer() {
    let pieces = [
        "{",
        "}",
        "[",
        "]",
        ",",
        ":",
        "\"a\"",
        "\"é\"",
        "\"\\ud800\"",
        "\"😀\\n\"",
        "1",
        "-0.5e3",
        "true",
        "null",
        " ",
        "\n",
        "\"k\":",
        "[]",
        "{}",
        "\"",
        "x",
    ];
    let mut random = Random(0xD1B54A32D192ED03);
    let (mut made, mut over) = (0, 0);
    for _ in 0..300_000 {
        let text = random.text(&pieces, 12);
        let first = random.below(5);
        let full = json_rows(&text, first, &NO_LIMITS);
        for _ in 0..4 {
            let (rows, bytes) = match &full {
                JsonOutcome::Rows(rows) => (
                    rows.len(),
                    rows.iter().map(|row| row.text_bytes()).sum::<usize>(),
                ),
                _ => (0, 0),
            };
            let limits = Limits {
                rows: random.below(rows + 3),
                text_bytes: random.below(bytes + 4),
                depth: 0,
                attributes_or_cells: usize::MAX,
            };
            let got = json_rows(&text, first, &limits);
            match &full {
                JsonOutcome::NotJson => assert_eq!(got, JsonOutcome::NotJson, "{text:?}"),
                JsonOutcome::OverLimit => unreachable!(),
                JsonOutcome::Rows(_) => {
                    if limits.rows >= rows && limits.text_bytes >= bytes {
                        assert_eq!(got, full, "{text:?} {limits:?}");
                        made += 1;
                    } else {
                        assert_eq!(got, JsonOutcome::OverLimit, "{text:?} {limits:?}");
                        over += 1;
                    }
                }
            }
        }
    }
    assert!(made > 5_000 && over > 5_000, "{made} {over}");
}

#[test]
fn dom_under_limits_is_refused_or_the_same_tree() {
    let html = [
        "<p>",
        "</p>",
        "<b>",
        "</b>",
        "<table>",
        "<td>",
        "<template>",
        "</template>",
        "é",
        "日😀",
        " ",
        "\r\n",
        "<!--x-->",
        "<a href='é' x=\"1\">",
        "<script>",
        "</script>",
        "<svg>",
        "</svg>",
        "<frameset>",
        "&amp;",
        "<",
        ">",
        "<noscript>",
        "</noscript>",
        "<select>",
        "<math><mi>",
    ];
    let xml = [
        "<a>",
        "</a>",
        "<b/>",
        "<p:c xmlns:p='u'>",
        "</p:c>",
        "é",
        "日😀",
        " ",
        "\r\n",
        "<!--x-->",
        "<![CDATA[x]]>",
        "<?pi d?>",
        "&amp;",
        "&#233;",
        "<d e='é' f=\"1\">",
        "</d>",
        "<",
        ">",
        "<!DOCTYPE a>",
        "<?xml version='1.0'?>",
        "xmlns='v'",
    ];
    let mut random = Random(0xA24BAED4963EE407);
    let (mut same, mut refused) = (0, 0);
    for round in 0..200_000 {
        let is_html = round % 2 == 0;
        let mut text = random.text(if is_html { &html } else { &xml }, 12);
        if !is_html {
            text = format!("<r>{text}</r>");
        }
        let characters = Characters {
            text,
            replaced: false,
            character_set: encoding_rs::UTF_8,
        };
        let read = if is_html { dom::html } else { dom::xml };
        let Some(full) = read(&characters, &NO_LIMITS) else {
            continue;
        };
        for node in &full.nodes {
            let _ = full.text_of(node.node_index);
        }
        let attributes = full
            .nodes
            .iter()
            .filter_map(|node| node.attributes.as_ref().map(Vec::len))
            .max()
            .unwrap_or(0);
        let limits = Limits {
            rows: random.below(full.nodes.len() * 2 + 2),
            text_bytes: random.below(characters.text.len() * 8 + 64),
            depth: random.below(12),
            attributes_or_cells: random.below(attributes * 2 + 2),
        };
        match read(&characters, &limits) {
            Some(got) => {
                assert_eq!(got, full, "{:?} {limits:?}", characters.text);
                same += 1;
            }
            None => refused += 1,
        }
    }
    assert!(same > 5_000 && refused > 5_000, "{same} {refused}");
}

#[test]
fn script_json_limits_agree_with_the_unlimited_answer() {
    let pieces = [
        "<script>[1]</script>",
        "<script>{\"a\":[\"é\",null]}</script>",
        "<script>x</script>",
        "<script>",
        "</script>",
        "[",
        "]",
        "{}",
        ",",
        "\"😀\"",
        "<template>",
        "</template>",
        "<svg>",
        "</svg>",
        "<p>",
    ];
    let mut random = Random(0x94D049BB133111EB);
    let (mut made, mut over) = (0, 0);
    for _ in 0..50_000 {
        let characters = Characters {
            text: random.text(&pieces, 10),
            replaced: false,
            character_set: encoding_rs::UTF_8,
        };
        let page = dom::html(&characters, &NO_LIMITS).unwrap();
        let ScriptJsonOutcome::Rows(full) = script_json_rows(&page, &NO_LIMITS) else {
            unreachable!()
        };
        let bytes: usize = full.iter().map(|row| row.text_bytes()).sum();
        for _ in 0..4 {
            let limits = Limits {
                rows: random.below(full.len() + 3),
                text_bytes: random.below(bytes + 4),
                depth: 0,
                attributes_or_cells: usize::MAX,
            };
            let got = script_json_rows(&page, &limits);
            if limits.rows >= full.len() && limits.text_bytes >= bytes {
                assert_eq!(
                    got,
                    ScriptJsonOutcome::Rows(full.clone()),
                    "{:?} {limits:?}",
                    characters.text
                );
                made += 1;
            } else {
                assert_eq!(
                    got,
                    ScriptJsonOutcome::OverLimit,
                    "{:?} {limits:?}",
                    characters.text
                );
                over += 1;
            }
        }
    }
    assert!(made > 5_000 && over > 5_000, "{made} {over}");
}
