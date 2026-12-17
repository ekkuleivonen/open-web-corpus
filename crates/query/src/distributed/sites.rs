use super::{Expr, LogicalPlan, Operator, ScalarValue, Url, fragment};
use std::collections::BTreeSet;

type Sites = BTreeSet<String>;

fn named(column: &Expr, value: &Expr) -> Option<String> {
    let Expr::Column(column) = column else {
        return None;
    };
    let Expr::Literal(ScalarValue::Utf8(Some(value)) | ScalarValue::Utf8View(Some(value)), _) =
        value
    else {
        return None;
    };
    match column.name.as_str() {
        "site" => Some(value.clone()),
        "host" => owc_address::site(value),
        "url" => owc_address::site(Url::parse(value).ok()?.host_str()?),
        _ => None,
    }
}

fn condition(expr: &Expr) -> Option<Sites> {
    match expr {
        Expr::BinaryExpr(b) => match b.op {
            Operator::Eq => named(&b.left, &b.right)
                .or_else(|| named(&b.right, &b.left))
                .map(|site| Sites::from([site])),
            Operator::And => condition(&b.left).or_else(|| condition(&b.right)),
            Operator::Or => {
                let mut sites = condition(&b.left)?;
                sites.extend(condition(&b.right)?);
                Some(sites)
            }
            _ => None,
        },
        Expr::InList(list) if !list.negated => list
            .list
            .iter()
            .map(|value| named(&list.expr, value))
            .collect(),
        _ => None,
    }
}

impl super::Question {
    pub async fn sites(&self) -> Option<Sites> {
        if super::has_subquery(&self.original) {
            return None;
        }
        if let Some(names) = sites(&self.original, &[]) {
            return Some(names);
        }
        let mut views = Vec::new();
        for (name, _) in crate::VIEWS {
            let table = self.context.table_provider(*name).await.ok()?;
            if let Some(view) = table.get_logical_plan() {
                views.push(view.into_owned());
            }
        }
        sites(&self.original, &views).or_else(|| sites(&self.plan, &[]))
    }
}

fn sites(plan: &LogicalPlan, views: &[LogicalPlan]) -> Option<Sites> {
    if let LogicalPlan::Filter(f) = plan
        && (fragment::same_site(&f.input)
            || matches!(&*f.input, LogicalPlan::SubqueryAlias(a) if views.contains(&a.input)))
        && let Some(sites) = condition(&f.predicate)
    {
        return Some(sites);
    }
    let inputs = plan.inputs();
    if inputs.is_empty() {
        return None;
    }
    if matches!(plan, LogicalPlan::Join(_)) && fragment::same_site(plan) {
        return inputs.into_iter().find_map(|input| sites(input, views));
    }
    let mut all = Sites::new();
    for input in inputs {
        all.extend(sites(input, views)?);
    }
    Some(all)
}

#[cfg(test)]
#[tokio::test]
async fn names_the_sites_needed_by_every_input_or_declines_the_question() {
    for (sql, expected) in [
        (
            "SELECT count(*) FROM captures WHERE site IN ('a.test','b.test','a.test')",
            vec!["a.test", "b.test"],
        ),
        (
            "SELECT count(*) FROM captures c JOIN dom d USING(capture_id) WHERE c.site='a.test' OR c.site='b.test'",
            vec!["a.test", "b.test"],
        ),
        (
            "SELECT * FROM captures WHERE url='https://en.example.org/path'",
            vec!["example.org"],
        ),
        ("SELECT * FROM pages WHERE site='a.test'", vec!["a.test"]),
        ("SELECT * FROM hosts WHERE site='a.test'", vec!["a.test"]),
        (
            "SELECT count(*) FROM captures c JOIN dom d ON c.capture_id=d.capture_id WHERE c.site='a.test'",
            vec!["a.test"],
        ),
        (
            "SELECT * FROM captures WHERE site='a.test' OR http_status=404",
            vec![],
        ),
        (
            "SELECT * FROM captures WHERE site='a.test' UNION ALL SELECT * FROM captures",
            vec![],
        ),
        (
            "SELECT * FROM captures WHERE site='a.test' AND capture_id IN (SELECT capture_id FROM dom)",
            vec![],
        ),
        (
            "SELECT * FROM (SELECT path AS site FROM captures) WHERE site='a.test'",
            vec![],
        ),
    ] {
        let q = super::question(sql, super::QueryLimits::of_this_machine().unwrap())
            .await
            .unwrap();
        assert_eq!(
            q.sites().await.unwrap_or_default(),
            expected.into_iter().map(String::from).collect::<Sites>(),
            "{sql}"
        );
    }
}
