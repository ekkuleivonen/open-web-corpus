import { type FormEvent, useState } from "react";
import { Button } from "@/components/ui/button";
import { Dialog, DialogContent, DialogFooter, DialogHeader, DialogTitle } from "@/components/ui/dialog";
import { Input } from "@/components/ui/input";
import { Label } from "@/components/ui/label";
import { useSaveView, useViews } from "@/features/views/queries";
import { columnNotes, isAlreadyExistsViewError, stripViewSchema, validateViewName } from "@/features/views/view-helpers";
import type { Scope } from "@/lib/control";

export type SaveViewDialogProps = {
  scope: Scope;
  sql: string;
  editing?: string;
  onClose: () => void;
  onSaved: (name: string) => void;
};

export function SaveViewDialog({ scope, sql, editing, onClose, onSaved }: SaveViewDialogProps) {
  const viewsQuery = useViews(scope);
  const views = viewsQuery.data ?? [];
  const loaded = !editing || viewsQuery.isSuccess;
  const current = views.find((view) => view.name === editing);
  const saveView = useSaveView(scope);
  const [typedName, setName] = useState(editing ?? "");
  const [typedDescription, setDescription] = useState<string | null>(null);
  const [conflict, setConflict] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);

  const name = stripViewSchema(typedName);
  const description = typedDescription ?? current?.description ?? "";
  const updating = Boolean(editing) && name === editing;
  const nameError = typedName ? validateViewName(name) : null;
  const taken = !updating && !nameError && (views.some((view) => view.name === name) || conflict === name);
  const busy = saveView.isPending;

  async function save(event: FormEvent) {
    event.preventDefault();
    setError(null);
    const request = { name, sql: sql.trim(), description: description.trim(), create_only: false, dry_run: false };
    try {
      let notes = updating && current ? columnNotes(current.columns) : {};
      if (Object.keys(notes).length > 0) {
        const checked = await saveView.mutateAsync({ ...request, column_descriptions: {}, dry_run: true });
        const kept = new Set(checked.columns.map((column) => column.name));
        notes = Object.fromEntries(Object.entries(notes).filter(([column]) => kept.has(column)));
      }
      const saved = await saveView.mutateAsync({
        ...request,
        column_descriptions: notes,
        create_only: !updating && !taken,
      });
      onSaved(saved.name);
      onClose();
    } catch (caught: unknown) {
      const message = caught instanceof Error ? caught.message : String(caught);
      if (!updating && !taken && isAlreadyExistsViewError(message)) setConflict(name);
      else setError(message);
    }
  }

  return (
    <Dialog open onOpenChange={(open) => { if (!open && !busy) onClose(); }}>
      <DialogContent showCloseButton={!busy}>
        <DialogHeader>
          <DialogTitle>{updating ? "Save view" : "Save as view"}</DialogTitle>
        </DialogHeader>
        <form className="space-y-4" onSubmit={(event) => void save(event)}>
          <fieldset className="min-w-0 space-y-4" disabled={busy}>
            <div className="space-y-1.5">
              <Label htmlFor="view-name" className="text-xs">Name</Label>
              <div className="flex items-center">
                <span className="flex h-8 items-center rounded-l-[var(--control-radius)] border border-r-0 border-input bg-muted/50 px-2.5 font-mono text-xs text-muted-foreground">
                  views.
                </span>
                <Input
                  id="view-name"
                  autoFocus={!editing}
                  value={typedName}
                  autoComplete="off"
                  spellCheck={false}
                  aria-invalid={Boolean(nameError)}
                  onChange={(event) => {
                    setName(event.target.value);
                    setError(null);
                  }}
                  className="rounded-l-none font-mono text-xs"
                />
              </div>
              {nameError && <p role="alert" className="text-xs text-destructive-foreground">{nameError}</p>}
              {taken && (
                <p role="alert" className="text-xs text-warning-foreground">
                  views.{name} already exists. Replacing it also replaces its description and column notes.
                </p>
              )}
            </div>
            <div className="space-y-1.5">
              <Label htmlFor="view-description" className="text-xs">
                Description <span className="font-normal text-muted-foreground">(optional)</span>
              </Label>
              <textarea
                id="view-description"
                rows={3}
                value={description}
                onChange={(event) => setDescription(event.target.value)}
                className="w-full rounded-[var(--control-radius)] border border-input bg-transparent px-2.5 py-2 text-xs leading-relaxed outline-none focus-visible:border-ring disabled:opacity-50 dark:bg-input/30"
              />
            </div>
          </fieldset>
          {error && (
            <p role="alert" className="font-mono text-xs text-destructive-foreground wrap-anywhere whitespace-pre-wrap select-text">
              {error}
            </p>
          )}
          <DialogFooter>
            <Button type="button" variant="ghost" size="sm" disabled={busy} onClick={onClose}>
              Cancel
            </Button>
            <Button type="submit" size="sm" variant={taken ? "destructive" : "outline"} disabled={busy || !loaded || !name || Boolean(nameError)}>
              {busy ? "Saving…" : taken ? "Replace view" : "Save view"}
            </Button>
          </DialogFooter>
        </form>
      </DialogContent>
    </Dialog>
  );
}
