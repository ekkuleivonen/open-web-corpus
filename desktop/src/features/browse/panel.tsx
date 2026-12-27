import { type ReactNode, useEffect, useEffectEvent, useLayoutEffect, useRef, useState } from "react";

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

export function Tooltip({ anchor, onClose, children }: { anchor: Anchor; onClose: () => void; children: ReactNode }) {
  const box = useRef<HTMLElement | null>(null);
  const [size, setSize] = useState({ width: 0, height: 0 });

  useLayoutEffect(() => {
    if (box.current) setSize({ width: box.current.offsetWidth, height: box.current.offsetHeight });
  }, [children]);

  const escape = useEffectEvent((event: KeyboardEvent) => {
    if (
      event.key !== "Escape" ||
      document.querySelector("[data-locked-page]") ||
      box.current?.closest('[hidden], [inert], [aria-hidden="true"]')
    ) {
      return;
    }
    event.preventDefault();
    event.stopPropagation();
    onClose();
  });
  useEffect(() => {
    window.addEventListener("keydown", escape, true);
    return () => window.removeEventListener("keydown", escape, true);
  }, []);

  return (
    <section
      ref={box}
      aria-label="Highlight"
      data-highlight-panel=""
      onMouseDown={(event) => event.preventDefault()}
      style={placePanel(anchor, size, { width: window.innerWidth, height: window.innerHeight })}
      className="fixed z-40 flex items-center rounded-lg border bg-popover p-1 text-xs text-popover-foreground shadow-lg"
    >
      {children}
    </section>
  );
}
