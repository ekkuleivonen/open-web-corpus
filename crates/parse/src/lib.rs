pub const PARSER_VERSION: u32 = 2;

pub mod characters;
pub mod csv;
pub mod dom;
pub mod format;
pub mod json;
pub mod links;
pub mod normal;
mod parsed;
pub mod process;
pub mod script_json;
mod wire;

pub use characters::{Characters, characters};
pub use csv::{CsvRow, csv_rows, tsv_rows};
pub use dom::{Dom, Node, NodeKind};
pub use format::{Format, format, media_type_essence};
pub use json::{JsonKind, JsonRow, is_json, json_rows};
pub use links::{LinkKind, LinkRow, links, refresh_address, resolve};
pub use normal::normal_form;
pub use parsed::{ParseError, Rows, parse};
pub use process::{ParseLimits, ParseProgram};
pub use script_json::script_json_rows;
