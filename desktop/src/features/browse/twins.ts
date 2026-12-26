import type { Selection } from "@/features/agent/bridge";
import { quote, quoteIdentifier } from "@/lib/sql";
import { isReaderFold } from "./selection";

export type Column = { name: string; value: string | null };
export type Twins = {
  count: number | null;
  elements: Element[];
  picked: Element | null;
  source: Element | null;
  columns: Column[];
  sql: (site: string) => string;
};

const MIN_TWINS = 3;
const MAX_COLUMNS = 12;
const MAX_VALUE = 200;
const MAX_TABLE_ROW = 1500;
const NOT_A_RECORD = /^(TD|TH|TBODY|THEAD|TABLE|DT|DD|SPAN|B|I|EM|STRONG|BR|OPTION|P|H[1-6]|BLOCKQUOTE)$/;
const MONEY = /^\s*(?:[£$€¥₩₹]\s?\d|\d[\d.,\s]*\s?(?:€|£|kr|zł|円|元|USD|EUR|GBP)\s*$)/;
const CUT = /(?:…|\.\.\.)\s*$/;

function clean(text: string | null | undefined): string {
  return (text ?? "").replace(/\s+/g, " ").trim();
}

function parentOf(element: Element, root: Element): Element | null {
  let parent = element.parentElement;
  while (parent && parent !== root && isReaderFold(parent)) parent = parent.parentElement;
  return parent && parent !== root ? parent : null;
}

function classesOf(element: Element): string[] {
  return [...element.classList].filter((name) => !/\d{3}/.test(name) && !name.startsWith("owc-"));
}

function escaped(name: string): string {
  return name.replace(/^\d|[^\w-]/g, (char) => (/\d/.test(char) ? `\\3${char} ` : `\\${char}`));
}

function step(element: Element, classes = classesOf(element)): string {
  return element.tagName.toLowerCase() + classes.map((name) => `.${escaped(name)}`).join("");
}

function context(element: Element, root: Element): string[] {
  const steps: string[] = [];
  for (let node = parentOf(element, root); node && steps.length < 3; node = parentOf(node, root)) {
    if (classesOf(node).length > 0 || !/^(DIV|SPAN|TBODY)$/.test(node.tagName)) steps.unshift(step(node));
  }
  return steps;
}

function tagPath(from: Element | null, to: Element, root: Element): string {
  const tags: string[] = [];
  for (let node: Element | null = to; node && node !== from; node = parentOf(node, root)) tags.unshift(node.tagName);
  return tags.join(">");
}

function alike(a: Element, b: Element): boolean {
  const [left, right] = [classesOf(a), classesOf(b)];
  return left.length === 0 && right.length === 0 ? true : left.some((name) => right.includes(name));
}

function factRow(element: Element): Element | null {
  const row = element.closest("tr");
  return row && row.children.length === 2 && row.children[0].tagName === "TH" && row.children[1].tagName === "TD" ? row : null;
}

function rowsLike(element: Element): { record: Element; twins: Element[] } | null {
  for (let row = element.closest("tr"); row; row = row.parentElement?.closest("tr") ?? null) {
    const record = row;
    const table = record.closest("table");
    if (!table || record.children.length < 2 || clean(record.textContent).length > MAX_TABLE_ROW) continue;
    const twins = [...table.querySelectorAll("tr")].filter(
      (other) =>
        other.closest("table") === table &&
        alike(other, record) &&
        other.querySelector("td") !== null &&
        Math.abs(other.children.length - record.children.length) <= 1 &&
        clean(other.textContent) !== "",
    );
    if (twins.length >= MIN_TWINS && twins.includes(record)) return { record, twins };
  }
  return null;
}

