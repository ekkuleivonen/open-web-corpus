use std::io::{self, Write};

use flate2::write::MultiGzDecoder;

pub const MAX_BODY: u64 = 24 << 20;

pub fn is_gzip<'a>(headers: impl Iterator<Item = &'a [u8]>) -> bool {
    let mut codings = headers
        .flat_map(|value| value.split(|&byte| byte == b','))
        .map(<[u8]>::trim_ascii)
        .filter(|value| !value.is_empty() && !value.eq_ignore_ascii_case(b"identity"));
    matches!((codings.next(), codings.next()), (Some(only), None)
        if only.eq_ignore_ascii_case(b"gzip") || only.eq_ignore_ascii_case(b"x-gzip"))
}

struct Document {
    bytes: Vec<u8>,
    limit: u64,
}

impl Write for Document {
    fn write(&mut self, chunk: &[u8]) -> io::Result<usize> {
        if self.bytes.len() as u64 + chunk.len() as u64 > self.limit {
            return Err(io::ErrorKind::FileTooLarge.into());
        }
        self.bytes.write(chunk)
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

pub struct Gzip(MultiGzDecoder<Document>);

impl Gzip {
    pub fn new(limit: u64) -> Self {
        Self(MultiGzDecoder::new(Document {
            bytes: Vec::new(),
            limit,
        }))
    }

    pub fn push(&mut self, chunk: &[u8]) -> io::Result<()> {
        self.0.write_all(chunk)?;
        self.0.flush()
    }

    pub fn document(&self) -> &[u8] {
        &self.0.get_ref().bytes
    }

    pub fn finish(self) -> io::Result<Vec<u8>> {
        Ok(self.0.finish()?.bytes)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use flate2::{Compression, write::GzEncoder};

    #[test]
    fn the_document_limit_covers_all_members_even_when_the_response_arrives_in_pieces() {
        let mut body = Vec::new();
        for text in ["first", "second"] {
            let mut member = GzEncoder::new(&mut body, Compression::fast());
            member.write_all(text.as_bytes()).unwrap();
            member.finish().unwrap();
        }
        let decode = |limit, chunk| {
            let mut decoder = Gzip::new(limit);
            for part in body.chunks(chunk) {
                decoder.push(part)?;
            }
            decoder.finish()
        };
        for chunk in [1, body.len()] {
            assert_eq!(decode(11, chunk).unwrap(), b"firstsecond");
            assert_eq!(
                decode(10, chunk).unwrap_err().kind(),
                io::ErrorKind::FileTooLarge
            );
        }
    }
}
