import { useState } from "react";
import { Input } from "@/components/ui/input";
import type { ViewColumn } from "@/lib/control";

export function ColumnNote({ column, save }: { column: ViewColumn; save?: (note: string) => void }) {
  const [draft, setDraft] = useState<string | null>(null);
  const note = column.description ?? "";

  function finish() {
    if (draft !== null && draft.trim() !== note) save?.(draft.trim());
    setDraft(null);
  }

  if (!save) return note;
  if (draft === null) {
    return (
      <button
        type="button"
        aria-label={`Edit note on ${column.name}`}
        onClick={() => setDraft(note)}
        className="w-full cursor-text rounded-sm text-left hover:text-foreground"
      >
        {note || <span className="text-muted-foreground/70">Add a note</span>}
      </button>
    );
  }
  return (
    <Input
      autoFocus
      aria-label={`Note on ${column.name}`}
      value={draft}
      onChange={(event) => setDraft(event.target.value)}
      onBlur={finish}
      onKeyDown={(event) => {
        if (event.key === "Enter") finish();
        if (event.key === "Escape") {
          event.stopPropagation();
          setDraft(null);
        }
      }}
      className="h-6 text-xs"
    />
  );
}
