import type { SelectedElement, Selection } from "@/features/agent/bridge";
import type { Anchor } from "./panel";

export type Pick = { selections: Selection[]; anchor: Anchor };

const MAX_SELECTIONS = 101;
const MAX_TEXT_LENGTH = 5000;
const CONTROL_ESCAPES: Record<string, string> = {
  "\\b": "\\u0008",
  "\\f": "\\u000c",
  "\\n": "\\u000a",
  "\\r": "\\u000d",
  "\\t": "\\u0009",
};
const ELEMENT_NODE = 1;
const TEXT_NODE = 3;

function jsonPosition(path: readonly (string | number)[]): { path: string; arrayIndices: number[] } {
  return {
    path: JSON.stringify(path.map((step) => (typeof step === "number" ? null : step))).replace(
      /\\[bfnrt]|\\\\/g,
      (escape) => CONTROL_ESCAPES[escape] ?? escape,
    ),
    arrayIndices: path.filter((step) => typeof step === "number"),
  };
}

export function selectionKey(selection: Selection): string {
  return JSON.stringify(selection);
}

export function selectionLabel(selection: Selection): string {
  if (selection.kind === "text") return selection.selectedText;
  if (selection.kind === "json") return `${selection.path} ${selection.raw}`;
  if (selection.kind === "csv") return `col ${selection.columnIndex + 1}: ${selection.value}`;
  const { table, fields } = selection;
  const index = fields.node_index ?? fields.value_index ?? fields.row_index ?? "";
  return `${table} #${index} ${fields.text ?? fields.raw ?? ""}`.trim();
}

function clip(text: string): string {
  return text.slice(0, MAX_TEXT_LENGTH);
}

function isFold(element: Element | null): boolean {
  return Boolean(element?.matches("details.owc-folded"));
}

function describe(element: Element): SelectedElement {
  if (element.classList.contains("owc-img-placeholder")) return { tag: "img", id: null, classes: [] };
  return {
    tag: element.tagName.toLowerCase(),
    id: element.getAttribute("id") || null,
    classes: [...element.classList],
  };
}

function elementOf(node: Node): Element | null {
  return node.nodeType === ELEMENT_NODE ? (node as Element) : node.parentElement;
}

function textNodes(range: Range): Text[] {
  const root = range.commonAncestorContainer;
  if (root.nodeType === TEXT_NODE) return [root as Text];
  const walker = root.ownerDocument!.createTreeWalker(root, 4);
  const found: Text[] = [];
  while (walker.nextNode()) {
    const node = walker.currentNode as Text;
    if (range.intersectsNode(node)) found.push(node);
  }
  return found;
}

function selectedText(range: Range, node: Text): string {
  const start = node === range.startContainer ? range.startOffset : 0;
  const end = node === range.endContainer ? range.endOffset : node.data.length;
  return node.data.slice(start, end);
}

function isShown(node: Text): boolean {
  const parent = node.parentElement;
  if (!parent || parent.closest("[hidden], dialog:not([open]), datalist")) return false;
  if (typeof parent.checkVisibility === "function" && !parent.checkVisibility()) return false;
  for (let fold: HTMLDetailsElement | null | undefined = parent.closest("details"); fold; fold = fold.parentElement?.closest("details")) {
    const summary = fold.querySelector(":scope > summary");
    if (!fold.open && !summary?.contains(node)) return false;
  }
  return true;
}

function readText(range: Range, root: Element): Selection[] {
  const nodes = textNodes(range).filter((node) => {
    const summary = node.parentElement?.closest("summary");
    return isShown(node) && !(summary && isFold(summary.parentElement)) && selectedText(range, node).trim() !== "";
  });
  if (nodes.length === 0) return [];
  const text = nodes.map((node) => selectedText(range, node)).join(" ").replace(/\s+/g, " ").trim();

  const first = nodes[0].parentElement!;
  const bounds = root.ownerDocument.createRange();
  bounds.setStartBefore(nodes[0]);
  bounds.setEndAfter(nodes[nodes.length - 1]);
  let common = elementOf(bounds.commonAncestorContainer);
  while (common && common !== root && isFold(common)) common = common.parentElement;

  const ancestors: Element[] = [];
  if (first !== root) {
    for (let node = first.parentElement; node && node !== root; node = node.parentElement) {
      if (!isFold(node)) ancestors.unshift(node);
    }
  }
  return [
    {
      kind: "text",
      selectedText: clip(text),
      element: first === root ? null : describe(first),
      ancestorPath: ancestors.map(describe),
      commonAncestor: common && root !== common && root.contains(common) ? describe(common) : null,
    },
  ];
}

function readValues(range: Range): Selection[] {
  const picked = new Map<string, Selection>();
  for (const node of textNodes(range)) {
    if (!selectedText(range, node).trim()) continue;
    const value = node.parentElement?.closest<HTMLElement>("[data-selection]")?.dataset.selection;
    if (value) picked.set(value, JSON.parse(value) as Selection);
    if (picked.size === MAX_SELECTIONS) break;
  }
  return [...picked.values()];
}

export function readHighlight(container: Element, highlight: globalThis.Selection | null): Selection[] {
  if (!highlight || highlight.isCollapsed || highlight.rangeCount === 0) return [];
  const range = highlight.getRangeAt(0);
  const root = elementOf(range.commonAncestorContainer)?.closest("[data-highlight]");
  if (!root || !container.contains(root)) return [];
  return root.getAttribute("data-highlight") === "values" ? readValues(range) : readText(range, root);
}

export function jsonSelection(path: readonly (string | number)[], value: unknown): Selection {
  return { kind: "json", ...jsonPosition(path), raw: clip(JSON.stringify(value)) };
}

export function csvSelection(rowIndex: number, columnIndex: number, value: string): Selection {
  return { kind: "csv", rowIndex, columnIndex, value: clip(value) };
}
