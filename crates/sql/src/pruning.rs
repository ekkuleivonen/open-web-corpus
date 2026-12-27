use std::cell::RefCell;
use std::collections::HashSet;
use std::io;
use std::sync::Arc;

use datafusion::arrow::array::{
    ArrayRef, BooleanArray, BooleanBuilder, Int64Builder, StringBuilder,
    TimestampNanosecondBuilder, UInt64Array,
};
use datafusion::arrow::datatypes::{DataType, SchemaRef, TimeUnit};
use datafusion::catalog::Session;
use datafusion::common::stats::Precision;
use datafusion::common::{Column, DFSchema, ScalarValue, Statistics};
use datafusion::error::DataFusionError;
use datafusion::logical_expr::{Expr, Operator};
use datafusion::physical_optimizer::pruning::{
    PruningPredicate, PruningPredicateBuilder, PruningStatistics,
};
use owc_store::{
    CachedParquetMeta, ParquetStatistics, ParsedKey, RowsFile, RowsFormat, parquet_metadata,
};

fn string_literal(expr: &Expr) -> Option<&str> {
    match expr {
        Expr::Literal(ScalarValue::Utf8(Some(s)) | ScalarValue::Utf8View(Some(s)), _) => Some(s),
        _ => None,
    }
}

fn column_eq_string<'a>(left: &'a Expr, right: &'a Expr, name: &str) -> Option<&'a str> {
    match (left, right) {
        (Expr::Column(c), val) if c.name == name => string_literal(val),
        (val, Expr::Column(c)) if c.name == name => string_literal(val),
        _ => None,
    }
}

fn url_overlaps(bounds: &(ParsedKey, ParsedKey), url: &str) -> bool {
    let Ok(min_key) = ParsedKey::new(url, None) else {
        return true;
    };
    let Ok(max_key) = ParsedKey::new(url, Some((i64::MAX, [0xff; 32]))) else {
        return true;
    };
    bounds.0 <= max_key && bounds.1 >= min_key
}

fn host_overlaps(bounds: &(ParsedKey, ParsedKey), host: &str) -> bool {
    let rev: Vec<String> = host.rsplit('.').map(String::from).collect();
    bounds.0.host() <= rev.as_slice() && bounds.1.host() >= rev.as_slice()
}

fn expr_range_matches(bounds: &(ParsedKey, ParsedKey), expr: &Expr) -> bool {
    match expr {
        Expr::BinaryExpr(b) => match b.op {
            Operator::And => {
                expr_range_matches(bounds, &b.left) && expr_range_matches(bounds, &b.right)
            }
            Operator::Or => {
                expr_range_matches(bounds, &b.left) || expr_range_matches(bounds, &b.right)
            }
            Operator::Eq => {
                if let Some(url) = column_eq_string(&b.left, &b.right, "url") {
                    url_overlaps(bounds, url)
                } else if let Some(host) = column_eq_string(&b.left, &b.right, "host") {
                    host_overlaps(bounds, host)
                } else {
                    true
                }
            }
            _ => true,
        },
        Expr::InList(list) if !list.negated => {
            let Expr::Column(col) = &*list.expr else {
                return true;
            };
            if col.name != "url" && col.name != "host" {
                return true;
            }
            if list.list.is_empty() {
                return false;
            }
            list.list.iter().any(|item| match string_literal(item) {
                Some(v) if col.name == "url" => url_overlaps(bounds, v),
                Some(v) => host_overlaps(bounds, v),
                None => true,
            })
        }
        _ => true,
    }
}

pub(crate) fn range_matches(bounds: &(ParsedKey, ParsedKey), filters: &[Expr]) -> bool {
    filters
        .iter()
        .all(|filter| expr_range_matches(bounds, filter))
}

