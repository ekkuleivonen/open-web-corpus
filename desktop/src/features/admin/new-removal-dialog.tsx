import { type FormEvent, useState } from "react";
import { Button } from "@/components/ui/button";
import { Dialog, DialogContent, DialogDescription, DialogHeader, DialogTitle } from "@/components/ui/dialog";
import { FormError } from "@/components/ui/form-error";
import { Input } from "@/components/ui/input";
import { Label } from "@/components/ui/label";
import { Segmented } from "@/components/ui/segmented";
import { Textarea } from "@/components/ui/textarea";
import type { RemovalKind } from "@/lib/control";
import { useRemove } from "./queries";

const kinds: { value: RemovalKind; label: string; target: string; placeholder: string; effect: string }[] = [
  {
    value: "page",
    label: "Page",
    target: "Address",
    placeholder: "https://forum.example.net/thread/9912",
    effect: "Removes the page and all its captures. It will not be fetched again.",
  },
  {
    value: "host",
    label: "Host",
    target: "Host name",
    placeholder: "leaks.example.net",
    effect: "Removes everything captured from the host. It will not be fetched again.",
  },
  {
    value: "capture",
    label: "Capture",
    target: "Capture id",
    placeholder: "cap-88e1…03bb",
    effect: "Removes this one capture. The page's other captures stay.",
  },
];

type NewRemovalDialogProps = {
  open: boolean;
  onOpenChange: (open: boolean) => void;
};

export function NewRemovalDialog({ open, onOpenChange }: NewRemovalDialogProps) {
  return (
    <Dialog open={open} onOpenChange={onOpenChange}>
      <DialogContent>
        <DialogHeader>
          <DialogTitle>New removal</DialogTitle>
          <DialogDescription>
            Takes content out of the corpus at once, on your word alone. The removal is public under your member id, and
            another admin can lift it.
          </DialogDescription>
        </DialogHeader>
        <RemovalForm onDone={() => onOpenChange(false)} />
      </DialogContent>
    </Dialog>
  );
}

function RemovalForm({ onDone }: { onDone: () => void }) {
  const [kind, setKind] = useState<RemovalKind>("page");
  const [target, setTarget] = useState("");
  const [note, setNote] = useState("");
  const remove = useRemove();
  const chosen = kinds.find((candidate) => candidate.value === kind) ?? kinds[0];

  function submit(event: FormEvent) {
    event.preventDefault();
    remove.mutate({ targetKind: kind, target: target.trim(), note: note.trim() || null }, { onSuccess: onDone });
  }

  return (
    <form onSubmit={submit} className="space-y-4">
      <Segmented label="What to remove" value={kind} options={kinds} onChange={setKind} />
      <div className="space-y-1.5">
        <Label htmlFor="removal-target" className="text-xs">
          {chosen.target}
        </Label>
        <Input
          id="removal-target"
          autoFocus
          value={target}
          onChange={(event) => setTarget(event.target.value)}
          placeholder={chosen.placeholder}
          className="font-mono text-xs"
          required
        />
        <p className="text-[11px] text-muted-foreground">{chosen.effect}</p>
      </div>
      <div className="space-y-1.5">
        <Label htmlFor="removal-note" className="text-xs">
          Why <span className="font-normal text-muted-foreground">(optional, public)</span>
        </Label>
        <Textarea
          id="removal-note"
          value={note}
          onChange={(event) => setNote(event.target.value)}
          placeholder="A private person's home address"
          maxLength={280}
          className="min-h-16 text-xs"
        />
      </div>
      <FormError error={remove.error} />
      <div className="flex justify-end gap-2">
        <Button type="button" variant="ghost" size="sm" onClick={onDone}>
          Cancel
        </Button>
        <Button type="submit" variant="destructive" size="sm" disabled={remove.isPending || target.trim() === ""}>
          Remove {chosen.label.toLowerCase()}
        </Button>
      </div>
    </form>
  );
}
