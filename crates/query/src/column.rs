use std::sync::Arc;

use datafusion::arrow::array::{
    ArrayRef, BooleanArray, Int64Array, StringArray, TimestampNanosecondArray,
};
use datafusion::arrow::datatypes::{DataType, Field, TimeUnit};

pub enum Column<Row> {
    Text(&'static str, fn(&Row) -> Option<String>),
    Integer(&'static str, fn(&Row) -> Option<i64>),
    Boolean(&'static str, fn(&Row) -> Option<bool>),
    Timestamp(&'static str, fn(&Row) -> Option<i64>),
}

impl<Row> Column<Row> {
    pub fn name(&self) -> &'static str {
        match self {
            Column::Text(name, _)
            | Column::Integer(name, _)
            | Column::Boolean(name, _)
            | Column::Timestamp(name, _) => name,
        }
    }

    pub fn type_name(&self) -> &'static str {
        match self {
            Column::Text(..) => "text",
            Column::Integer(..) => "integer",
            Column::Boolean(..) => "boolean",
            Column::Timestamp(..) => "timestamp",
        }
    }

    pub fn field(&self) -> Field {
        let data_type = match self {
            Column::Text(..) => DataType::Utf8,
            Column::Integer(..) => DataType::Int64,
            Column::Boolean(..) => DataType::Boolean,
            Column::Timestamp(..) => DataType::Timestamp(TimeUnit::Nanosecond, Some("UTC".into())),
        };
        Field::new(self.name(), data_type, true)
    }

    pub fn array(&self, rows: &[Row]) -> ArrayRef {
        match self {
            Column::Text(_, value) => Arc::new(rows.iter().map(value).collect::<StringArray>()),
            Column::Integer(_, value) => Arc::new(rows.iter().map(value).collect::<Int64Array>()),
            Column::Boolean(_, value) => {
                Arc::new(rows.iter().map(value).collect::<BooleanArray>())
            }
            Column::Timestamp(_, value) => Arc::new(
                rows.iter()
                    .map(value)
                    .collect::<TimestampNanosecondArray>()
                    .with_timezone("UTC"),
            ),
        }
    }
}
