import { type PointerEvent, useCallback, useState } from "react";
import { cn } from "cn";

type Bounds = { initial: number; min: number; max: number };

const clamp = (value: number, { min, max }: Bounds) => Math.min(max, Math.max(min, value));

function readWidth(key: string) {
  try {
    const stored = Number(localStorage.getItem(key));
    return Number.isFinite(stored) && stored > 0 ? stored : null;
  } catch {
    return null;
  }
}

function writeWidth(key: string, width: number) {
  try {
    localStorage.setItem(key, String(width));
  } catch {
    return;
  }
}

export function useResizableWidth(id: string, bounds: Bounds) {
  const key = `owc.width.${id}`;
  const [width, setWidth] = useState(() => clamp(readWidth(key) ?? bounds.initial, bounds));

  const resize = useCallback(
    (next: number) => {
      const clamped = clamp(next, bounds);
      setWidth(clamped);
      writeWidth(key, clamped);
    },
    [key, bounds],
  );

  return { width, resize, reset: () => resize(bounds.initial) };
}

type ResizeHandleProps = {
  edge: "left" | "right";
  width: number;
  onResize: (width: number) => void;
  onReset: () => void;
  label: string;
};

export function ResizeHandle({ edge, width, onResize, onReset, label }: ResizeHandleProps) {
  const [dragging, setDragging] = useState(false);

  function start(event: PointerEvent<HTMLDivElement>) {
    event.preventDefault();
    const handle = event.currentTarget;
    const startX = event.clientX;
    const startWidth = width;
    handle.setPointerCapture(event.pointerId);
    setDragging(true);
    document.documentElement.style.cursor = "col-resize";

    const move = (moveEvent: globalThis.PointerEvent) => {
      const delta = moveEvent.clientX - startX;
      onResize(edge === "right" ? startWidth + delta : startWidth - delta);
    };
    const stop = () => {
      setDragging(false);
      document.documentElement.style.cursor = "";
      handle.removeEventListener("pointermove", move);
      handle.removeEventListener("pointerup", stop);
      handle.removeEventListener("pointercancel", stop);
    };
    handle.addEventListener("pointermove", move);
    handle.addEventListener("pointerup", stop);
    handle.addEventListener("pointercancel", stop);
  }

  return (
    <div
      role="separator"
      aria-orientation="vertical"
      aria-label={label}
      onPointerDown={start}
      onDoubleClick={onReset}
      className={cn(
        "group/handle absolute inset-y-0 z-20 w-2 cursor-col-resize",
        edge === "right" ? "-right-1" : "-left-1",
      )}
    >
      <div
        className={cn(
          "mx-auto h-full w-px bg-transparent transition-colors group-hover/handle:bg-ring/60",
          dragging && "bg-ring",
        )}
      />
    </div>
  );
}