fn expr_capture_ids(expr: &Expr) -> Option<HashSet<String>> {
    match expr {
        Expr::BinaryExpr(b) => match b.op {
            Operator::Eq => column_eq_string(&b.left, &b.right, "capture_id")
                .map(|id| HashSet::from([id.to_owned()])),
            Operator::And => match (expr_capture_ids(&b.left), expr_capture_ids(&b.right)) {
                (Some(mut l), Some(r)) => {
                    l.retain(|id| r.contains(id));
                    Some(l)
                }
                (Some(l), None) => Some(l),
                (None, Some(r)) => Some(r),
                (None, None) => None,
            },
            Operator::Or => {
                let mut l = expr_capture_ids(&b.left)?;
                let r = expr_capture_ids(&b.right)?;
                l.extend(r);
                Some(l)
            }
            _ => None,
        },
        Expr::InList(list) if !list.negated => {
            let Expr::Column(col) = &*list.expr else {
                return None;
            };
            if col.name != "capture_id" {
                return None;
            }
            let mut ids = HashSet::new();
            for item in &list.list {
                ids.insert(string_literal(item)?.to_owned());
            }
            Some(ids)
        }
        _ => None,
    }
}

pub(crate) fn wanted_capture_ids(filters: &[Expr]) -> Option<HashSet<String>> {
    let mut result: Option<HashSet<String>> = None;
    for filter in filters {
        if let Some(ids) = expr_capture_ids(filter) {
            match &mut result {
                None => result = Some(ids),
                Some(current) => current.retain(|id| ids.contains(id)),
            }
        }
    }
    result
}

pub(crate) fn build_pruning_predicate(
    schema: &SchemaRef,
    filters: &[Expr],
    state: &dyn Session,
) -> Option<PruningPredicate> {
    let combined = filters.iter().cloned().reduce(Expr::and)?;
    let df_schema = DFSchema::try_from(Arc::clone(schema)).ok()?;
    let physical = state.create_physical_expr(combined, &df_schema).ok()?;
    let predicate = PruningPredicateBuilder::new()
        .with_file_schema(Arc::clone(schema))
        .try_build(physical)
        .ok()?;
    (!predicate.always_true()).then_some(predicate)
}

struct ParquetGroupStats<'a> {
    cached: &'a CachedParquetMeta,
    schema: &'a SchemaRef,
    bloom_error: RefCell<Option<io::Error>>,
}

