import type { Selection } from "@/features/agent/bridge";
import { quote, quoteIdentifier } from "@/lib/sql";
import { isReaderFold } from "./selection";

export type Column = { name: string; value: string | null };
export type Twins = {
  count: number | null;
  picked: Element[];
  alike: Element[];
  source: Element | null;
  columns: Column[];
  sql: (site: string) => string;
};

const MIN_TWINS = 3;
const MAX_COLUMNS = 12;
const MAX_VALUE = 200;
const MAX_LEAVES = 60;
const MAX_TABLE_ROW = 1500;
const NOT_A_RECORD = /^(TD|TH|TBODY|THEAD|TABLE|DT|DD|SPAN|B|I|EM|STRONG|BR|OPTION|P|H[1-6]|BLOCKQUOTE)$/;
const INLINE = /^(A|ABBR|B|BDI|CITE|CODE|EM|I|KBD|MARK|Q|S|SMALL|SPAN|STRONG|SUB|SUP|TIME|U)$/;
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
  return [...name]
    .map((char, index) => {
      const leading = index === 0 || (index === 1 && name.startsWith("-"));
      if (/[\d]/.test(char) && leading) return `\\${char.codePointAt(0)!.toString(16)} `;
      return name !== "-" && /[\w-]|[^\x00-\x7f]/.test(char) ? char : `\\${char}`;
    })
    .join("");
}

function step(element: Element, classes = classesOf(element)): string {
  return element.tagName.toLowerCase() + classes.map((name) => `.${escaped(name)}`).join("");
}

function place(element: Element): number {
  const unfolded = (child: Element) => (isReaderFold(child) ? child.children[1] ?? child : child);
  const holder = isReaderFold(element.parentElement) ? element.parentElement!.parentElement : element.parentElement;
  const alike = [...(holder?.children ?? [])].map(unfolded).filter((other) => other.tagName === element.tagName);
  return alike.indexOf(element) + 1;
}

type Step = { element: Element; css: string };

function firstFitting(steps: readonly Step[], fits: (selector: string) => boolean): string {
  const css = steps.map((part) => part.css);
  for (let index = steps.length; index >= 0; index -= 1) {
    if (index < steps.length && !css[index].includes(":nth-of-type")) css[index] += `:nth-of-type(${place(steps[index].element)})`;
    if (fits(css.join(" "))) break;
  }
  return css.join(" ");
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
  const cssOf = (node: Element, classes: string[]) =>
    node.tagName === "TD" || (node.tagName === "TR" && factRow(leaf) !== null)
      ? `${node.tagName.toLowerCase()}:nth-of-type(${place(node)})`
      : step(node, classes);
  const steps: Step[] = [{ element: leaf, css: cssOf(leaf, common) }];
  for (let node = parentOf(leaf, root); node && node !== record && steps.length < 4; node = parentOf(node, root)) {
    steps.unshift({ element: node, css: cssOf(node, record ? [] : classesOf(node)) });
  }
  return firstFitting(steps, (selector) => (record ?? root).querySelector(selector) === leaf);
}

function selected(selector: string, record: Element, root: Element): Element[] {
  return [...root.querySelectorAll(selector)].filter((other) => record.tagName !== "TR" || other.querySelector("td") !== null);
}

function recordSelector(record: Element, twins: readonly Element[], root: Element): string {
  const fits = (selector: string) => selected(selector, record, root).length === twins.length;
  const shared = (elements: readonly Element[]) =>
    step(elements[0], classesOf(elements[0]).filter((name) => elements.every((element) => element.classList.contains(name))));
  const steps = [shared([record, ...twins])];
  const holders: (Element | null)[] = [null];
  let level: Element[] = [record, ...twins];
  while (steps.length < 6 && (steps.length < 2 || !fits(steps.join(" > ")))) {
    const parents = level.map((element) => parentOf(element, root));
    const first = parents[0];
    if (!first || parents.some((parent) => parent?.tagName !== first.tagName)) break;
    level = parents as Element[];
    steps.unshift(shared(level));
    holders.unshift(level.every((element) => element === first) ? first : null);
  }
  for (const [index, holder] of holders.entries()) {
    if (fits(steps.join(" > "))) break;
    if (holder) steps[index] += `:nth-of-type(${place(holder)})`;
  }
  return steps.join(" > ");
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
  return inside.some((other) => !INLINE.test(other.tagName) || clean(other.textContent).length > Math.max(0, ...own));
}

