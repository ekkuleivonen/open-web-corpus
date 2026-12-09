use std::process::ExitCode;

use owc_parse::process::{Memory, memory, parse_document};

#[global_allocator]
static MEMORY: Memory = memory();

fn main() -> ExitCode {
    parse_document(&MEMORY)
}
