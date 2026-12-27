use super::{Expr, LogicalPlan, Operator, ScalarValue, TreeNode, TreeNodeRecursion, Url, fragment};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SiteScope {
    All,
    Urls(BTreeSet<String>),
}

pub type SiteTargets = BTreeMap<String, SiteScope>;

fn union_targets(mut left: SiteTargets, right: SiteTargets) -> SiteTargets {
    for (site, scope) in right {
        left.entry(site)
            .and_modify(|existing| match (&mut *existing, &scope) {
                (SiteScope::All, _) => {}
                (_, SiteScope::All) => *existing = SiteScope::All,
                (SiteScope::Urls(a), SiteScope::Urls(b)) => a.extend(b.iter().cloned()),
            })
            .or_insert(scope);
    }
    left
}

fn intersect_targets(left: SiteTargets, right: SiteTargets) -> SiteTargets {
    let mut out = SiteTargets::new();
    for (site, lscope) in left {
        let Some(rscope) = right.get(&site) else {
            continue;
        };
        let merged = match (lscope, rscope) {
            (SiteScope::All, other) => other.clone(),
            (other, SiteScope::All) => other,
            (SiteScope::Urls(a), SiteScope::Urls(b)) => {
                let common: BTreeSet<String> = a.intersection(b).cloned().collect();
                SiteScope::Urls(common)
            }
        };
        out.insert(site, merged);
    }
    out
}

fn named(column: &Expr, value: &Expr) -> Option<(String, SiteScope)> {
    let Expr::Column(column) = column else {
        return None;
    };
    let Expr::Literal(ScalarValue::Utf8(Some(value)) | ScalarValue::Utf8View(Some(value)), _) =
        value
    else {
        return None;
    };
    match column.name.as_str() {
        "site" => Some((value.clone(), SiteScope::All)),
        "host" => Some((owc_address::site(value)?, SiteScope::All)),
        "url" => Some((
            owc_address::site(Url::parse(value).ok()?.host_str()?)?,
            SiteScope::Urls(BTreeSet::from([value.clone()])),
        )),
        _ => None,
    }
}

fn condition(expr: &Expr) -> Option<SiteTargets> {
    match expr {
        Expr::BinaryExpr(b) => match b.op {
            Operator::Eq => named(&b.left, &b.right)
                .or_else(|| named(&b.right, &b.left))
                .map(|(site, scope)| SiteTargets::from([(site, scope)])),
            Operator::And => match (condition(&b.left), condition(&b.right)) {
                (Some(left), Some(right)) => Some(intersect_targets(left, right)),
                (Some(left), None) => Some(left),
                (None, Some(right)) => Some(right),
                (None, None) => None,
            },
            Operator::Or => {
                let left = condition(&b.left)?;
                let right = condition(&b.right)?;
                Some(union_targets(left, right))
            }
            _ => None,
        },
        Expr::InList(list) if !list.negated => {
            let mut out = SiteTargets::new();
            for value in &list.list {
                let (site, scope) = named(&list.expr, value)?;
                out = union_targets(out, SiteTargets::from([(site, scope)]));
            }
            Some(out)
        }
        _ => None,
    }
}

impl super::Question {
    pub async fn sites(&self) -> Option<BTreeSet<String>> {
        self.site_targets()
            .await
            .map(|targets| targets.into_keys().collect())
    }

    pub async fn site_targets(&self) -> Option<SiteTargets> {
        if self.strays {
            return None;
        }
        if let Some(names) = every_target(&self.original, &[]) {
            return Some(names);
        }
        let mut views = Vec::new();
        for (name, _) in crate::VIEWS {
            let table = self.context.table_provider(*name).await.ok()?;
            if let Some(view) = table.get_logical_plan() {
                views.push(view.into_owned());
            }
        }
        every_target(&self.original, &views).or_else(|| every_target(&self.plan, &[]))
    }
}

fn every_target(plan: &LogicalPlan, views: &[LogicalPlan]) -> Option<SiteTargets> {
    let mut all = if super::scans_collection(plan, false) {
        targets(plan, views)?
    } else {
        SiteTargets::new()
    };
    let mut every = Some(());
    plan.apply(|node| {
        node.apply_subqueries(|subquery| {
            match every_target(subquery, views) {
                Some(found) => all = union_targets(std::mem::take(&mut all), found),
                None => every = None,
            }
            Ok(TreeNodeRecursion::Continue)
        })?;
        Ok(TreeNodeRecursion::Continue)
    })
    .ok()?;
    every.map(|()| all)
}