function recordOf(first: Element, last: Element, root: Element): { record: Element; twins: Element[] } | null {
  if (factRow(first)) return null;
  let common: Element = first;
  while (!common.contains(last)) common = common.parentElement!;
  const inTable = rowsLike(common);
  if (inTable) return inTable;

  let best: { record: Element; twins: Element[] } | null = null;
  for (let node: Element | null = common; node && node !== root; node = parentOf(node, root)) {
    if (NOT_A_RECORD.test(node.tagName)) continue;
    const record: Element = node;
    const inside = tagPath(record, first, root);
    const outside = tagPath(null, record, root).split(">").slice(-4).join(">");
    const folded = record.closest("details.owc-folded") !== null;
    const twins = [...root.querySelectorAll(record.tagName)].filter(
      (other) =>
        alike(other, record) &&
        (other.closest("details.owc-folded") !== null) === folded &&
        tagPath(null, other, root).split(">").slice(-4).join(">") === outside &&
        (inside === "" ||
          [...other.querySelectorAll(first.tagName)].some((leaf) => tagPath(other, leaf, root) === inside)),
    );
    if (twins.length < MIN_TWINS) continue;
    const settled = best?.record.parentElement?.matches("ul, ol") ?? false;
    if (!best || twins.length === best.twins.length || (twins.length > best.twins.length && !settled)) {
      best = { record, twins };
    }
  }
  return best;
}

function nameFor(leaf: Element, value: string, taken: Set<string>): string {
  const cell = leaf.closest("td");
  const head = cell?.closest("table")?.querySelector("tr:has(th)")?.children[[...cell.parentElement!.children].indexOf(cell)];
  const words = (text: string) => clean(text).toLowerCase().replace(/[^a-z0-9]+/g, "_").replace(/^[_\d]+|_+$/g, "").slice(0, 40);
  const own = classesOf(leaf)
    .map(words)
    .filter((name) => name.length > 2)
    .sort((a, b) => b.length - a.length)[0];
  const base =
    words(factRow(leaf)?.children[0].textContent ?? "") ||
    (head?.tagName === "TH" && words(head.textContent ?? "")) ||
    (MONEY.test(value) && "price") ||
    (leaf.closest("time") && "date") ||
    (leaf.closest("h1, h2, h3, h4, h5, h6") && "title") ||
    own ||
    (leaf.closest("a") && "title") ||
    "text";
  let name = base === "url" ? "link" : base;
  for (let next = 2; taken.has(name); next += 1) name = `${base}_${next}`;
  taken.add(name);
  return name;
}

function leafSelector(leaf: Element, record: Element | null, twins: readonly Element[], root: Element): string {
  const common = classesOf(leaf).filter(
    (name) =>
      twins.length === 0 ||
      twins.filter((twin) => twin.querySelector(`${leaf.tagName}.${escaped(name)}`)).length * 2 > twins.length,
  );
  const steps = [step(leaf, common)];
  for (let node = parentOf(leaf, root); node && node !== record && steps.length < 4; node = parentOf(node, root)) {
    const numbered = node.tagName === "TD" || (node.tagName === "TR" && factRow(leaf) !== null);
    steps.unshift(numbered ? `${node.tagName.toLowerCase()}:nth-of-type(${place(node)})` : step(node, record ? [] : classesOf(node)));
  }
  if (leaf.tagName === "TD") steps[steps.length - 1] = `td:nth-of-type(${place(leaf)})`;
  const selector = steps.join(" ");
  const matches = [...(record ?? root).querySelectorAll(selector)];
  return matches[0] === leaf || leaf.tagName === "TD" ? selector : `${selector}:nth-of-type(${place(leaf)})`;
}

function place(element: Element): number {
  return [...element.parentElement!.children].filter((other) => other.tagName === element.tagName).indexOf(element) + 1;
}

function tidy(text: string): string {
  return `trim(regexp_replace(${text}, '\\s+', ' ', 'g'))`;
}

function matching(selectors: readonly string[]): string {
  return `css(d.node_index, ${quote(selectors.join(", "))})`;
}

function mostlyWraps(element: Element, highlighted: readonly Element[]): boolean {
  const inside = highlighted.filter((other) => other !== element && element.contains(other));
  const own = [...element.childNodes].map((node) => (node.nodeType === 3 ? clean(node.textContent).length : 0));
  return inside.some((other) => clean(other.textContent).length > Math.max(0, ...own));
}

