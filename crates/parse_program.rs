use owc_parse::{ParseLimits, ParseProgram};

pub fn parse_program(limits: ParseLimits) -> ParseProgram {
    let name = format!("owc-parse{}", std::env::consts::EXE_SUFFIX);
    let path = std::env::current_exe()
        .unwrap()
        .ancestors()
        .map(|directory| directory.join(&name))
        .find(|path| path.is_file())
        .expect("owc-parse is built beside the tests, as make test builds it");
    ParseProgram::new(path, limits)
}
