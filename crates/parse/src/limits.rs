#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Limits {
    pub rows: usize,
    pub text_bytes: usize,
    pub depth: usize,
}

pub const LIMITS: Limits = Limits {
    rows: 1_000_000,
    text_bytes: 64 << 20,
    depth: 256,
};
