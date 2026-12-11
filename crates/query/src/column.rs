use std::sync::Arc;

use datafusion::arrow::array::{
    ArrayRef, BooleanArray, Int64Array, ListBuilder, StringArray, StringBuilder,
    TimestampNanosecondArray,
};
use datafusion::arrow::datatypes::{DataType, Field, TimeUnit};

pub enum Column<Row> {
    Text(&'static str, fn(&Row) -> Option<String>),
    Integer(&'static str, fn(&Row) -> Option<i64>),
    Boolean(&'static str, fn(&Row) -> Option<bool>),
    Timestamp(&'static str, fn(&Row) -> Option<i64>),
    TextList(&'static str, fn(&Row) -> Vec<String>),
}

impl<Row> Column<Row> {
    pub fn name(&self) -> &'static str {
        match self {
            Column::Text(name, _)
            | Column::Integer(name, _)
            | Column::Boolean(name, _)
            | Column::Timestamp(name, _)
            | Column::TextList(name, _) => name,
        }
    }

    pub fn field(&self) -> Field {
        let data_type = match self {
            Column::Text(..) => DataType::Utf8,
            Column::Integer(..) => DataType::Int64,
            Column::Boolean(..) => DataType::Boolean,
            Column::Timestamp(..) => DataType::Timestamp(TimeUnit::Nanosecond, Some("UTC".into())),
            Column::TextList(..) => {
                DataType::List(Arc::new(Field::new("item", DataType::Utf8, true)))
            }
        };
        Field::new(self.name(), data_type, true)
    }

    pub fn array(&self, rows: &[Row]) -> ArrayRef {
        match self {
            Column::Text(_, value) => Arc::new(rows.iter().map(value).collect::<StringArray>()),
            Column::Integer(_, value) => Arc::new(rows.iter().map(value).collect::<Int64Array>()),
            Column::Boolean(_, value) => Arc::new(rows.iter().map(value).collect::<BooleanArray>()),
            Column::Timestamp(_, value) => Arc::new(
                rows.iter()
                    .map(value)
                    .collect::<TimestampNanosecondArray>()
                    .with_timezone("UTC"),
            ),
            Column::TextList(_, value) => {
                let mut list = ListBuilder::new(StringBuilder::new());
                for row in rows {
                    for item in value(row) {
                        list.values().append_value(item);
                    }
                    list.append(true);
                }
                Arc::new(list.finish())
            }
        }
    }
}