function found(highlighted: readonly Element[], root: Element): { record: Element; twins: Element[]; selector: string } | null {
  const [first, last] = [highlighted[0], highlighted[highlighted.length - 1]];
  const own = recordOf(first, first, root);
  const whole = recordOf(first, last, root);
  const several = own && !own.record.contains(last) && own.twins.some((twin) => twin.contains(last));
  const match = several && (!whole || own.twins.filter((twin) => whole.record.contains(twin)).length >= MIN_TWINS) ? own : whole;
  if (!match) return null;
  const selector = recordSelector(match.record, match.twins, root);
  const twins = selected(selector, match.record, root);
  return twins.length >= MIN_TWINS && twins.includes(match.record) ? { record: match.record, twins, selector } : null;
}

function htmlTwins(highlighted: readonly Element[], root: Element): Twins | null {
  const match = found(highlighted, root);
  const record = match?.record ?? null;
  const twins = match?.twins ?? [];
  const inside = highlighted.filter((leaf) => !record || record.contains(leaf)).slice(0, MAX_LEAVES);
  const parts = inside.filter((leaf) => !mostlyWraps(leaf, inside));
  const leaves = parts
    .filter((leaf) => clean(leaf.textContent).length <= MAX_VALUE && !parts.some((other) => other !== leaf && other.contains(leaf)))
    .slice(0, MAX_COLUMNS);
  if (leaves.length === 0 || (!record && leaves.every((leaf) => leaf.tagName === "P" && classesOf(leaf).length === 0))) return null;
  const outer = match?.selector ?? null;
  const taken = new Set(["url"]);
  const fields = leaves.map((leaf) => {
    const inner = leaf === record ? null : leafSelector(leaf, record, twins, root);
    const cut = (twins.length ? twins.map((twin) => (inner ? twin.querySelector(inner) : twin)) : [leaf]).some(
      (cell) => cell !== null && CUT.test(cell.textContent ?? "") && cell.hasAttribute("title"),
    );
    const value = clean(cut ? leaf.getAttribute("title") ?? leaf.textContent : leaf.textContent);
    return {
      name: nameFor(leaf, value, taken),
      value,
      inner,
      selector: [outer, inner].filter(Boolean).join(" "),
      text: cut ? "coalesce(d.attributes['title'], d.text)" : "d.text",
    };
  });

  const elements = twins.filter((twin) => fields.some(({ inner }) => inner === null || twin.querySelector(inner)));
  if (record && elements.length < MIN_TWINS) return null;

  const sql = (site: string) => {
    const from = `FROM pages p JOIN dom d USING (capture_id)\n  WHERE p.site = ${quote(site)} AND`;
    const values = fields.map(
      ({ selector, text }, index) => `    CASE WHEN ${matching([selector])} THEN ${tidy(text)} END AS value_${index + 1}`,
    );
    const columns = fields.map(
      ({ name }, index) =>
        `  first_value(value_${index + 1} ORDER BY field.node_index) FILTER (WHERE value_${index + 1} IS NOT NULL) AS ${quoteIdentifier(name)}`,
    );
    const field = `field AS (\n  SELECT p.url, d.capture_id, d.node_index,\n${values.join(",\n")}\n  ${from} ${matching([...new Set(fields.map((part) => part.selector))])}\n)`;
    if (!outer) {
      return `WITH ${field}\nSELECT\n${columns.join(",\n")},\n  field.url\nFROM field\nGROUP BY field.url\nHAVING count(value_1) > 0`;
    }
    return `WITH record AS (\n  SELECT p.url, d.capture_id, d.node_index, d.subtree_end_index\n  ${from} ${matching([outer])}\n),\n${field}\nSELECT\n${columns.join(",\n")},\n  record.url\nFROM record JOIN field ON field.capture_id = record.capture_id\n  AND field.node_index BETWEEN record.node_index AND record.subtree_end_index\nGROUP BY record.url, record.capture_id, record.node_index`;
  };
  return {
    count: record ? elements.length : null,
    picked: leaves,
    alike: elements
      .filter((twin) => twin !== record)
      .flatMap((twin) => fields.flatMap(({ inner }) => (inner === null ? twin : twin.querySelector(inner)) ?? [])),
    source: record ?? leaves[0],
    columns: fields.map(({ name, value }) => ({ name, value })),
    sql,
  };
}

