use std::collections::HashSet;

pub const SUFFICIENT_COVERAGE: f64 = 0.95;

const LOADING_PHRASES: [&str; 36] = [
    "loading",
    "now loading",
    "loading content",
    "loading data",
    "retrieving data",
    "fetching data",
    "please wait",
    "ladataan",
    "laddar",
    "laster",
    "laster inn",
    "indlæser",
    "laden",
    "wird geladen",
    "lädt",
    "chargement",
    "chargement en cours",
    "cargando",
    "carregando",
    "caricamento",
    "caricamento in corso",
    "ładowanie",
    "загрузка",
    "завантаження",
    "bezig met laden",
    "yükleniyor",
    "جار التحميل",
    "جاري التحميل",
    "טוען",
    "読み込み中",
    "ロード中",
    "加载中",
    "載入中",
    "로딩 중",
    "로딩중",
    "불러오는 중",
];

pub fn is_placeholder(line: &str) -> bool {
    let said = line.trim().trim_end_matches(['.', '…']).trim_end();
    let words = said.split_whitespace().collect::<Vec<_>>().join(" ");
    LOADING_PHRASES.contains(&words.to_lowercase().as_str())
}

pub fn placeholders(text: &str) -> usize {
    text.lines().filter(|line| is_placeholder(line)).count()
}

fn is_single_char_script(ch: char) -> bool {
    matches!(
        ch,
        '\u{1100}'..='\u{11FF}'
            | '\u{0E00}'..='\u{0E7F}'
            | '\u{1000}'..='\u{109F}'
            | '\u{1780}'..='\u{17FF}'
            | '\u{3040}'..='\u{309F}'
            | '\u{30A0}'..='\u{30FF}'
            | '\u{3130}'..='\u{318F}'
            | '\u{31F0}'..='\u{31FF}'
            | '\u{3400}'..='\u{4DBF}'
            | '\u{4E00}'..='\u{9FFF}'
            | '\u{AC00}'..='\u{D7AF}'
            | '\u{F900}'..='\u{FAFF}'
            | '\u{FF66}'..='\u{FF9F}'
            | '\u{20000}'..='\u{323AF}'
    )
}

pub fn tokenize(text: &str) -> Vec<String> {
    let mut tokens = Vec::new();
    let mut current = String::new();
    for ch in text.chars() {
        if is_single_char_script(ch) {
            if !current.is_empty() {
                tokens.push(std::mem::take(&mut current));
            }
            tokens.push(ch.to_string());
        } else if ch.is_alphanumeric() {
            for lower in ch.to_lowercase() {
                current.push(lower);
            }
        } else if !current.is_empty() {
            tokens.push(std::mem::take(&mut current));
        }
    }
    if !current.is_empty() {
        tokens.push(current);
    }
    tokens
}

pub fn rendered_shingles(text: &str) -> HashSet<String> {
    let mut out = HashSet::new();
    for line in text.split('\n') {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let tokens = tokenize(trimmed);
        match tokens.len() {
            0 => {}
            1 => {
                out.insert(tokens[0].clone());
            }
            2 => {
                out.insert(format!("{} {}", tokens[0], tokens[1]));
            }
            _ => {
                for window in tokens.windows(3) {
                    out.insert(format!("{} {} {}", window[0], window[1], window[2]));
                }
            }
        }
    }
    out
}

fn push_http_shingles(text: &str, out: &mut HashSet<String>) {
    let tokens = tokenize(text);
    for token in &tokens {
        out.insert(token.clone());
    }
    for window in tokens.windows(2) {
        out.insert(format!("{} {}", window[0], window[1]));
    }
    for window in tokens.windows(3) {
        out.insert(format!("{} {} {}", window[0], window[1], window[2]));
    }
}

pub fn http_shingles(spaced: &str, glued: &str) -> HashSet<String> {
    let mut out = HashSet::new();
    push_http_shingles(spaced, &mut out);
    push_http_shingles(glued, &mut out);
    out
}

pub fn coverage(http: &HashSet<String>, rendered_text: &str) -> f64 {
    let rendered = rendered_shingles(rendered_text);
    if rendered.is_empty() {
        return 1.0;
    }
    let matched = rendered
        .iter()
        .filter(|shingle| http.contains(*shingle))
        .count();
    matched as f64 / rendered.len() as f64
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tokenizes_latin_cjk_japanese_korean_and_thai() {
        assert_eq!(tokenize("Hello, World! 42"), vec!["hello", "world", "42"]);
        assert_eq!(
            tokenize("東京タワー2026"),
            vec!["東", "京", "タ", "ワ", "ー", "2026"]
        );
        assert_eq!(tokenize("한글 test"), vec!["한", "글", "test"]);
        assert_eq!(tokenize("ไทยabc"), vec!["ไ", "ท", "ย", "abc"]);
    }

    #[test]
    fn a_placeholder_is_a_line_that_says_only_that_it_is_loading() {
        for line in [
            "Loading...",
            " retrieving   data... ",
            "Please wait…",
            "LOADING",
            "Wird geladen …",
            "読み込み中",
            "불러오는 중...",
        ] {
            assert!(is_placeholder(line), "{line}");
        }
        for line in [
            "",
            "...",
            "Loading dock",
            "Loading times fell by half.",
            "Data",
            "Please wait here for the bus",
        ] {
            assert!(!is_placeholder(line), "{line}");
        }
        assert_eq!(
            placeholders("Births today\nretrieving data...\nLoading\n5"),
            2
        );
    }

    #[test]
    fn identical_and_glued_text_reach_full_coverage() {
        let http = http_shingles(
            "Heading Title Co ok book with three words here",
            "Heading TitleCookbook with three words here",
        );
        let rendered = "Heading\nTitleCookbook with three words here";
        assert_eq!(coverage(&http, rendered), 1.0);
    }

    #[test]
    fn empty_rendered_text_returns_one() {
        let http = http_shingles("", "");
        assert_eq!(coverage(&http, "   \n\n  "), 1.0);
    }

    #[test]
    fn missing_spa_content_yields_low_coverage() {
        let http = http_shingles("Site Header", "Site Header");
        let rendered = "Site Header\nAlpha corpus guide describes distributed archiving in detail\nBeta specification covers verification and storage";
        let share = coverage(&http, rendered);
        assert!(share < 0.25, "share={share}");
    }

    #[test]
    fn short_lines_emit_one_or_two_token_shingles() {
        let shingles = rendered_shingles("Solo\nTwo Words\nOne Two Three Four");
        assert!(shingles.contains("solo"));
        assert!(shingles.contains("two words"));
        assert!(shingles.contains("one two three"));
        assert!(shingles.contains("two three four"));
        assert_eq!(shingles.len(), 4);
    }
}
