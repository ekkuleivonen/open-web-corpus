use libtest_mimic::{Arguments, Trial};
use owc_parse::process::PARSE_ARGUMENT;
use owc_parse::{Format, ParseError, ParseLimits, ParseProgram};
use url::Url;

fn main() {
    if std::env::args().nth(1).as_deref() == Some(PARSE_ARGUMENT) {
        panic!("a parser made to crash");
    }
    let test = Trial::test(
        "a_crashing_parse_is_reported_and_the_next_one_parses",
        || {
            a_crashing_parse_is_reported_and_the_next_one_parses();
            Ok(())
        },
    );
    libtest_mimic::run(&Arguments::from_args(), vec![test]).exit();
}

fn a_crashing_parse_is_reported_and_the_next_one_parses() {
    let page = Url::parse("http://example.com/").unwrap();
    let document = b"<a href=/next>next</a>";
    let crashing = ParseProgram::new(std::env::current_exe().unwrap(), ParseLimits::default());
    assert_eq!(
        crashing.parse(document, Format::Html, None, &page).unwrap(),
        Err(ParseError::Crashed)
    );
    let parsing = ParseProgram::new(env!("CARGO_BIN_EXE_owc-parse"), ParseLimits::default());
    let rows = parsing
        .parse(document, Format::Html, None, &page)
        .unwrap()
        .unwrap();
    assert_eq!(rows.links.len(), 1);
}
