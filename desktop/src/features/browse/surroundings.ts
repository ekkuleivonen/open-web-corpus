import type { SimilarCapture } from "@/features/agent/bridge";
import type { SelectionsPage } from "@/features/agent/state";
import { type Scope, control } from "@/lib/control";
import { quote } from "@/lib/sql";
import { isReaderFold } from "./selection";

const MAX_EXCERPT = 5_000;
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

export function excerptAround(leaves: readonly Element[], root: Element): string {
  let node = leaves[0];
  if (!node || root.getAttribute("data-highlight") !== "text") return "";
  while (!node.contains(leaves[leaves.length - 1])) node = node.parentElement!;
  if (node === root) return root.innerHTML.slice(0, MAX_EXCERPT);
  let html = original(node);
  while (node.parentElement && node.parentElement !== root && html.length < MAX_EXCERPT) {
    const parent: Element = node.parentElement;
    if (isReaderFold(parent)) {
      node = parent;
      continue;
    }
    const whole = parent.innerHTML.length < MAX_EXCERPT * 3 ? original(parent) : "";
    if (whole && whole.length <= MAX_EXCERPT) {
      html = whole;
      node = parent;
      continue;
    }
    const parts = [html];
    let size = html.length;
    let [before, after] = [node.previousElementSibling, node.nextElementSibling];
    while (before || after) {
      const next = after ? original(after) : "";
      const last = before ? original(before) : "";
      if (size + next.length + last.length > MAX_EXCERPT) break;
      if (next) parts.push(next);
      if (last) parts.unshift(last);
      size += next.length + last.length;
      [before, after] = [before?.previousElementSibling ?? null, after?.nextElementSibling ?? null];
    }
    const shell = parent.cloneNode(false) as Element;
    const inside = `${before ? "…" : ""}${parts.join("")}${after ? "…" : ""}`;
    return shell.outerHTML.replace(/<\/[^>]*>$/, (end) => `${inside}${end}`);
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
