import { Layers, Plus, X } from "lucide-react";
import { type MouseEvent, type RefObject, useEffect, useState } from "react";
import { Button } from "@/components/ui/button";
import type { Selection } from "@/features/agent/bridge";
import { count } from "@/lib/text";
import { MAX_SELECTIONS, addSelections, readHighlight, selectionKey, selectionLabel } from "./selection";

const HIGHLIGHT_SETTLE_MS = 100;

function useHighlight(content: RefObject<HTMLElement | null>): Selection[] {
  const [highlight, setHighlight] = useState<Selection[]>([]);
  useEffect(() => {
    let timer = 0;
    const read = () => {
      setHighlight(content.current ? readHighlight(content.current, document.getSelection()) : []);
    };
    const settle = () => {
      window.clearTimeout(timer);
      timer = window.setTimeout(read, HIGHLIGHT_SETTLE_MS);
    };
    document.addEventListener("selectionchange", settle);
    return () => {
      window.clearTimeout(timer);
      document.removeEventListener("selectionchange", settle);
    };
  }, [content]);
  return highlight;
}

export function SelectionBar({
  content,
  selections,
  onChange,
  onExtract,
}: {
  content: RefObject<HTMLElement | null>;
  selections: readonly Selection[];
  onChange: (selections: Selection[]) => void;
  onExtract: (selections: Selection[], newResearch: boolean) => void;
}) {
  const highlight = useHighlight(content);
  if (selections.length === 0 && highlight.length === 0) return null;
  const all = addSelections(selections, highlight);
  const full = selections.length >= MAX_SELECTIONS;
  const keepHighlight = (event: MouseEvent) => event.preventDefault();

  return (
    <section
      aria-label="Selections"
      onMouseDown={keepHighlight}
      className="flex shrink-0 flex-wrap items-center gap-2 border-t bg-panel px-4 py-2 text-xs"
    >
      <ul className="flex min-w-0 flex-1 flex-wrap items-center gap-1.5">
        {selections.map((selection) => {
          const label = selectionLabel(selection);
          return (
            <li
              key={selectionKey(selection)}
              className="inline-flex max-w-56 items-center gap-1 rounded-full border bg-background px-2.5 py-0.5 text-[11px]"
            >
              <span className="truncate" title={label}>{label}</span>
              <button
                type="button"
                aria-label={`Remove selection ${label}`}
                onClick={() => onChange(selections.filter((item) => item !== selection))}
                className="rounded-full p-0.5 text-muted-foreground hover:bg-foreground/10 hover:text-foreground"
              >
                <X className="size-3" />
              </button>
            </li>
          );
        })}
        {highlight.length > 0 && (
          <li className="max-w-72 truncate text-muted-foreground" title={highlight.map(selectionLabel).join(" · ")}>
            {highlight.length === 1 ? selectionLabel(highlight[0]) : `${count(highlight.length, "value")} highlighted`}
          </li>
        )}
      </ul>
      <div className="flex shrink-0 items-center gap-1.5">
        {full && <span className="text-muted-foreground">Up to {MAX_SELECTIONS} selections</span>}
        {highlight.length > 0 && (
          <Button type="button" size="xs" variant="outline" disabled={full} onClick={() => onChange(all)}>
            <Plus />
            Add selection
          </Button>
        )}
        {selections.length > 0 && (
          <Button type="button" size="xs" variant="ghost" onClick={() => onChange([])}>
            Clear
          </Button>
        )}
        <Button
          type="button"
          size="xs"
          title="Ask your AI harness to turn these fields into a fleet view"
          onClick={(event) => onExtract(all, event.metaKey || event.ctrlKey)}
        >
          <Layers />
          Extract to View
        </Button>
      </div>
    </section>
  );
}