function htmlTwins(highlighted: readonly Element[], root: Element): Twins | null {
  const parts = highlighted.filter((leaf) => !mostlyWraps(leaf, highlighted));
  const leaves = parts
    .filter((leaf) => clean(leaf.textContent).length <= MAX_VALUE && !parts.some((other) => other !== leaf && other.contains(leaf)))
    .slice(0, MAX_COLUMNS);
  if (leaves.length === 0) return null;
  const found = recordOf(highlighted[0], highlighted[highlighted.length - 1], root);
  const twins = found?.twins ?? [];
  const taken = new Set(["url"]);
  const outer = found
    ? [
        ...context(found.record, root),
        step(found.record, classesOf(found.record).filter((name) => twins.every((twin) => twin.classList.contains(name)))),
      ].join(" ")
    : null;
  const fields = leaves.map((leaf) => {
    const inner = leafSelector(leaf, found?.record ?? null, twins, root);
    const cut = (twins.length ? twins.map((twin) => twin.querySelector(inner)) : [leaf]).some(
      (cell) => cell !== null && CUT.test(cell.textContent ?? "") && cell.hasAttribute("title"),
    );
    const value = clean(cut ? leaf.getAttribute("title") ?? leaf.textContent : leaf.textContent);
    return {
      name: nameFor(leaf, value, taken),
      value,
      selector: outer ? `${outer} ${inner}` : inner,
      text: cut ? "coalesce(d.attributes['title'], d.text)" : "d.text",
    };
  });

  const sql = (site: string) => {
    const from = `FROM pages p JOIN dom d USING (capture_id)\n  WHERE p.site = ${quote(site)} AND`;
    if (!outer) {
      const columns = fields.map(
        ({ name, selector, text }) =>
          `  first_value(${tidy(text)} ORDER BY d.node_index) FILTER (WHERE ${matching([selector])}) AS ${quoteIdentifier(name)}`,
      );
      return `SELECT\n${columns.join(",\n")},\n  p.url\n${from} ${matching(fields.map((field) => field.selector))}\nGROUP BY p.url\nHAVING count(*) FILTER (WHERE ${matching([fields[0].selector])}) > 0`;
    }
    const parts = fields.map(
      ({ selector, text }, index) =>
        `field_${index + 1} AS (\n  SELECT d.capture_id, d.node_index, ${tidy(text)} AS value\n  ${from} ${matching([selector])}\n)`,
    );
    const columns = fields.map(
      ({ name }, index) =>
        `  first_value(field_${index + 1}.value ORDER BY field_${index + 1}.node_index) AS ${quoteIdentifier(name)}`,
    );
    const joins = fields.map(
      (_, index) =>
        `LEFT JOIN field_${index + 1} ON field_${index + 1}.capture_id = record.capture_id\n  AND field_${index + 1}.node_index BETWEEN record.node_index AND record.subtree_end_index`,
    );
    const filled = fields.map((_, index) => `count(field_${index + 1}.value)`).join(" + ");
    return `WITH record AS (\n  SELECT p.url, d.capture_id, d.node_index, d.subtree_end_index\n  ${from} ${matching([outer])}\n),\n${parts.join(",\n")}\nSELECT\n${columns.join(",\n")},\n  record.url\nFROM record\n${joins.join("\n")}\nGROUP BY record.url, record.capture_id, record.node_index\nHAVING ${filled} > 0`;
  };
  return {
    count: found ? twins.length : null,
    elements: twins,
    picked: found?.record ?? null,
    source: found?.record ?? leaves[0],
    columns: fields.map(({ name, value }) => ({ name, value })),
    sql,
  };
}

