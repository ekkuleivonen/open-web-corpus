import { cn } from "cn";
import type { ReactNode } from "react";
import { LoadingTiles } from "@/components/loading-progress";
import { Dialog, DialogContent, DialogDescription, DialogHeader, DialogTitle } from "@/components/ui/dialog";

export function Row({ label, children }: { label: string; children: ReactNode }) {
  return (
    <div className="flex items-baseline justify-between gap-4 py-2">
      <dt className="shrink-0 text-muted-foreground">{label}</dt>
      <dd className="min-w-0 text-right">{children}</dd>
    </div>
  );
}

export function Working({ children }: { children: string }) {
  return (
    <div role="status" className="flex flex-col items-center gap-3 py-6 text-[13px] text-muted-foreground">
      <LoadingTiles />
      {children}
    </div>
  );
}

export function Problem({ error }: { error: unknown }) {
  if (!error) return null;
  return (
    <p role="alert" className="text-[13px] text-destructive-foreground select-text">
      {error instanceof Error ? error.message : String(error)}
    </p>
  );
}

export function Shell({
  title,
  description,
  className,
  close,
  children,
}: {
  title: string;
  description?: string;
  className?: string;
  close: () => void;
  children?: ReactNode;
}) {
  return (
    <Dialog open onOpenChange={(open) => !open && close()}>
      <DialogContent
        className={cn("max-h-[85vh] overflow-y-auto outline-none sm:max-w-md", className)}
        aria-describedby={undefined}
        onOpenAutoFocus={(event) => {
          event.preventDefault();
          const content = event.currentTarget as HTMLElement;
          if (!content.contains(document.activeElement)) content.focus();
        }}
      >
        <DialogHeader>
          <DialogTitle className="wrap-anywhere">{title}</DialogTitle>
          {description && <DialogDescription>{description}</DialogDescription>}
        </DialogHeader>
        {children}
      </DialogContent>
    </Dialog>
  );
}
