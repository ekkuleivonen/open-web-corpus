use std::fs::File;
use std::io::{self, Write};
use std::path::Path;

use arrow_ipc::reader::StreamReader;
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

pub fn read_open_file(path: &Path, with_documents: bool) -> io::Result<(Vec<Row>, bool)> {
    let projection = (!with_documents).then(|| crate::rows::WITHOUT_DOCUMENT.to_vec());
    let Ok(reader) = StreamReader::try_new(File::open(path)?, projection) else {
        return Ok((Vec::new(), false));
    };
    let mut rows = Vec::new();
    for batch in reader {
        match batch.ok().as_ref().and_then(from_batch) {
            Some(batch_rows) => rows.extend(batch_rows),
            None => return Ok((rows, false)),
        }
    }
    Ok((rows, true))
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
