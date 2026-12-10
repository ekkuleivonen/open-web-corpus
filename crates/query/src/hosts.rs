use std::sync::Arc;

use datafusion::arrow::array::{Array, AsArray, StringArray};
use datafusion::arrow::datatypes::DataType;
use datafusion::logical_expr::{ColumnarValue, ScalarUDF, Volatility, create_udf};

pub fn functions() -> [ScalarUDF; 2] {
    [
        of_host("site_of", owc_address::site),
        of_host("suffix_of", owc_address::suffix),
    ]
}

fn of_host(name: &str, value: fn(&str) -> Option<String>) -> ScalarUDF {
    create_udf(
        name,
        vec![DataType::Utf8],
        DataType::Utf8,
        Volatility::Immutable,
        Arc::new(move |arguments: &[ColumnarValue]| {
            let hosts = ColumnarValue::values_to_arrays(arguments)?;
            let hosts = hosts[0].as_string::<i32>();
            let values: StringArray = (0..hosts.len())
                .map(|index| {
                    hosts
                        .is_valid(index)
                        .then(|| value(hosts.value(index)))
                        .flatten()
                })
                .collect();
            Ok(ColumnarValue::Array(Arc::new(values)))
        }),
    )
}
