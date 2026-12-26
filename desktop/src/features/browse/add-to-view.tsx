import { Layers } from "lucide-react";
import { type RefObject, useState } from "react";
import { Button } from "@/components/ui/button";
import { Select } from "@/components/ui/select";
import { useViews } from "@/features/views/queries";
import type { Scope, ViewInfo } from "@/lib/control";
import { count } from "@/lib/text";
import { CommentBox, Panel } from "./panel";
import { type Pick, viewChoices } from "./record";
import { selectionLabel } from "./selection";

export type RecordRequest = Pick & { comment: string; view: ViewInfo | null };

export function AddToView({
  scope,
  site,
  pick,
  keep,
  onFind,
  onClose,
}: {
  scope: Scope;
  site: string;
  pick: Pick;
  keep: RefObject<boolean>;
  onFind: (request: RecordRequest) => void;
  onClose: () => void;
}) {
  const [comment, setComment] = useState("");
  const [name, setName] = useState("");
  const choices = viewChoices(useViews(scope).data ?? [], site);
  const { selections } = pick;
  const label = selections.length === 1 ? selectionLabel(selections[0]) : count(selections.length, "value");

  function find() {
    onFind({ ...pick, comment, view: choices.find((choice) => choice.view.name === name)?.view ?? null });
  }

  return (
    <Panel title="Add to view" anchor={pick.anchor} width={320} escapeAnywhere onClose={onClose}>
      <p className="line-clamp-2 text-muted-foreground wrap-anywhere">{label}</p>
      <CommentBox
        label="What you want from this record"
        placeholder="Optional: what do you want? Such as “only title and price”"
        value={comment}
        onChange={(value) => {
          keep.current = value.trim() !== "";
          setComment(value);
        }}
        onSubmit={find}
      />
      <div className="flex items-center justify-between gap-2">
        <div className="min-w-0 flex-1">
          <Select aria-label="View" value={name} onChange={(event) => setName(event.target.value)}>
            <option value="">New view</option>
            {choices.map(({ view, blocked }) => (
              <option key={view.name} value={view.name} disabled={blocked !== null}>
                {blocked ? `${view.name} (${blocked})` : view.name}
              </option>
            ))}
          </Select>
        </div>
        <Button
          type="button"
          size="sm"
          title="Your AI harness reads the highlighted text and looks for such records on this site"
          onClick={find}
        >
          <Layers />
          Find record
        </Button>
      </div>
    </Panel>
  );
}
