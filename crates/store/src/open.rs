use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::LazyLock;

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
        let written = rows
            .iter()
            .try_for_each(|row| {
                to_batch(std::slice::from_ref(row)).and_then(|batch| self.writer.write(&batch))
            })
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

const END_OF_STREAM: [u8; 8] = [0xff, 0xff, 0xff, 0xff, 0, 0, 0, 0];

static SCHEMA_MESSAGE: LazyLock<Vec<u8>> = LazyLock::new(|| {
    StreamWriter::try_new(Vec::new(), &SCHEMA)
        .and_then(|mut writer| {
            writer.flush()?;
            Ok(writer.get_ref().clone())
        })
        .expect("the schema of an open file can be written")
});

fn as_the_store_writes(rows: &[Row]) -> io::Result<Vec<u8>> {
    let mut writer = StreamWriter::try_new(Vec::new(), &SCHEMA).map_err(io::Error::other)?;
    writer
        .write(&to_batch(rows).map_err(io::Error::other)?)
        .map_err(io::Error::other)?;
    writer.flush().map_err(io::Error::other)?;
    Ok(writer.get_ref()[SCHEMA_MESSAGE.len()..].to_vec())
}

pub struct OpenReader {
    file: File,
    path: PathBuf,
    at: u64,
    end: u64,
    decoder: StreamDecoder,
    with_documents: bool,
    ending: Option<Ending>,
}

impl OpenReader {
    pub fn open(path: &Path, limit: Option<u64>, with_documents: bool) -> io::Result<OpenReader> {
        let mut file = File::open(path)?;
        let length = file.metadata()?.len();
        let end = limit.map_or(length, |limit| limit.min(length));
        let mut start = vec![0; SCHEMA_MESSAGE.len().min(end as usize)];
        file.read_exact(&mut start)?;
        let mut reader = OpenReader {
            file,
            path: path.to_owned(),
            at: 0,
            end,
            decoder: StreamDecoder::new(),
            with_documents,
            ending: None,
        };
        let schema = &*SCHEMA_MESSAGE;
        if start != schema[..start.len()] {
            reader.ending = Some(Ending::Damaged(format!(
                "{} does not start the way the store writes it",
                path.display()
            )));
            return Ok(reader);
        }
        if start.len() < schema.len() {
            reader.ending = Some(Ending::CutShort);
            return Ok(reader);
        }
        reader
            .decoder
            .decode(&mut Buffer::from(start))
            .map_err(io::Error::other)?;
        reader.at = schema.len() as u64;
        Ok(reader)
    }

    pub fn resume_at(&mut self, offset: u64) {
        if self.ending.is_none() && offset > self.at {
            self.at = offset.min(self.end);
        }
    }

    pub fn offset(&self) -> u64 {
        self.at
    }

    pub fn ending(&self) -> Option<&Ending> {
        self.ending.as_ref()
    }

    fn read_at(&mut self, at: u64, length: usize) -> io::Result<Vec<u8>> {
        let mut bytes = vec![0; length];
        self.file.seek(SeekFrom::Start(at))?;
        self.file.read_exact(&mut bytes)?;
        Ok(bytes)
    }

    fn broken_at(&mut self, at: u64) -> io::Result<Ending> {
        let rest = self.read_at(at, (self.end - at) as usize)?;
        Ok(cut_or_damaged(&rest, 0))
    }

    fn message(&mut self) -> io::Result<Option<Vec<u8>>> {
        let left = self.end - self.at;
        if left < 8 {
            return Ok(None);
        }
        let prefix = self.read_at(self.at, 8)?;
        if prefix[..4] != CONTINUATION {
            return Ok(None);
        }
        let size = u64::from(u32::from_le_bytes(
            prefix[4..8].try_into().expect("4 bytes"),
        ));
        if size == 0 || 8 + size > left {
            return Ok(None);
        }
        let header = self.read_at(self.at, (8 + size) as usize)?;
        let Some(length) = arrow_ipc::root_as_message(&header[8..])
            .ok()
            .and_then(|message| u64::try_from(message.bodyLength()).ok())
            .and_then(|body| body.checked_add(8 + size))
            .filter(|&length| length <= left)
        else {
            return Ok(None);
        };
        self.read_at(self.at, length as usize).map(Some)
    }

    pub fn next_rows(&mut self) -> io::Result<Option<Vec<Row>>> {
        if self.ending.is_some() {
            return Ok(None);
        }
        let left = self.end - self.at;
        if left == 0 {
            self.ending = Some(Ending::Whole);
            return Ok(None);
        }
        if left >= 8 && self.read_at(self.at, 8)? == END_OF_STREAM {
            self.ending = Some(if left == 8 {
                Ending::Finished
            } else {
                Ending::Damaged(format!("{} has bytes after its end", self.path.display()))
            });
            return Ok(None);
        }
        let Some(message) = self.message()? else {
            self.ending = Some(self.broken_at(self.at)?);
            return Ok(None);
        };
        let decoded = self
            .decoder
            .decode(&mut Buffer::from(message.clone()))
            .ok()
            .flatten()
            .and_then(|batch| from_batch(&batch));
        let Some(mut rows) = decoded else {
            self.ending = Some(self.broken_at(self.at)?);
            return Ok(None);
        };
        if as_the_store_writes(&rows)? != message {
            self.ending = Some(Ending::Damaged(format!(
                "{} is not laid out the way the store writes it",
                self.path.display()
            )));
            return Ok(None);
        }
        self.at += message.len() as u64;
        if !self.with_documents {
            for row in &mut rows {
                row.document = None;
            }
        }
        Ok(Some(rows))
    }
}

pub fn read_open_file(path: &Path) -> io::Result<Contents> {
    let mut reader = OpenReader::open(path, None, true)?;
    let mut batches = Vec::new();
    while let Some(rows) = reader.next_rows()? {
        batches.push(rows);
    }
    let ending = reader.ending.take().unwrap_or(Ending::Whole);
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
