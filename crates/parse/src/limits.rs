#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Limits {
    pub rows: usize,
    pub text_bytes: usize,
    pub depth: usize,
}
