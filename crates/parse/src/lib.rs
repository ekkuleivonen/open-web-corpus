pub const PARSER_VERSION: u32 = 7;

pub mod characters;
pub mod csv;
pub mod dom;
pub mod format;
pub mod json;
pub mod links;
pub mod normal;
mod parsed;
mod script_json;
mod text;
mod visible;

pub use characters::{Characters, characters};
pub use csv::CsvRow;
pub use dom::{Dom, Node, NodeKind};
pub use format::{Format, format, media_type_essence};
pub use json::{JsonKind, JsonRow, is_json};
pub use links::{LinkKind, LinkRow, links, refresh_address, resolve};
pub use normal::normal_form;
pub use parsed::{
    PageText, ParseError, ParseLimits, Rows, page_text, parse, parse_links, parse_until,
    parse_with_limits,
};
pub use text::{SNIFFED_BYTES, is_binary_type, is_text};
pub use visible::{hides_text, is_hidden_style, title, visible_text};
