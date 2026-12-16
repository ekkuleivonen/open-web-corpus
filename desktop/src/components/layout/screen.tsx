import type { ReactNode } from "react";
import { PanelRightClose, PanelRightOpen } from "lucide-react";
import { Button } from "@/components/ui/button";
import { cn } from "cn";
import { ResizeHandle, useResizableSize } from "./resizable";

const INSPECTOR_WIDTH = { initial: 300, min: 264, max: 520 };

type ScreenProps = {
  title: string;
  subtitle?: ReactNode;
  actions?: ReactNode;
  inspector?: ReactNode;
  children: ReactNode;
};

export function Screen({ title, subtitle, actions, inspector, children }: ScreenProps) {
  return (
    <div className="flex min-h-0 flex-1 flex-col">
      <header data-tauri-drag-region className="flex h-13 shrink-0 items-center gap-3 border-b px-4">
        <div data-tauri-drag-region className="flex min-w-0 flex-col">
          <h1 data-tauri-drag-region className="text-[13px] leading-tight font-semibold">
            {title}
          </h1>
          {subtitle && (
            <p data-tauri-drag-region className="truncate text-[11px] leading-tight text-muted-foreground">
              {subtitle}
            </p>
          )}
        </div>
        {actions && <div className="ml-auto flex items-center gap-2">{actions}</div>}
      </header>
      <div className="flex min-h-0 flex-1">
        <div className="flex min-w-0 flex-1 flex-col">{children}</div>
        {inspector}
      </div>
    </div>
  );
}

export function InspectorButton({ label, open, toggle }: { label: string; open: boolean; toggle: () => void }) {
  const action = `${open ? "Hide" : "Show"} ${label}`;
  const Icon = open ? PanelRightClose : PanelRightOpen;
  return <Button variant="outline" size="icon-sm" aria-label={action} title={action} aria-expanded={open} onClick={toggle}><Icon /></Button>;
}

export function Inspector({ children, open }: { children: ReactNode; open: boolean }) {
  const { size: width, resize, commit, reset } = useResizableSize("inspector", INSPECTOR_WIDTH);
  return (
    <aside hidden={!open} style={{ width }} className="relative flex max-w-[55%] shrink-0 flex-col border-l bg-panel">
      <ResizeHandle edge="left" size={width} onResize={resize} onCommit={commit} onReset={reset} label="Resize details" />
      <div className="flex min-h-0 flex-1 flex-col overflow-auto">{children}</div>
    </aside>
  );
}

export function InspectorSection({ title, children }: { title?: string; children: ReactNode }) {
  return (
    <section className="space-y-2 border-b px-4 py-3 last:border-b-0">
      {title && <h3 className="text-[11px] font-medium text-muted-foreground">{title}</h3>}
      {children}
    </section>
  );
}

export function PropertyList({ rows }: { rows: [string, ReactNode][] }) {
  return (
    <dl className="grid grid-cols-[fit-content(42%)_minmax(0,1fr)] gap-x-3 gap-y-1.5 text-xs">
      {rows.map(([label, value]) => (
        <div key={label} className="contents">
          <dt className="wrap-anywhere text-muted-foreground">{label}</dt>
          <dd className="min-w-0 font-mono wrap-anywhere whitespace-pre-line select-text">{value}</dd>
        </div>
      ))}
    </dl>
  );
}

export function EmptyState({ children, className }: { children: ReactNode; className?: string }) {
  return (
    <div className={cn("flex flex-1 items-center justify-center p-6 text-center text-xs text-muted-foreground", className)}>
      {children}
    </div>
  );
}