fn targets(plan: &LogicalPlan, views: &[LogicalPlan]) -> Option<SiteTargets> {
    if let LogicalPlan::Filter(f) = plan
        && fragment::same_site_with_views(&f.input, views)
        && let Some(found) = condition(&f.predicate)
    {
        return Some(match targets(&f.input, views) {
            Some(inner) => intersect_targets(found, inner),
            None => found,
        });
    }
    let inputs = plan.inputs();
    if inputs.is_empty() {
        return None;
    }
    if matches!(plan, LogicalPlan::Join(_)) && fragment::same_site_with_views(plan, views) {
        return inputs
            .into_iter()
            .filter_map(|input| targets(input, views))
            .reduce(intersect_targets);
    }
    let mut all = SiteTargets::new();
    for input in inputs {
        all = union_targets(all, targets(input, views)?);
    }
    Some(all)
}

#[cfg(test)]
#[tokio::test]
async fn names_the_sites_needed_by_every_input_or_declines_the_question() {
    for (sql, expected) in [
        (
            "SELECT count(*) FROM captures WHERE site IN ('a.test','b.test','a.test')",
            Some(vec!["a.test", "b.test"]),
        ),
        (
            "SELECT count(*) FROM captures c JOIN dom d USING(capture_id) WHERE c.site='a.test' OR c.site='b.test'",
            Some(vec!["a.test", "b.test"]),
        ),
        (
            "SELECT * FROM captures WHERE url='https://en.example.org/path'",
            Some(vec!["example.org"]),
        ),
        (
            "SELECT * FROM pages WHERE site='a.test'",
            Some(vec!["a.test"]),
        ),
        (
            "SELECT * FROM hosts WHERE site='a.test'",
            Some(vec!["a.test"]),
        ),
        (
            "SELECT count(*) FROM captures c JOIN dom d ON c.capture_id=d.capture_id WHERE c.site='a.test'",
            Some(vec!["a.test"]),
        ),
        (
            "SELECT d.text FROM captures c JOIN dom d USING(capture_id) WHERE c.site='a.test' AND css(d.node_index, 'h2')",
            Some(vec!["a.test"]),
        ),
        (
            "SELECT l.target_url FROM pages p JOIN links l USING(capture_id) WHERE p.site='a.test' AND css(l.node_index, 'nav a')",
            Some(vec!["a.test"]),
        ),
        (
            "SELECT css(d.node_index, 'h2') FROM (SELECT capture_id, node_index FROM links GROUP BY capture_id, node_index) d JOIN captures c USING(capture_id) WHERE c.site='a.test'",
            Some(vec!["a.test"]),
        ),
        (
            "SELECT css(d.node_index, 'h2') FROM (SELECT '0a' AS capture_id, node_index FROM links WHERE capture_id IS NOT NULL) d CROSS JOIN captures c WHERE c.site='a.test'",
            None,
        ),
        (
            "SELECT css(x.node_index, 'h2') FROM (SELECT lower(capture_id) AS capture_id, 1 AS node_index FROM captures WHERE site='a.test') x",
            None,
        ),
        (
            "SELECT url FROM captures WHERE site='a.test' AND capture_id IN (SELECT capture_id FROM dom WHERE css(node_index, 'h2'))",
            Some(vec!["a.test"]),
        ),
        (
            "SELECT url FROM captures WHERE site='a.test' AND url IN (SELECT c.url FROM captures c JOIN dom d USING(capture_id) WHERE c.site='b.test' AND css(d.node_index, 'h2'))",
            Some(vec!["a.test", "b.test"]),
        ),
        (
            "SELECT d.text FROM search('x') s JOIN dom d USING(capture_id) WHERE s.site='a.test' AND css(d.node_index, 'h2')",
            Some(vec!["a.test"]),
        ),
        (
            "SELECT url FROM captures WHERE site='a.test' AND EXISTS (SELECT css(v.node_index, 'h2') FROM (VALUES ('0a', 5)) v(capture_id, node_index))",
            None,
        ),
        (
            "SELECT * FROM captures WHERE site='a.test' OR http_status=404",
            None,
        ),
        (
            "SELECT * FROM captures WHERE site='a.test' UNION ALL SELECT * FROM captures",
            None,
        ),
        (
            "SELECT * FROM captures WHERE site='a.test' AND capture_id IN (SELECT capture_id FROM dom)",
            Some(vec!["a.test"]),
        ),
        (
            "SELECT * FROM captures WHERE site='a.test' AND url IN (SELECT target_url FROM links)",
            None,
        ),
        (
            "SELECT * FROM captures WHERE site='a.test' AND capture_id NOT IN (SELECT capture_id FROM dom)",
            None,
        ),
        (
            "SELECT url FROM search('x') WHERE site='a.test' AND url IN (SELECT url FROM search('y') WHERE site='b.test')",
            Some(vec!["a.test", "b.test"]),
        ),
        (
            "SELECT (SELECT count(*) FROM search('x') WHERE site='a.test') AS x, (SELECT count(*) FROM search('y') WHERE site='b.test') AS y",
            Some(vec!["a.test", "b.test"]),
        ),
        (
            "SELECT (SELECT count(*) FROM search('x') WHERE site='a.test') AS x, (SELECT count(*) FROM search('y')) AS y",
            None,
        ),
        (
            "SELECT (SELECT count(*) FROM captures WHERE site='a.test') IN (SELECT count(*) FROM captures WHERE site='b.test')",
            Some(vec!["a.test", "b.test"]),
        ),
        (
            "SELECT url FROM captures WHERE site='a.test' AND (SELECT count(*) FROM captures WHERE site='b.test') NOT IN (SELECT count(*) FROM captures WHERE site='c.test')",
            Some(vec!["a.test", "b.test", "c.test"]),
        ),
        (
            "SELECT * FROM (SELECT path AS site FROM captures) WHERE site='a.test'",
            None,
        ),
    ] {
        let q = super::question(sql, super::QueryLimits::of_this_machine().unwrap())
            .await
            .unwrap();
        assert_eq!(
            q.sites().await,
            expected.map(|sites| sites.into_iter().map(String::from).collect()),
            "{sql}"
        );
    }
    let named_like_ours = super::question(
        "SELECT css('h2') FROM (VALUES ('0a', 5)) __css(capture_id, node_index)",
        super::QueryLimits::of_this_machine().unwrap(),
    )
    .await
    .unwrap();
    assert!(named_like_ours.reads_collection);
    assert_eq!(named_like_ours.site_targets().await, None);
    let q = super::question(
        "SELECT * FROM captures WHERE site='example.com' AND url='https://example.com/terms'",
        super::QueryLimits::of_this_machine().unwrap(),
    )
    .await
    .unwrap();
    assert_eq!(
        q.site_targets().await,
        Some(SiteTargets::from([(
            "example.com".to_owned(),
            SiteScope::Urls(BTreeSet::from(["https://example.com/terms".to_owned()]))
        )]))
    );
    let q_in = super::question(
        "SELECT * FROM captures WHERE url IN ('https://example.com/a', 'https://example.com/b')",
        super::QueryLimits::of_this_machine().unwrap(),
    )
    .await
    .unwrap();
    assert_eq!(
        q_in.site_targets().await,
        Some(SiteTargets::from([(
            "example.com".to_owned(),
            SiteScope::Urls(BTreeSet::from([
                "https://example.com/a".to_owned(),
                "https://example.com/b".to_owned(),
            ]))
        )]))
    );
    let q_or = super::question(
        "SELECT * FROM captures WHERE url = 'https://example.com/a' OR site = 'example.com'",
        super::QueryLimits::of_this_machine().unwrap(),
    )
    .await
    .unwrap();
    assert_eq!(
        q_or.site_targets().await,
        Some(SiteTargets::from([(
            "example.com".to_owned(),
            SiteScope::All
        )]))
    );
    let q_join = super::question(
        "SELECT c.url, d.text FROM captures c JOIN dom d USING (capture_id) WHERE c.url = 'https://example.com/a'",
        super::QueryLimits::of_this_machine().unwrap(),
    )
    .await
    .unwrap();
    assert_eq!(
        q_join.site_targets().await,
        Some(SiteTargets::from([(
            "example.com".to_owned(),
            SiteScope::Urls(BTreeSet::from(["https://example.com/a".to_owned()]))
        )]))
    );
}