impl ParquetGroupStats<'_> {
    fn column_index(&self, column: &Column) -> Option<(usize, &DataType)> {
        let index = self.schema.index_of(&column.name).ok()?;
        let field = self.schema.field(index);
        let parquet_schema = self.cached.metadata().file_metadata().schema_descr();
        let col_idx = parquet_schema
            .columns()
            .iter()
            .position(|c| c.path().parts().len() == 1 && c.path().parts()[0] == column.name)?;
        Some((col_idx, field.data_type()))
    }

    fn bound_values(&self, column: &Column, is_min: bool) -> Option<ArrayRef> {
        let (col_idx, data_type) = self.column_index(column)?;
        let meta = self.cached.metadata();
        let n = meta.num_row_groups();
        match data_type {
            DataType::Int64 => {
                let mut builder = Int64Builder::with_capacity(n);
                let mut any = false;
                for rg in meta.row_groups() {
                    let value = rg.column(col_idx).statistics().and_then(|s| match s {
                        ParquetStatistics::Int64(v) => {
                            if is_min {
                                v.min_opt().copied()
                            } else {
                                v.max_opt().copied()
                            }
                        }
                        _ => None,
                    });
                    any |= value.is_some();
                    builder.append_option(value);
                }
                any.then(|| Arc::new(builder.finish()) as ArrayRef)
            }
            DataType::Timestamp(TimeUnit::Nanosecond, tz) => {
                let mut builder = TimestampNanosecondBuilder::with_capacity(n);
                let mut any = false;
                for rg in meta.row_groups() {
                    let value = rg.column(col_idx).statistics().and_then(|s| match s {
                        ParquetStatistics::Int64(v) => {
                            if is_min {
                                v.min_opt().copied()
                            } else {
                                v.max_opt().copied()
                            }
                        }
                        _ => None,
                    });
                    any |= value.is_some();
                    builder.append_option(value);
                }
                let array = match tz {
                    Some(tz) => builder.finish().with_timezone(Arc::clone(tz)),
                    None => builder.finish(),
                };
                any.then(|| Arc::new(array) as ArrayRef)
            }
            DataType::Boolean => {
                let mut builder = BooleanBuilder::with_capacity(n);
                let mut any = false;
                for rg in meta.row_groups() {
                    let value = rg.column(col_idx).statistics().and_then(|s| match s {
                        ParquetStatistics::Boolean(v) => {
                            if is_min {
                                v.min_opt().copied()
                            } else {
                                v.max_opt().copied()
                            }
                        }
                        _ => None,
                    });
                    any |= value.is_some();
                    builder.append_option(value);
                }
                any.then(|| Arc::new(builder.finish()) as ArrayRef)
            }
            DataType::Utf8 => {
                let mut builder = StringBuilder::with_capacity(n, n * 16);
                let mut any = false;
                for rg in meta.row_groups() {
                    let value = rg.column(col_idx).statistics().and_then(|s| match s {
                        ParquetStatistics::ByteArray(v) => {
                            let bytes = if is_min {
                                v.min_is_exact().then(|| v.min_bytes_opt()).flatten()
                            } else {
                                v.max_is_exact().then(|| v.max_bytes_opt()).flatten()
                            }?;
                            std::str::from_utf8(bytes).ok()
                        }
                        _ => None,
                    });
                    any |= value.is_some();
                    builder.append_option(value);
                }
                any.then(|| Arc::new(builder.finish()) as ArrayRef)
            }
            _ => None,
        }
    }
}

impl PruningStatistics for ParquetGroupStats<'_> {
    fn min_values(&self, column: &Column) -> Option<ArrayRef> {
        self.bound_values(column, true)
    }

    fn max_values(&self, column: &Column) -> Option<ArrayRef> {
        self.bound_values(column, false)
    }

    fn num_containers(&self) -> usize {
        self.cached.metadata().num_row_groups()
    }

    fn null_counts(&self, column: &Column) -> Option<ArrayRef> {
        let (col_idx, _) = self.column_index(column)?;
        let counts: Vec<Option<u64>> = self
            .cached
            .metadata()
            .row_groups()
            .iter()
            .map(|rg| {
                rg.column(col_idx)
                    .statistics()
                    .and_then(|s| s.null_count_opt())
            })
            .collect();
        counts
            .iter()
            .any(Option::is_some)
            .then(|| Arc::new(UInt64Array::from(counts)) as ArrayRef)
    }

    fn row_counts(&self) -> Option<ArrayRef> {
        let counts: Vec<u64> = self
            .cached
            .metadata()
            .row_groups()
            .iter()
            .map(|rg| rg.num_rows().max(0) as u64)
            .collect();
        Some(Arc::new(UInt64Array::from(counts)) as ArrayRef)
    }

    fn contained(&self, column: &Column, values: &HashSet<ScalarValue>) -> Option<BooleanArray> {
        if values.is_empty() {
            return None;
        }
        let (col_idx, data_type) = self.column_index(column)?;
        if *data_type != DataType::Utf8 {
            return None;
        }
        let mut literals = Vec::with_capacity(values.len());
        for value in values {
            match value {
                ScalarValue::Utf8(Some(s))
                | ScalarValue::Utf8View(Some(s))
                | ScalarValue::LargeUtf8(Some(s)) => literals.push(s.as_str()),
                _ => return None,
            }
        }
        let filters = match self.cached.bloom_filters(col_idx) {
            Ok(filters) => filters,
            Err(error) => {
                self.bloom_error.borrow_mut().get_or_insert(error);
                return None;
            }
        };
        let mut builder = BooleanBuilder::with_capacity(filters.len());
        let mut pruned_any = false;
        for filter in filters {
            match filter {
                Some(bloom) if !literals.iter().any(|s| bloom.check(*s)) => {
                    builder.append_value(false);
                    pruned_any = true;
                }
                _ => builder.append_null(),
            }
        }
        pruned_any.then(|| builder.finish())
    }
}

