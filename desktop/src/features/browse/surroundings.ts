import type { SimilarCapture } from "@/features/agent/bridge";
import type { SelectionsPage } from "@/features/agent/state";
import { type Scope, control } from "@/lib/control";
import { quote } from "@/lib/sql";
import { isReaderFold } from "./selection";

const MAX_EXCERPT_BYTES = 5_000;
const BEFORE_WORDS = 500;
const MAX_CANDIDATES = 300;
const SIMILAR_PAGES = 5;

function original(element: Element): string {
  const copy = element.cloneNode(true) as Element;
  for (const fold of copy.querySelectorAll("details.owc-folded")) fold.replaceWith(...[...fold.children].slice(1));
  for (const image of copy.querySelectorAll(".owc-img-placeholder")) {
    const plain = copy.ownerDocument.createElement("img");
    plain.setAttribute("alt", image.textContent ?? "");
    image.replaceWith(plain);
  }
  for (const link of [copy, ...copy.querySelectorAll("[data-owc-url]")]) link.removeAttribute("data-owc-url");
  return copy.outerHTML.replace(/\s+/g, " ");
}

function bytes(text: string): number {
  return new TextEncoder().encode(text).length;
}

function clip(html: string): string {
  if (bytes(html) <= MAX_EXCERPT_BYTES) return html;
  const cut = new TextEncoder().encode(html).slice(0, MAX_EXCERPT_BYTES);
  return `${new TextDecoder().decode(cut).replace(/\uFFFD+$/, "")}…`;
}

function clipAround(html: string, words: string): string {
  if (bytes(html) <= MAX_EXCERPT_BYTES) return html;
  const escaped = words.replace(/&/g, "&amp;").replace(/</g, "&lt;").replace(/>/g, "&gt;");
  const start = Math.max(0, html.indexOf(escaped) - BEFORE_WORDS);
  return start === 0 ? clip(html) : `…${clip(html.slice(start).replace(/^[\uDC00-\uDFFF]/, ""))}`;
}

function childAround(parent: Element, leaf: Element): Element {
  let node = leaf;
  while (node.parentElement !== parent) node = node.parentElement!;
  return node;
}

export function excerptAround(leaves: readonly Element[], root: Element, words: string): string {
  if (leaves.length === 0 || root.getAttribute("data-highlight") !== "text") return "";
  if (leaves.includes(root)) return clipAround(original(root).replace(/^<[^>]*>|<\/[^>]*>$/g, ""), words);
  const end = leaves[leaves.length - 1];
  let common = leaves[0];
  while (!common.contains(end)) common = common.parentElement!;
  let [first, last] = [common, common];
  let html = common === root ? "" : original(common);
  if (common === root || (bytes(html) > MAX_EXCERPT_BYTES && !leaves.includes(common))) {
    [first, last] = [childAround(common, leaves[0]), childAround(common, end)];
    html = "";
    for (let node: Element | null = first; node; node = node === last ? null : node.nextElementSibling) html += original(node);
  }
  if (bytes(html) > MAX_EXCERPT_BYTES) return clipAround(leaves.map(original).join("…"), words);

  while (first !== root) {
    const parent: Element = first.parentElement!;
    if (isReaderFold(parent)) {
      [first, last] = [parent, parent];
      continue;
    }
    if (parent !== root && parent.innerHTML.length < MAX_EXCERPT_BYTES * 3) {
      const whole = original(parent);
      if (bytes(whole) <= MAX_EXCERPT_BYTES) {
        html = whole;
        [first, last] = [parent, parent];
        continue;
      }
    }
    const shell = parent === root ? "" : (parent.cloneNode(false) as Element).outerHTML;
    let size = bytes(html) + bytes(shell);
    if (size > MAX_EXCERPT_BYTES) return html;
    let [before, after] = [first.previousElementSibling, last.nextElementSibling];
    while (before || after) {
      const next = after ? original(after) : "";
      const previous = before ? original(before) : "";
      size += bytes(next) + bytes(previous);
      if (size > MAX_EXCERPT_BYTES) break;
      html = `${previous}${html}${next}`;
      [before, after] = [before?.previousElementSibling ?? null, after?.nextElementSibling ?? null];
    }
    const inside = `${before ? "…" : ""}${html}${after ? "…" : ""}`;
    if (parent === root) return inside;
    return shell.replace(/<\/[^>]*>$/, (close) => `${inside}${close}`);
  }
  return html;
}

export function similarSql(page: SelectionsPage, table: "dom" | "json"): string {
  const part = table === "dom" ? "d.name || '.' || coalesce(d.attributes['class'], '')" : "d.path";
  const only = table === "dom" ? " AND d.kind = 'element'" : "";
  const site = quote(page.site);
  const capture = quote(page.captureId);
  return `WITH own AS (
  SELECT DISTINCT ${part} AS part
  FROM captures c JOIN ${table} d USING (capture_id)
  WHERE c.site = ${site} AND c.capture_id = ${capture}${only}
), other AS (
  SELECT DISTINCT p.capture_id, p.url, ${part} AS part
  FROM (
    SELECT capture_id, url FROM pages
    WHERE site = ${site} AND url <> ${quote(page.url)}
    ORDER BY CASE WHEN host = ${quote(new URL(page.url).hostname)} THEN 0 ELSE 1 END, capture_id
    LIMIT ${MAX_CANDIDATES}
  ) p JOIN ${table} d ON d.capture_id = p.capture_id${only}
)
SELECT other.capture_id, other.url
FROM other LEFT JOIN own ON own.part = other.part
GROUP BY other.capture_id, other.url
HAVING count(own.part) > 0
ORDER BY count(own.part) * 1.0 / (count(*) + (SELECT count(*) FROM own) - count(own.part)) DESC, other.url
LIMIT ${SIMILAR_PAGES}`;
}

export async function similarCaptures(
  scope: Scope,
  page: SelectionsPage,
  table: "dom" | "json" | null,
  signal: AbortSignal,
): Promise<SimilarCapture[]> {
  if (!table) return [];
  try {
    const { rows } = await control.sql(similarSql(page, table), signal, scope);
    return rows.map(([captureId, url]) => ({ captureId: String(captureId), url: String(url) }));
  } catch {
    return [];
  }
}