function jsonTwins(values: readonly Extract<Selection, { kind: "json" }>[]): Twins | null {
  const fields = new Map<string, { steps: (string | null)[]; value: string }>();
  for (const { path, raw } of values) {
    if (!fields.has(path)) fields.set(path, { steps: JSON.parse(path) as (string | null)[], value: raw });
  }
  if (fields.size === 0 || fields.size > MAX_COLUMNS) return null;
  const [first, ...rest] = [...fields.values()].map((field) => field.steps);
  const differs = first.findIndex((part, index) => rest.some((steps) => steps[index] !== part));
  const shared = first.slice(0, differs < 0 ? first.length : differs);
  const depth = shared.filter((part) => part === null).length;
  const taken = new Set(["url"]);
  const columns = [...fields].map(([path, { steps, value }]) => {
    const word = [...steps].reverse().find((part) => part !== null) ?? "value";
    const base = word.toLowerCase().replace(/[^a-z0-9]+/g, "_").replace(/^[_\d]+|_+$/g, "") || "value";
    let name = base === "url" ? "link" : base;
    for (let next = 2; taken.has(name); next += 1) name = `${base}_${next}`;
    taken.add(name);
    const parsed = JSON.parse(value) as unknown;
    return { name, path, value: typeof parsed === "string" ? clean(parsed) : value };
  });
  const each = depth > 0 ? `, array_slice(j.array_indices, 1, ${depth})` : "";
  const sql = (site: string) =>
    `SELECT\n${columns
      .map(({ name, path }) => `  max(coalesce(j.string_value, j.raw)) FILTER (WHERE j.path = ${quote(path)}) AS ${quoteIdentifier(name)}`)
      .join(",\n")},\n  p.url\nFROM pages p JOIN json j USING (capture_id)\nWHERE p.site = ${quote(site)} AND j.node_index IS NULL\n  AND j.path IN (${columns.map(({ path }) => quote(path)).join(", ")})\nGROUP BY p.url${each}`;
  return { count: null, elements: [], picked: null, source: null, columns: columns.map(({ name, value }) => ({ name, value })), sql };
}

function csvTwins(values: readonly Extract<Selection, { kind: "csv" }>[], width: number): Twins | null {
  const cells = new Map(values.map((cell) => [cell.columnIndex, cell.value] as const).reverse());
  if (cells.size === 0 || cells.size > MAX_COLUMNS) return null;
  const columns = [...cells].sort(([a], [b]) => a - b).map(([index, value]) => ({ index, name: `col_${index + 1}`, value: clean(value) }));
  const sql = (site: string) =>
    `SELECT\n${columns.map(({ index, name }) => `  c.cells[${index + 1}] AS ${name}`).join(",\n")},\n  p.url\nFROM pages p JOIN csv c USING (capture_id)\nWHERE p.site = ${quote(site)} AND array_length(c.cells) = ${width}`;
  return { count: null, elements: [], picked: null, source: null, columns: columns.map(({ name, value }) => ({ name, value })), sql };
}

export function findTwins(leaves: readonly Element[], root: Element, selections: readonly Selection[]): Twins | null {
  if (root.tagName === "PRE") return null;
  const json = selections.filter((selection) => selection.kind === "json");
  if (json.length > 0) return jsonTwins(json);
  const csv = selections.filter((selection) => selection.kind === "csv");
  if (csv.length > 0) return csvTwins(csv, leaves[0]?.closest("tr")?.querySelectorAll("[data-selection]").length ?? 0);
  return htmlTwins(leaves, root);
}

function wrapped(sql: string): string {
  return `(\n${sql}\n) AS found`;
}

export function rowsSql(sql: string, url: string, columns: readonly Column[]): string {
  const same = columns.map(({ name, value }) => `CASE WHEN ${quoteIdentifier(name)} = ${quote(value ?? "")} THEN 0 ELSE 1 END`);
  return `SELECT * FROM ${wrapped(sql)}\nORDER BY CASE WHEN url = ${quote(url)} THEN 0 ELSE 1 END, ${[...same, "url"].join(", ")}\nLIMIT 50`;
}

export function countSql(sql: string, url: string): string {
  return `SELECT count(*) AS total, count(DISTINCT url) AS pages, count(*) FILTER (WHERE url = ${quote(url)}) AS here FROM ${wrapped(sql)}`;
}
