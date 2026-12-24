use std::collections::{BTreeSet, HashMap};
use std::hash::{Hash, Hasher};
use std::ptr;
use std::sync::{Arc, Mutex, MutexGuard};

use datafusion::arrow::array::{Array, ArrayRef, AsArray, BooleanArray, Int64Array};
use datafusion::arrow::compute::cast as cast_array;
use datafusion::arrow::datatypes::{DataType, Field, FieldRef, Int64Type};
use datafusion::common::{DataFusionError, Result, exec_err, plan_err};
use datafusion::execution::memory_pool::{MemoryConsumer, MemoryPool, MemoryReservation};
use datafusion::logical_expr::expr::WindowFunction;
use datafusion::logical_expr::function::{PartitionEvaluatorArgs, WindowUDFFieldArgs};
use datafusion::logical_expr::{
    ColumnarValue, Expr, JoinType, LogicalPlan, LogicalPlanBuilder, Operator, PartitionEvaluator,
    ScalarFunctionArgs, ScalarUDF, ScalarUDFImpl, Signature, Volatility, WindowFrame, WindowUDF,
    WindowUDFImpl, binary_expr, cast, lit,
};
use datafusion::prelude::col;

use super::page::{NodeRows, Page, selector};
use super::{CssRule, Names};

pub(super) struct Pages {
    kept: Mutex<Kept>,
}

struct Kept {
    pages: Vec<(Arc<Page>, MemoryReservation)>,
    numbers: HashMap<String, usize>,
    memory: MemoryReservation,
}

impl Pages {
    pub fn new(memory: &Arc<dyn MemoryPool>) -> Pages {
        Pages {
            kept: Mutex::new(Kept {
                pages: Vec::new(),
                numbers: HashMap::new(),
                memory: MemoryConsumer::new("css").register(memory),
            }),
        }
    }

    fn kept(&self) -> Result<MutexGuard<'_, Kept>> {
        self.kept
            .lock()
            .map_err(|_| DataFusionError::Execution("reading pages for css failed".to_owned()))
    }

    fn keep(&self, capture_id: &str, xml: bool, nodes: &NodeRows) -> Result<usize> {
        if let Some(&number) = self.kept()?.numbers.get(capture_id) {
            return Ok(number);
        }
        let memory = self.kept()?.memory.new_empty();
        memory.try_grow(nodes.bytes() + capture_id.len())?;
        let mut page = Page::new(xml);
        for row in 0..nodes.node_index.len() {
            page.add(nodes, row);
        }
        page.finish();
        memory.try_resize(page.bytes() + capture_id.len())?;
        let mut kept = self.kept()?;
        if let Some(&number) = kept.numbers.get(capture_id) {
            return Ok(number);
        }
        let number = kept.pages.len();
        kept.pages.push((Arc::new(page), memory));
        kept.numbers.insert(capture_id.to_owned(), number);
        Ok(number)
    }

    fn page(&self, number: i64) -> Result<Arc<Page>> {
        let kept = self.kept()?;
        let page = usize::try_from(number)
            .ok()
            .and_then(|number| kept.pages.get(number));
        page.map(|(page, _)| Arc::clone(page)).ok_or_else(|| {
            DataFusionError::Execution("css was given a page it did not read".to_owned())
        })
    }

    pub fn read(
        self: &Arc<Pages>,
        rule: &CssRule,
        names: &Names,
        name: &str,
    ) -> Result<LogicalPlan> {
        let formats = LogicalPlanBuilder::scan("captures", Arc::clone(&rule.captures), None)?
            .project([
                col("captures.capture_id").alias(names.of("capture")),
                binary_expr(
                    col("captures.format"),
                    Operator::IsNotDistinctFrom,
                    lit("xml"),
                )
                .alias(names.of("xml")),
            ])?
            .build()?;
        let on = (vec!["dom.capture_id".to_owned()], vec![names.of("capture")]);
        let mut arguments: Vec<Expr> = NodeRows::COLUMNS
            .iter()
            .map(|name| col(format!("dom.{name}")))
            .collect();
        arguments.extend([col("dom.capture_id"), col(names.of("xml"))]);
        let mut keep = WindowFunction::new(
            Arc::new(WindowUDF::from(KeepPage {
                signature: Signature::variadic_any(Volatility::Immutable),
                pages: Arc::clone(self),
            })),
            arguments,
        );
        keep.params.partition_by = vec![col("dom.capture_id")];
        keep.params.order_by = vec![col("dom.node_index").sort(true, false)];
        keep.params.window_frame = WindowFrame::new(Some(true));
        LogicalPlanBuilder::scan("dom", Arc::clone(&rule.dom), None)?
            .join(formats, JoinType::Left, on, None)?
            .window([Expr::from(keep).alias(names.of("page"))])?
            .filter(col("dom.node_index").eq(lit(0i64)))?
            .project([
                col("dom.capture_id").alias(names.of("capture")),
                col(names.of("page")),
            ])?
            .alias(name)?
            .build()
    }

    pub fn matches(
        self: &Arc<Pages>,
        page: Expr,
        node: Expr,
        selector: Expr,
        may_be_unusable: bool,
    ) -> Expr {
        ScalarUDF::from(MatchNode {
            signature: Signature::any(3, Volatility::Immutable),
            pages: Arc::clone(self),
            may_be_unusable,
        })
        .call(vec![page, node, cast(selector, DataType::Utf8)])
    }
}

