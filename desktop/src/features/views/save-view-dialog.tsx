import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogHeader,
  DialogTitle,
} from "@/components/ui/dialog";
import { ViewForm } from "@/features/views/view-form";
import type { Scope, ViewInfo } from "@/lib/control";

export type SaveViewDialogProps = {
  open: boolean;
  scope: Scope;
  initialSql: string;
  onClose: () => void;
  onSaved?: (view: ViewInfo) => void;
};

export function SaveViewDialog({ open, scope, initialSql, onClose, onSaved }: SaveViewDialogProps) {
  if (!open) return null;

  return (
    <Dialog open={open} onOpenChange={(next) => { if (!next) onClose(); }}>
      <DialogContent className="sm:max-w-2xl">
        <DialogHeader>
          <DialogTitle>Save as view</DialogTitle>
          <DialogDescription>
            Plain SQL view — runs live over the corpus, stores no extra rows.
          </DialogDescription>
        </DialogHeader>
        <ViewForm
          scope={scope}
          mode="create"
          initialSql={initialSql}
          onSaved={(saved) => {
            onSaved?.(saved);
            onClose();
          }}
          onCancel={onClose}
        />
      </DialogContent>
    </Dialog>
  );
}