pub(crate) fn prune_row_groups(
    cached: &CachedParquetMeta,
    schema: &SchemaRef,
    predicate: &PruningPredicate,
) -> io::Result<Option<Vec<usize>>> {
    let stats = ParquetGroupStats {
        cached,
        schema,
        bloom_error: RefCell::new(None),
    };
    let mask = predicate.prune(&stats);
    if let Some(error) = stats.bloom_error.into_inner() {
        return Err(error);
    }
    let Ok(mask) = mask else {
        return Ok(None);
    };
    let kept: Vec<usize> = mask
        .into_iter()
        .enumerate()
        .filter_map(|(index, keep)| keep.then_some(index))
        .collect();
    Ok(Some(kept))
}

pub(crate) struct PlannedFile {
    pub(crate) row_groups: Option<Vec<usize>>,
    pub(crate) rows: usize,
    pub(crate) bytes: usize,
    pub(crate) exact_rows: bool,
}

pub(crate) fn plan_file_groups(
    file: &RowsFile,
    schema: &SchemaRef,
    predicate: Option<&PruningPredicate>,
) -> Result<Option<PlannedFile>, DataFusionError> {
    if file.format != RowsFormat::Parquet {
        let rows = file.rows.unwrap_or(0);
        let bytes = usize::try_from(file.bytes.saturating_mul(4)).unwrap_or(usize::MAX);
        return Ok(Some(PlannedFile {
            row_groups: None,
            rows,
            bytes,
            exact_rows: file.rows.is_some(),
        }));
    }
    let Ok(Some(cached)) = parquet_metadata(file) else {
        let rows = file.rows.unwrap_or(0);
        let bytes = usize::try_from(file.bytes.saturating_mul(4)).unwrap_or(usize::MAX);
        return Ok(Some(PlannedFile {
            row_groups: None,
            rows,
            bytes,
            exact_rows: false,
        }));
    };
    let meta = cached.metadata();
    if let Some(predicate) = predicate
        && let Some(kept) = prune_row_groups(&cached, schema, predicate)
            .map_err(|error| DataFusionError::External(Box::new(error)))?
    {
        if kept.is_empty() {
            return Ok(None);
        }
        let rows: usize = kept
            .iter()
            .map(|&g| meta.row_group(g).num_rows().max(0) as usize)
            .sum();
        let bytes: usize = kept
            .iter()
            .map(|&g| meta.row_group(g).total_byte_size().max(0) as usize)
            .sum();
        let all = kept.len() == meta.num_row_groups();
        return Ok(Some(PlannedFile {
            row_groups: (!all).then_some(kept),
            rows,
            bytes,
            exact_rows: true,
        }));
    }
    let rows = usize::try_from(meta.file_metadata().num_rows().max(0)).unwrap_or(usize::MAX);
    let bytes: usize = meta
        .row_groups()
        .iter()
        .map(|rg| rg.total_byte_size().max(0) as usize)
        .sum();
    Ok(Some(PlannedFile {
        row_groups: None,
        rows,
        bytes,
        exact_rows: true,
    }))
}

pub(crate) fn statistics_of(
    schema: &SchemaRef,
    rows: usize,
    bytes: usize,
    exact_rows: bool,
) -> Statistics {
    Statistics {
        num_rows: if exact_rows {
            Precision::Exact(rows)
        } else {
            Precision::Inexact(rows)
        },
        total_byte_size: Precision::Inexact(bytes),
        column_statistics: Statistics::unknown_column(schema),
    }
}
