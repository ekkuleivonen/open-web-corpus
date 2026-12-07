use std::fs::File;
use std::io::{self, Write};
use std::path::Path;

use arrow_buffer::Buffer;
use arrow_ipc::reader::StreamDecoder;
use arrow_ipc::writer::StreamWriter;

use crate::rows::{Row, SCHEMA, from_batch, to_batch};

pub trait Durable: Write {
    fn make_durable(&mut self) -> io::Result<()>;
}

impl Durable for File {
    fn make_durable(&mut self) -> io::Result<()> {
        self.sync_data()
    }
}

pub struct OpenFile<W: Durable> {
    writer: StreamWriter<W>,
    broken: bool,
}

impl<W: Durable> OpenFile<W> {
    pub fn start(target: W) -> io::Result<OpenFile<W>> {
        let mut writer = StreamWriter::try_new(target, &SCHEMA).map_err(io::Error::other)?;
        writer.flush().map_err(io::Error::other)?;
        writer.get_mut().make_durable()?;
        Ok(OpenFile {
            writer,
            broken: false,
        })
    }

    pub fn append(&mut self, rows: &[Row]) -> io::Result<()> {
        if self.broken {
            return Err(io::Error::other(
                "an earlier write failed: the store must be opened again",
            ));
        }
        let written = to_batch(rows)
            .and_then(|batch| self.writer.write(&batch))
            .and_then(|()| self.writer.flush())
            .map_err(io::Error::other)
            .and_then(|()| self.writer.get_mut().make_durable());
        if written.is_err() {
            self.broken = true;
        }
        written
    }

