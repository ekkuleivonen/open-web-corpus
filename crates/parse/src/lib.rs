pub const PARSER_VERSION: u32 = 2;

pub mod characters;
pub mod csv;
pub mod dom;
pub mod format;
pub mod json;
pub mod limits;
pub mod links;
pub mod normal;
pub mod script_json;

pub use characters::{Characters, characters};
pub use csv::{CsvRow, csv_rows, tsv_rows};
pub use dom::{Dom, Node, NodeKind};
pub use format::{Format, format, media_type_essence};
pub use json::{JsonKind, JsonOutcome, JsonRow, is_json, json_rows};
pub use limits::{LIMITS, Limits};
pub use links::{LinkKind, LinkRow, links, refresh_address, resolve};
pub use normal::normal_form;
pub use script_json::{ScriptJsonOutcome, script_json_rows};
