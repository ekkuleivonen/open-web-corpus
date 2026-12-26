import { type RefObject, useEffect, useState } from "react";
import type { Selection } from "@/features/agent/bridge";
import type { Anchor } from "./panel";
import { type Highlighted, readHighlight } from "./selection";
import { type Twins, findTwins } from "./twins";

export type Pick = { selections: Selection[]; twins: Twins | null; anchor: Anchor };

const SETTLE_MS = 100;
const PAINT = "owc-picked";

function anchorOf(range: Range, content: Element) {
  const words = range.getBoundingClientRect();
  const area = content.getBoundingClientRect();
  return {
    top: Math.max(words.top, area.top),
    bottom: Math.min(words.bottom, area.bottom),
    left: Math.max(words.left, area.left),
  };
}

function twinsOf(read: Highlighted): Twins | null {
  try {
    return findTwins(read.leaves, read.root, read.selections);
  } catch {
    return null;
  }
}

function paint(range: Range | null) {
  if (typeof CSS === "undefined" || !("highlights" in CSS)) return;
  if (range) CSS.highlights.set(PAINT, new Highlight(range));
  else CSS.highlights.delete(PAINT);
}

export function useHighlight(content: RefObject<HTMLElement | null>) {
  const [pick, setPick] = useState<Pick | null>(null);
  const [range, setRange] = useState<Range | null>(null);

  function drop() {
    document.getSelection()?.removeAllRanges();
    setPick(null);
    setRange(null);
  }

  useEffect(() => {
    let timer = 0;
    let dragging = false;
    const inPanel = (node: Element | null) => Boolean(node?.closest("[data-highlight-panel]"));
    const update = () => {
      if (dragging || !content.current || inPanel(document.activeElement)) return;
      const highlight = document.getSelection();
      const read = readHighlight(content.current, highlight);
      if (!read) {
        setPick(null);
        setRange(null);
        return;
      }
      const next = highlight!.getRangeAt(0).cloneRange();
      setRange(next);
      setPick({
        selections: read.selections,
        twins: twinsOf(read),
        anchor: anchorOf(next, content.current),
      });
    };
    const settle = () => {
      window.clearTimeout(timer);
      timer = window.setTimeout(update, SETTLE_MS);
    };
    const press = (event: Event) => {
      dragging = !inPanel(event.target as Element);
    };
    const release = () => {
      dragging = false;
      settle();
    };
    document.addEventListener("selectionchange", settle);
    document.addEventListener("mousedown", press, true);
    document.addEventListener("mouseup", release, true);
    return () => {
      window.clearTimeout(timer);
      document.removeEventListener("selectionchange", settle);
      document.removeEventListener("mousedown", press, true);
      document.removeEventListener("mouseup", release, true);
    };
  }, [content]);

  useEffect(() => {
    if (!range) return;
    paint(range);
    const follow = () => {
      if (content.current) {
        const anchor = anchorOf(range, content.current);
        setPick((current) => current && { ...current, anchor });
      }
    };
    window.addEventListener("scroll", follow, true);
    window.addEventListener("resize", follow);
    return () => {
      paint(null);
      window.removeEventListener("scroll", follow, true);
      window.removeEventListener("resize", follow);
    };
  }, [content, range]);

  return { pick, drop };
}
