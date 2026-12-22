import {
  Dialog,
  DialogContent,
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
      <DialogContent className="flex max-h-[calc(100dvh-2rem)] flex-col gap-0 overflow-hidden p-0 sm:max-w-2xl">
        <DialogHeader className="shrink-0 border-b px-5 py-3.5">
          <DialogTitle>Save as view</DialogTitle>
        </DialogHeader>
        <ViewForm
          scope={scope}
          mode="create"
          initialSql={initialSql}
          stickyFooter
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
