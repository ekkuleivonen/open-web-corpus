use owc_store::Link;

use crate::captures::hex;
use crate::column::Column;

pub const LINKS: &[Column<Link>] = &[
    Column::Text("capture_id", |l| Some(hex(&l.capture_id))),
    Column::Integer("node_index", |l| Some(l.node_index)),
    Column::Text("raw_href", |l| Some(l.raw_href.clone())),
    Column::Text("anchor_text", |l| l.anchor_text.clone()),
    Column::Text("target_url", |l| Some(l.target_url.clone())),
    Column::Text("target_host", |l| Some(l.target_host.clone())),
    Column::Text("fragment", |l| l.fragment.clone()),
];
