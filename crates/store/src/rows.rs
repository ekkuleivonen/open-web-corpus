use std::sync::{Arc, LazyLock};

use arrow_array::{
    Array, ArrayRef, BinaryArray, FixedSizeBinaryArray, RecordBatch, StringArray, UInt64Array,
};
use arrow_schema::{ArrowError, DataType, Field, Schema, SchemaRef};

pub const WITHOUT_DOCUMENT: [usize; 5] = [0, 1, 2, 3, 4];

pub static SCHEMA: LazyLock<SchemaRef> = LazyLock::new(|| {
    Arc::new(Schema::new(vec![
        Field::new("part", DataType::Utf8, false),
        Field::new("sequence", DataType::UInt64, false),
        Field::new("capture_id", DataType::FixedSizeBinary(32), false),
        Field::new("record", DataType::Binary, false),
        Field::new("signature", DataType::FixedSizeBinary(64), false),
        Field::new("document", DataType::Binary, true),
    ]))
});

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Row {
    pub part: String,
    pub sequence: u64,
    pub capture_id: [u8; 32],
    pub record: Vec<u8>,
    pub signature: [u8; 64],
    pub document: Option<Vec<u8>>,
}

#[derive(Clone, Copy)]
pub struct RowRef<'a> {
    pub part: &'a str,
    pub sequence: u64,
    pub capture_id: &'a [u8; 32],
    pub record: &'a [u8],
    pub signature: &'a [u8; 64],
    pub document: Option<&'a [u8]>,
}

impl Row {
    pub fn as_ref(&self) -> RowRef<'_> {
        RowRef {
            part: &self.part,
            sequence: self.sequence,
            capture_id: &self.capture_id,
            record: &self.record,
            signature: &self.signature,
            document: self.document.as_deref(),
        }
    }
}

pub fn to_batch(rows: &[Row]) -> Result<RecordBatch, ArrowError> {
    let columns: Vec<ArrayRef> = vec![
        Arc::new(StringArray::from_iter_values(
            rows.iter().map(|row| &row.part),
        )),
        Arc::new(UInt64Array::from_iter_values(
            rows.iter().map(|row| row.sequence),
        )),
        Arc::new(FixedSizeBinaryArray::try_from_iter(
            rows.iter().map(|row| row.capture_id),
        )?),
        Arc::new(BinaryArray::from_iter_values(
            rows.iter().map(|row| &row.record),
        )),
        Arc::new(FixedSizeBinaryArray::try_from_iter(
            rows.iter().map(|row| row.signature),
        )?),
        Arc::new(BinaryArray::from_iter(
            rows.iter().map(|row| row.document.as_deref()),
        )),
    ];
    RecordBatch::try_new(SCHEMA.clone(), columns)
}

pub fn row_at(batch: &RecordBatch, index: usize) -> Option<RowRef<'_>> {
    let column = |name: &str| batch.column_by_name(name);
    let part = column("part")?.as_any().downcast_ref::<StringArray>()?;
    let sequence = column("sequence")?.as_any().downcast_ref::<UInt64Array>()?;
    let capture_id = column("capture_id")?
        .as_any()
        .downcast_ref::<FixedSizeBinaryArray>()?;
    let record = column("record")?.as_any().downcast_ref::<BinaryArray>()?;
    let signature = column("signature")?
        .as_any()
        .downcast_ref::<FixedSizeBinaryArray>()?;
    let document =
        column("document").and_then(|array| array.as_any().downcast_ref::<BinaryArray>());
    Some(RowRef {
        part: part.value(index),
        sequence: sequence.value(index),
        capture_id: capture_id.value(index).try_into().ok()?,
        record: record.value(index),
        signature: signature.value(index).try_into().ok()?,
        document: document
            .filter(|document| document.is_valid(index))
            .map(|document| document.value(index)),
    })
}

pub fn from_batch(batch: &RecordBatch) -> Option<Vec<Row>> {
    (0..batch.num_rows())
        .map(|index| {
            let row = row_at(batch, index)?;
            Some(Row {
                part: row.part.to_owned(),
                sequence: row.sequence,
                capture_id: *row.capture_id,
                record: row.record.to_vec(),
                signature: *row.signature,
                document: row.document.map(<[u8]>::to_vec),
            })
        })
        .collect()
}
