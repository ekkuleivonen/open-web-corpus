import type { ReactNode } from "react";
import { Badge } from "@/components/ui/badge";

type PageProps = {
  title: string;
  description?: ReactNode;
  sampleData?: boolean;
  actions?: ReactNode;
  children: ReactNode;
};

export function Page({ title, description, sampleData, actions, children }: PageProps) {
  return (
    <div className="flex min-h-0 flex-1 flex-col">
      <header className="flex h-13 shrink-0 items-center gap-3 px-5">
        <h1 className="text-sm font-semibold">{title}</h1>
        {sampleData && <Badge variant="warning">Sample data</Badge>}
        {description && <p className="truncate text-xs text-muted-foreground">{description}</p>}
        {actions && <div className="ml-auto flex items-center gap-2">{actions}</div>}
      </header>
      <div className="min-h-0 flex-1 overflow-auto">{children}</div>
    </div>
  );
}

export function Section({ title, actions, children }: { title: string; actions?: ReactNode; children: ReactNode }) {
  return (
    <section className="space-y-3">
      <div className="flex items-center gap-2">
        <h2 className="text-xs font-medium text-muted-foreground">{title}</h2>
        {actions && <div className="ml-auto">{actions}</div>}
      </div>
      {children}
    </section>
  );
}

export function Notice({ children }: { children: ReactNode }) {
  return <p className="rounded-lg border border-dashed px-4 py-6 text-center text-sm text-muted-foreground">{children}</p>;
}