function shownJson(raw: string): string {
  return raw.startsWith('"') && raw.endsWith('"') && raw.length > 1 ? clean(JSON.parse(raw) as string) : raw;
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
    return { name, path, value: shownJson(value) };
  });
  const each = depth > 0 ? `, array_slice(j.array_indices, 1, ${depth})` : "";
  const sql = (site: string) =>
    `SELECT\n${columns
      .map(({ name, path }) => `  max(coalesce(j.string_value, j.raw)) FILTER (WHERE j.path = ${quote(path)}) AS ${quoteIdentifier(name)}`)
      .join(",\n")},\n  p.url\nFROM pages p JOIN json j USING (capture_id)\nWHERE p.site = ${quote(site)} AND j.node_index IS NULL\n  AND j.path IN (${columns.map(({ path }) => quote(path)).join(", ")})\nGROUP BY p.url${each}`;
  return { count: null, picked: [], alike: [], source: null, columns: columns.map(({ name, value }) => ({ name, value })), sql };
}

function csvTwins(values: readonly Extract<Selection, { kind: "csv" }>[], width: number): Twins | null {
  const cells = new Map(values.map((cell) => [cell.columnIndex, cell.value] as const).reverse());
  if (cells.size === 0 || cells.size > MAX_COLUMNS) return null;
  const columns = [...cells].sort(([a], [b]) => a - b).map(([index, value]) => ({ index, name: `col_${index + 1}`, value: clean(value) }));
  const sql = (site: string) =>
    `SELECT\n${columns.map(({ index, name }) => `  c.cells[${index + 1}] AS ${name}`).join(",\n")},\n  p.url\nFROM pages p JOIN csv c USING (capture_id)\nWHERE p.site = ${quote(site)} AND array_length(c.cells) = ${width}`;
  return { count: null, picked: [], alike: [], source: null, columns: columns.map(({ name, value }) => ({ name, value })), sql };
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

const SHOWN_ROWS = 25;

export function rowsSql(sql: string, url: string, columns: readonly Column[], here: boolean): string {
  const same = columns.map(({ name, value }) => `CASE WHEN ${quoteIdentifier(name)} = ${quote(value ?? "")} THEN 0 ELSE 1 END`);
  const names = columns.map(({ name }) => quoteIdentifier(name));
  const order = here ? [...same, ...names, "1"] : ["url", ...names, "1"];
  return `SELECT * FROM ${wrapped(sql)}\nWHERE url ${here ? "=" : "<>"} ${quote(url)}\nORDER BY ${order.join(", ")}\nLIMIT ${SHOWN_ROWS}`;
}

export function countSql(sql: string, url: string): string {
  return `SELECT count(*) AS total, count(DISTINCT url) AS pages, count(*) FILTER (WHERE url = ${quote(url)}) AS here FROM ${wrapped(sql)}`;
}
