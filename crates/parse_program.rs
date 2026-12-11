use std::path::PathBuf;

use owc_parse::{ParseLimits, ParseProgram};

pub fn parse_program_path() -> PathBuf {
    let name = format!("owc-parse{}", std::env::consts::EXE_SUFFIX);
    std::env::current_exe()
        .unwrap()
        .ancestors()
        .map(|directory| directory.join(&name))
        .find(|path| path.is_file())
        .expect("owc-parse is built beside the tests, as make test builds it")
}

pub fn parse_program(limits: ParseLimits) -> ParseProgram {
    ParseProgram::new(parse_program_path(), limits)
}
