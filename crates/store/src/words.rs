use tantivy::tokenizer::{Token, TokenStream, Tokenizer};
use unicode_normalization::UnicodeNormalization;
use unicode_normalization::char::is_combining_mark;

const LONGEST_WORD: usize = 128;

#[derive(Clone)]
pub(crate) struct Words;

pub(crate) struct WordStream<'a> {
    text: &'a str,
    at: usize,
    position: usize,
    token: Token,
    pair: Option<Token>,
}

fn in_word(c: char) -> bool {
    c.is_alphanumeric() || is_combining_mark(c)
}

fn written_without_spaces(c: char) -> bool {
    matches!(c,
        '\u{0e00}'..='\u{0eff}'
        | '\u{1000}'..='\u{109f}'
        | '\u{1780}'..='\u{17ff}'
        | '\u{3005}'..='\u{3007}'
        | '\u{3040}'..='\u{30ff}'
        | '\u{31f0}'..='\u{31ff}'
        | '\u{3400}'..='\u{4dbf}'
        | '\u{4e00}'..='\u{9fff}'
        | '\u{f900}'..='\u{faff}'
        | '\u{ff66}'..='\u{ff9f}'
        | '\u{20000}'..='\u{3ffff}'
    )
}

fn normal(word: &str) -> String {
    if word.is_ascii() {
        word.to_ascii_lowercase()
    } else {
        word.nfkc().collect::<String>().to_lowercase()
    }
}

impl WordStream<'_> {
    fn character_end(&self, from: usize) -> Option<usize> {
        let mut chars = self.text[from..].char_indices();
        let (_, first) = chars.next()?;
        if !in_word(first) || !written_without_spaces(first) {
            return None;
        }
        Some(
            chars
                .find(|&(_, c)| !is_combining_mark(c))
                .map_or(self.text.len(), |(at, _)| from + at),
        )
    }

    fn word(&self, from: usize, to: usize, position_length: usize) -> Token {
        Token {
            offset_from: from,
            offset_to: to,
            position: self.position,
            text: normal(&self.text[from..to]),
            position_length,
        }
    }
}

impl TokenStream for WordStream<'_> {
    fn advance(&mut self) -> bool {
        if let Some(pair) = self.pair.take() {
            self.token = pair;
            return true;
        }
        loop {
            let rest = &self.text[self.at..];
            let Some(skipped) = rest.find(in_word) else {
                return false;
            };
            let from = self.at + skipped;
            self.position = self.position.wrapping_add(1);
            if let Some(to) = self.character_end(from) {
                self.token = self.word(from, to, 1);
                self.pair = self.character_end(to).map(|end| self.word(from, end, 2));
                self.at = to;
                return true;
            }
            let rest = &self.text[from..];
            let to = rest
                .find(|c| !in_word(c) || written_without_spaces(c))
                .map_or(self.text.len(), |length| from + length);
            self.at = to;
            if self.text[from..to].chars().nth(LONGEST_WORD).is_none() {
                self.token = self.word(from, to, 1);
                return true;
            }
        }
    }

    fn token(&self) -> &Token {
        &self.token
    }

    fn token_mut(&mut self) -> &mut Token {
        &mut self.token
    }
}

impl Tokenizer for Words {
    type TokenStream<'a> = WordStream<'a>;

    fn token_stream<'a>(&'a mut self, text: &'a str) -> WordStream<'a> {
        WordStream {
            text,
            at: 0,
            position: usize::MAX,
            token: Token::default(),
            pair: None,
        }
    }
}

pub(crate) fn has_too_long_word(text: &str) -> bool {
    text.split(|c| !in_word(c) || written_without_spaces(c))
        .any(|word| word.chars().nth(LONGEST_WORD).is_some())
}

pub(crate) fn asked(text: &str) -> Vec<Vec<(usize, String)>> {
    let mut tokens: Vec<Token> = Vec::new();
    Words
        .token_stream(text)
        .process(&mut |token| tokens.push(token.clone()));
    let covered = |at: usize| {
        tokens[at].position_length == 1
            && (tokens
                .get(at + 1)
                .is_some_and(|next| next.position == tokens[at].position)
                || at.checked_sub(1).is_some_and(|before| {
                    tokens[before].position_length == 2
                        && tokens[before].offset_to == tokens[at].offset_to
                }))
    };
    let mut runs: Vec<Vec<(usize, String)>> = Vec::new();
    let mut end = None;
    for token in (0..tokens.len())
        .filter(|&at| !covered(at))
        .map(|at| &tokens[at])
    {
        if end.is_none_or(|end| token.offset_from > end) {
            runs.push(Vec::new());
        }
        let run = runs.last_mut().unwrap();
        run.push((token.position, token.text.clone()));
        end = Some(token.offset_to);
    }
    runs
}

#[cfg(test)]
mod tests {
    use super::*;

    fn indexed(text: &str) -> Vec<(usize, String)> {
        let mut words = Vec::new();
        Words
            .token_stream(text)
            .process(&mut |token| words.push((token.position, token.text.clone())));
        words
    }

    fn words(expected: &[(usize, &str)]) -> Vec<(usize, String)> {
        expected.iter().map(|&(at, w)| (at, w.to_owned())).collect()
    }

    #[test]
    fn words_are_lowercased_and_written_one_way() {
        assert_eq!(
            indexed("The ＡＢＣ, Pa\u{308}a\u{308}! हिन्दी"),
            words(&[(0, "the"), (1, "abc"), (2, "pää"), (3, "हिन्दी")])
        );
    }

    #[test]
    fn a_long_cyrillic_word_is_kept_and_a_longer_run_leaves_a_gap() {
        let word = "водогрязеторфопарафинолечебница";
        let text = format!("{word} {} end", "x".repeat(LONGEST_WORD + 1));
        assert_eq!(indexed(&text), words(&[(0, word), (2, "end")]));
    }

    #[test]
    fn text_without_spaces_is_kept_as_characters_and_pairs() {
        assert_eq!(
            indexed("東京都 AI法"),
            words(&[
                (0, "東"),
                (0, "東京"),
                (1, "京"),
                (1, "京都"),
                (2, "都"),
                (3, "ai"),
                (4, "法"),
            ])
        );
        assert_eq!(indexed("ที่นี่")[0].1, "ที่");
    }

    #[test]
    fn a_question_uses_pairs_and_falls_back_to_one_character() {
        assert_eq!(
            asked("東京都AI法"),
            [words(&[(0, "東京"), (1, "京都"), (3, "ai"), (4, "法")])]
        );
        assert_eq!(asked("京"), [words(&[(0, "京")])]);
        assert_eq!(asked("a-b"), [words(&[(0, "a")]), words(&[(1, "b")])]);
    }
}