    pub fn finish(mut self) -> io::Result<()> {
        if self.broken {
            return Err(io::Error::other("an earlier write failed"));
        }
        self.writer.finish().map_err(io::Error::other)?;
        self.writer.get_mut().make_durable()
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Ending {
    Whole,
    Finished,
    CutShort,
    Damaged(String),
}

pub struct Contents {
    pub batches: Vec<Vec<Row>>,
    pub ending: Ending,
}

impl Contents {
    pub fn rows(self) -> Vec<Row> {
        self.batches.into_iter().flatten().collect()
    }
}

const CONTINUATION: [u8; 4] = [0xff; 4];

fn complete_message_at(bytes: &[u8], at: usize) -> Option<usize> {
    let rest = bytes.get(at..)?;
    if rest.get(..4)? != CONTINUATION {
        return None;
    }
    let size = u32::from_le_bytes(rest.get(4..8)?.try_into().ok()?) as usize;
    let message = arrow_ipc::root_as_message(rest.get(8..8 + size)?).ok()?;
    let length = usize::try_from(message.bodyLength())
        .ok()?
        .checked_add(8 + size)?;
    (size > 0 && length <= rest.len()).then_some(length)
}

fn cut_or_damaged(bytes: &[u8], at: usize) -> Ending {
    if bytes.ends_with(&END_OF_STREAM) && bytes.len() - END_OF_STREAM.len() > at {
        return Ending::Damaged(format!(
            "the message at byte {at} is broken in a file that was finished"
        ));
    }
    let later = ((at + 1).next_multiple_of(8)..bytes.len())
        .step_by(8)
        .find(|&start| complete_message_at(bytes, start).is_some());
    match later {
        Some(start) => Ending::Damaged(format!(
            "the message at byte {at} is broken, and another follows at byte {start}"
        )),
        None => Ending::CutShort,
    }
}

fn split_messages(bytes: &[u8]) -> (Vec<&[u8]>, Ending) {
    let mut messages = Vec::new();
    let mut at = 0;
    loop {
        let rest = &bytes[at..];
        if rest.is_empty() {
            return (messages, Ending::Whole);
        }
        if rest.len() >= 8 && rest[..4] == CONTINUATION && rest[4..8] == [0; 4] {
            let after_end = (rest[8..].is_empty()).then_some(Ending::Whole);
            return (
                messages,
                after_end.unwrap_or_else(|| {
                    Ending::Damaged(format!("bytes follow the end of the stream at byte {at}"))
                }),
            );
        }
        match complete_message_at(bytes, at) {
            Some(length) => {
                messages.push(&rest[..length]);
                at += length;
            }
            None => return (messages, cut_or_damaged(bytes, at)),
        }
    }
}

const END_OF_STREAM: [u8; 8] = [0xff, 0xff, 0xff, 0xff, 0, 0, 0, 0];

fn as_the_store_writes(batches: &[Vec<Row>]) -> io::Result<Vec<u8>> {
    let mut writer = StreamWriter::try_new(Vec::new(), &SCHEMA).map_err(io::Error::other)?;
    for rows in batches {
        writer
            .write(&to_batch(rows).map_err(io::Error::other)?)
            .map_err(io::Error::other)?;
    }
    writer.flush().map_err(io::Error::other)?;
    Ok(writer.get_ref().clone())
}

pub fn read_open_file(path: &Path) -> io::Result<Contents> {
    let bytes = std::fs::read(path)?;
    let (messages, _) = split_messages(&bytes);
    let mut decoder = StreamDecoder::new();
    let mut schema_read = false;
    let mut batches = Vec::new();
    for (index, message) in messages.iter().enumerate() {
        let mut buffer = Buffer::from(message.to_vec());
        match decoder
            .decode(&mut buffer)
            .map(|batch| batch.as_ref().map(from_batch))
        {
            Ok(None) if index == 0 => schema_read = true,
            Ok(Some(Some(rows))) if index > 0 => batches.push(rows),
            _ => break,
        }
    }
    let written = as_the_store_writes(&batches)?;
    let ending = if !schema_read {
        if written.starts_with(&bytes) {
            Ending::CutShort
        } else {
            cut_or_damaged(&bytes, 0)
        }
    } else if !bytes.starts_with(&written) {
        Ending::Damaged(format!(
            "{} is not laid out the way the store writes it",
            path.display()
        ))
    } else {
        let rest = &bytes[written.len()..];
        if rest.is_empty() {
            Ending::Whole
        } else if rest == END_OF_STREAM {
            Ending::Finished
        } else if rest.starts_with(&END_OF_STREAM) {
            Ending::Damaged(format!("{} has bytes after its end", path.display()))
        } else {
            cut_or_damaged(&bytes, written.len())
        }
    };
    Ok(Contents { batches, ending })
}

#[cfg(test)]
mod tests {
    use super::*;

    struct FailsAfter {
        bytes_left: usize,
        written: Vec<u8>,
    }

    impl Write for FailsAfter {
        fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
            if bytes.len() > self.bytes_left {
                return Err(io::Error::new(io::ErrorKind::StorageFull, "disk full"));
            }
            self.bytes_left -= bytes.len();
            self.written.extend_from_slice(bytes);
            Ok(bytes.len())
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    impl Durable for FailsAfter {
        fn make_durable(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    fn row(sequence: u64, size: usize) -> Row {
        Row {
            part: "example.com/".to_owned(),
            sequence,
            capture_id: [1; 32],
            record: vec![2; 10],
            signature: [3; 64],
            document: Some(vec![b'a'; size]),
        }
    }

    #[test]
    fn after_a_failed_write_nothing_more_is_written() {
        let mut open = OpenFile::start(FailsAfter {
            bytes_left: 4096,
            written: Vec::new(),
        })
        .unwrap();
        open.append(&[row(1, 10)]).unwrap();
        assert!(open.append(&[row(2, 5000)]).is_err());
        open.writer.get_mut().bytes_left = usize::MAX;
        let before = open.writer.get_ref().written.len();
        assert!(open.append(&[row(3, 10)]).is_err());
        assert_eq!(open.writer.get_ref().written.len(), before);
    }
}
