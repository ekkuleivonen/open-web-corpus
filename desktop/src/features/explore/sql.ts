import type { Value } from "@/lib/control";
import { quote } from "@/lib/sql";

export const portion = 50;

function limit(offset: number) {
  return `LIMIT ${portion + 1} OFFSET ${offset}`;
}

function pages(condition: string) {
  return `FROM (
  SELECT site, host, path, url, redirect_url,
         row_number() OVER (PARTITION BY url ORDER BY observed_at DESC, capture_id) AS newest
  FROM captures WHERE NOT flagged AND ${condition}
)
WHERE newest = 1 AND redirect_url IS NULL`;
}

export function siteSql(term: string) {
  return `SELECT site ${pages(`site = site_of(${quote(term)})`)} LIMIT 1`;
}

function like(text: string, anywhere = false) {
  const pattern = (anywhere ? "%" : "") + text.replace(/[\\%_]/g, "\\$&") + "%";
  return `LIKE ${quote(pattern)} ESCAPE '\\'`;
}

export function suggestionsSql(text: string) {
  return `SELECT DISTINCT site ${pages(`site ${like(text, true)}`)} ORDER BY site LIMIT 10`;
}

export function linkedSitesSql(site: string) {
  return `SELECT destination, sources FROM (
  SELECT site_of(l.target_host) AS destination, count(DISTINCT c.url) AS sources
  FROM captures c JOIN links l USING (capture_id)
  WHERE c.site = ${quote(site)}
  GROUP BY site_of(l.target_host)
)
WHERE destination IN (SELECT site ${pages(`site <> ${quote(site)}`)})
ORDER BY sources DESC, destination LIMIT 15`;
}

export function hostsSql(site: string, offset: number) {
  return `SELECT DISTINCT host ${pages(`site = ${quote(site)}`)} ORDER BY host ${limit(offset)}`;
}

export function branchSql(site: string, host: string, prefix: string, offset: number) {
  const filter = `site = ${quote(site)} AND host = ${quote(host)} AND path ${like(prefix)}`;
  return `SELECT DISTINCT
  CASE WHEN strpos(rest, '/') > 0 THEN split_part(rest, '/', 1) || '/' END AS branch,
  CASE WHEN strpos(rest, '/') = 0 THEN url END AS page_url
FROM (SELECT url, substr(path, ${prefix.length + 1}) AS rest ${pages(filter)})
ORDER BY branch, page_url ${limit(offset)}`;
}

export function historySql(site: string, url: string, offset: number) {
  return `SELECT capture_id, observed_at, http_status, flags, redirect_url, media_type, format, crawl, peer, has_body,
       content_sha256, lead(content_sha256) OVER (ORDER BY observed_at DESC, capture_id) AS previous_hash
FROM captures WHERE site = ${quote(site)} AND url = ${quote(url)}
ORDER BY observed_at DESC, capture_id ${limit(offset)}`;
}

function flagNames(text: string): string {
  try {
    return JSON.parse(text).join(", ");
  } catch {
    return text;
  }
}

export function capture(row: Value[]) {
  const [id, time, status, flags, redirect, media, format, crawl, peer, body, hash, previous] = row;
  return {
    id: String(id), time: String(time), outcome: status === null ? "No response" : `HTTP ${status}`,
    flags: flagNames(String(flags)), redirect, media, format, crawl, peer, body,
    change: hash && previous ? hash === previous ? "Unchanged" : "Changed" : null,
  };
}

export type Capture = ReturnType<typeof capture>;
export type Structure = { tag: string } | { path: string } | { column: number };

function source(table: string, site: string, id: string) {
  return `FROM captures c JOIN ${table} e USING (capture_id)
WHERE c.site = ${quote(site)} AND c.capture_id = ${quote(id)}`;
}

export function documentSql(site: string, id: string) {
  return `SELECT e.parse_error ${source("documents", site, id)} LIMIT 1`;
}

export type Tree = "dom" | "json";

export function nodesSql(site: string, id: string, tree: Tree, parent: number | null, offset: number) {
  const children = `${source(tree, site, id)} AND e.parent_index ${parent === null ? "IS NULL" : `= ${parent}`}`;
  if (tree === "json") {
    return `SELECT value_index, kind, path, array_indices, node_index, substr(raw, 1, 2049)
FROM (SELECT e.* ${children} ORDER BY e.value_index ${limit(offset)})
ORDER BY value_index`;
  }
  return `SELECT e.node_index, e.kind, e.name, e.subtree_end_index,
       CASE WHEN octet_length(array_to_string(map_keys(e.attributes), ','))
               + octet_length(array_to_string(map_values(e.attributes), ',')) <= 2048 THEN e.attributes END,
       substr(e.value, 1, 2049)
${children} AND e.sibling_index BETWEEN ${offset} AND ${offset + portion}
ORDER BY e.node_index LIMIT ${portion + 1}`;
}

export const columns = 12;

export function cellsSql(site: string, id: string, first: number, offset: number) {
  const cells = Array.from({ length: columns }, (_, i) => `substr(e.cells[${first + i}], 1, 2049)`);
  return `SELECT e.row_index, cardinality(e.cells), ${cells.join(", ")}
${source("csv", site, id)} AND e.row_index BETWEEN ${offset} AND ${offset + portion}
ORDER BY e.row_index LIMIT ${portion + 1}`;
}

export function matchingSql(site: string, structure: Structure) {
  const [table, fields, condition, order] = "tag" in structure
    ? ["dom", "e.name, e.text", `e.kind = 'element' AND e.name = ${quote(structure.tag)}`, "node_index"]
    : "path" in structure
      ? ["json", "e.path, e.array_indices, e.raw", `e.path = ${quote(structure.path)}`, "value_index"]
      : ["csv", `e.row_index, e.cells[${structure.column}] AS cell`, `e.cells[${structure.column}] IS NOT NULL`, "row_index"];
  return `SELECT c.url, c.observed_at, c.capture_id,
       ${fields}
FROM captures c JOIN ${table} e USING (capture_id)
WHERE c.site = ${quote(site)}
  AND ${condition}
ORDER BY c.observed_at DESC, c.capture_id, e.${order}
LIMIT 100`;
}
