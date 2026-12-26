import { X } from "lucide-react";
import { type ReactNode, useEffect, useEffectEvent, useLayoutEffect, useRef, useState } from "react";
import { Button } from "@/components/ui/button";

const MARGIN = 8;
const STATUS_BAR = 24;

export type Anchor = { top: number; bottom: number; left: number };

export function placePanel(
  anchor: Anchor,
  panel: { width: number; height: number },
  viewport: { width: number; height: number },
): { top: number; left: number } {
  const lastTop = Math.max(MARGIN, viewport.height - panel.height - STATUS_BAR - MARGIN);
  const lastLeft = Math.max(MARGIN, viewport.width - panel.width - MARGIN);
  const below = anchor.bottom + MARGIN;
  const above = anchor.top - MARGIN - panel.height;
  return {
    top: below <= lastTop ? Math.max(MARGIN, below) : above >= MARGIN ? above : lastTop,
    left: Math.min(Math.max(MARGIN, anchor.left), lastLeft),
  };
}

export function Panel({
  title,
  anchor,
  width,
  onClose,
  children,
}: {
  title?: string;
  anchor: Anchor;
  width: number;
  onClose: () => void;
  children: ReactNode;
}) {
  const box = useRef<HTMLElement | null>(null);
  const [height, setHeight] = useState(0);
  const [, setViewport] = useState(0);

  useLayoutEffect(() => {
    const element = box.current;
    if (!element) return;
    const measure = () => setHeight(element.offsetHeight);
    measure();
    const resized = () => setViewport((value) => value + 1);
    window.addEventListener("resize", resized);
    const observer = typeof ResizeObserver === "undefined" ? null : new ResizeObserver(measure);
    observer?.observe(element);
    return () => {
      window.removeEventListener("resize", resized);
      observer?.disconnect();
    };
  }, []);

  const escape = useEffectEvent((event: KeyboardEvent) => {
    if (event.key !== "Escape" || !box.current || box.current.closest("[hidden]")) return;
    event.preventDefault();
    event.stopPropagation();
    onClose();
  });
  useEffect(() => {
    window.addEventListener("keydown", escape, true);
    return () => window.removeEventListener("keydown", escape, true);
  }, []);

  const place = placePanel(anchor, { width, height }, { width: window.innerWidth, height: window.innerHeight });

  return (
    <section
      ref={box}
      aria-label={title ?? "Highlight"}
      data-highlight-panel=""
      onMouseDown={(event) => {
        if (!(event.target as Element).closest("input, .select-text")) event.preventDefault();
      }}
      style={{ ...place, width }}
      className={`${title ? "p-3" : "p-1"} fixed z-40 max-h-[calc(100vh-16px)] max-w-[calc(100vw-16px)] space-y-2.5 overflow-y-auto rounded-xl border bg-popover text-xs text-popover-foreground shadow-lg`}
    >
      {title && (
        <div className="flex items-center justify-between gap-2">
          <h2 className="min-w-0 truncate text-[12.5px] font-semibold">{title}</h2>
          <Button type="button" variant="ghost" size="icon-xs" aria-label="Close" title="Close" onClick={onClose}>
            <X />
          </Button>
        </div>
      )}
      {children}
    </section>
  );
}