macro_rules! compared_by {
    ($name:ident, $($field:ident),*) => {
        impl PartialEq for $name {
            fn eq(&self, other: &Self) -> bool {
                Arc::ptr_eq(&self.pages, &other.pages) $(&& self.$field == other.$field)*
            }
        }

        impl Eq for $name {}

        impl Hash for $name {
            fn hash<H: Hasher>(&self, state: &mut H) {
                ptr::hash(Arc::as_ptr(&self.pages), state);
                $(self.$field.hash(state);)*
            }
        }

        impl std::fmt::Debug for $name {
            fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
                f.write_str(stringify!($name))
            }
        }
    };
}

struct KeepPage {
    signature: Signature,
    pages: Arc<Pages>,
}

compared_by!(KeepPage, signature);

impl WindowUDFImpl for KeepPage {
    fn name(&self) -> &str {
        "__css_keep_page"
    }

    fn signature(&self) -> &Signature {
        &self.signature
    }

    fn partition_evaluator(
        &self,
        _arguments: PartitionEvaluatorArgs,
    ) -> Result<Box<dyn PartitionEvaluator>> {
        Ok(Box::new(KeepRows {
            pages: Arc::clone(&self.pages),
        }))
    }

    fn field(&self, arguments: WindowUDFFieldArgs) -> Result<FieldRef> {
        Ok(Arc::new(Field::new(
            arguments.name(),
            DataType::Int64,
            true,
        )))
    }
}

struct KeepRows {
    pages: Arc<Pages>,
}

impl std::fmt::Debug for KeepRows {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        f.write_str("KeepRows")
    }
}

impl PartitionEvaluator for KeepRows {
    fn evaluate_all(&mut self, columns: &[ArrayRef], rows: usize) -> Result<ArrayRef> {
        let after = columns.get(NodeRows::COLUMNS.len()..).unwrap_or_default();
        let (Some(nodes), [captures, xml, ..]) = (NodeRows::new(columns), after) else {
            return exec_err!("dom rows are malformed");
        };
        let (Some(captures), Some(xml)) = (captures.as_string_opt::<i32>(), xml.as_boolean_opt())
        else {
            return exec_err!("dom rows are malformed");
        };
        let capture_id = captures.value(0);
        if xml.is_null(0) {
            return exec_err!("{}", super::page::no_format(capture_id));
        }
        let number = self.pages.keep(capture_id, xml.value(0), &nodes)?;
        Ok(Arc::new(Int64Array::from(vec![number as i64; rows])))
    }
}

struct MatchNode {
    signature: Signature,
    pages: Arc<Pages>,
    may_be_unusable: bool,
}

compared_by!(MatchNode, signature, may_be_unusable);

pub(super) fn is_whole(node: &DataType) -> Result<()> {
    match node.is_integer() || node.is_null() {
        true => Ok(()),
        false => plan_err!("css cannot find a node by a node_index of type {node}"),
    }
}

impl ScalarUDFImpl for MatchNode {
    fn name(&self) -> &str {
        "__css_match_node"
    }

    fn signature(&self) -> &Signature {
        &self.signature
    }

    fn return_type(&self, arguments: &[DataType]) -> Result<DataType> {
        is_whole(&arguments[1])?;
        Ok(DataType::Boolean)
    }

    fn invoke_with_args(&self, arguments: ScalarFunctionArgs) -> Result<ColumnarValue> {
        let columns = ColumnarValue::values_to_arrays(&arguments.args)?;
        let pages = columns[0].as_primitive::<Int64Type>();
        let nodes = cast_array(&columns[1], &DataType::Int64)?;
        let nodes = nodes.as_primitive::<Int64Type>();
        let texts = columns[2].as_string::<i32>();
        let mut numbers: HashMap<&str, usize> = HashMap::new();
        let mut selectors = Vec::new();
        for text in texts.iter().flatten() {
            if !numbers.contains_key(text) {
                numbers.insert(text, selectors.len());
                selectors.push(match selector(text) {
                    Ok(selector) => Some(selector),
                    Err(_) if self.may_be_unusable => None,
                    Err(error) => return exec_err!("{error}"),
                });
            }
        }
        let mut answers = Vec::with_capacity(texts.len());
        let mut row = 0;
        while row < texts.len() {
            if pages.is_null(row) {
                answers.push(None);
                row += 1;
                continue;
            }
            let number = pages.value(row);
            let page = self.pages.page(number)?;
            let mut matching = page.matching();
            while row < texts.len() && pages.is_valid(row) && pages.value(row) == number {
                let selector = texts.is_valid(row).then(|| numbers[texts.value(row)]);
                let selector = selector.and_then(|at| selectors[at].as_ref());
                answers.push(match selector {
                    Some(selector) if nodes.is_valid(row) => {
                        matching.node(nodes.value(row), selector)
                    }
                    _ => None,
                });
                row += 1;
            }
        }
        Ok(ColumnarValue::Array(Arc::new(BooleanArray::from(answers))))
    }
}

pub(super) fn usable(selector: Expr) -> Expr {
    ScalarUDF::from(Usable {
        signature: Signature::any(1, Volatility::Immutable),
    })
    .call(vec![cast(selector, DataType::Utf8)])
}

#[derive(Debug, PartialEq, Eq, Hash)]
struct Usable {
    signature: Signature,
}

impl ScalarUDFImpl for Usable {
    fn name(&self) -> &str {
        "__css_usable"
    }

    fn signature(&self) -> &Signature {
        &self.signature
    }

    fn return_type(&self, _arguments: &[DataType]) -> Result<DataType> {
        Ok(DataType::Utf8)
    }

    fn invoke_with_args(&self, arguments: ScalarFunctionArgs) -> Result<ColumnarValue> {
        let texts = arguments.args[0].to_array(arguments.number_rows)?;
        let selectors: BTreeSet<&str> = texts.as_string::<i32>().iter().flatten().collect();
        for text in selectors {
            selector(text).map_err(DataFusionError::Execution)?;
        }
        Ok(ColumnarValue::Array(texts))
    }
}
