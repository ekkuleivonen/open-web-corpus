#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Limits {
    pub rows: usize,
    pub text_bytes: usize,
    pub json_rows: usize,
    pub json_text_bytes: usize,
    pub depth: usize,
    pub attributes_or_cells: usize,
    pub csv_cells: usize,
}

pub const LIMITS: Limits = Limits {
    rows: 1_000_000,
    text_bytes: 64 << 20,
    json_rows: 2_000_000,
    json_text_bytes: 128 << 20,
    depth: 512,
    attributes_or_cells: 100_000,
    csv_cells: 6_000_000,
};
