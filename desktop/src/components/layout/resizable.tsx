import { type PointerEvent, useCallback, useEffect, useRef, useState } from "react";
import { cn } from "cn";

type Bounds = { initial: number; min: number; max: number };

const clamp = (value: number, { min, max }: Bounds) => Math.min(max, Math.max(min, value));

function readSize(key: string) {
  try {
    const stored = Number(localStorage.getItem(key));
    return Number.isFinite(stored) && stored > 0 ? stored : null;
  } catch {
    return null;
  }
}

function writeSize(key: string, size: number) {
  try {
    localStorage.setItem(key, String(size));
  } catch {
    return;
  }
}

export function useResizableSize(id: string, bounds: Bounds) {
  const key = `owc.size.${id}`;
  const [size, setSize] = useState(() => clamp(readSize(key) ?? bounds.initial, bounds));
  const latest = useRef(size);

  const resize = useCallback(
    (next: number) => {
      latest.current = clamp(next, bounds);
      setSize(latest.current);
    },
    [bounds],
  );

  const commit = useCallback(() => writeSize(key, latest.current), [key]);

  const reset = useCallback(() => {
    resize(bounds.initial);
    writeSize(key, bounds.initial);
  }, [resize, key, bounds]);

  return { size, resize, commit, reset };
}

type ResizeHandleProps = {
  edge: "left" | "right" | "top" | "bottom";
  size: number | (() => number);
  onResize: (size: number) => void;
  onCommit: () => void;
  onReset: () => void;
  label: string;
};

export function ResizeHandle({ edge, size, onResize, onCommit, onReset, label }: ResizeHandleProps) {
  const vertical = edge === "top" || edge === "bottom";
  const [dragging, setDragging] = useState(false);
  const stopDrag = useRef<(() => void) | null>(null);

  useEffect(() => () => stopDrag.current?.(), []);

  function startDrag(event: PointerEvent<HTMLDivElement>) {
    if (event.button !== 0) return;
    event.preventDefault();
    const handle = event.currentTarget;
    const origin = vertical ? event.clientY : event.clientX;
    const startSize = typeof size === "function" ? size() : size;
    handle.setPointerCapture(event.pointerId);
    setDragging(true);
    document.documentElement.style.cursor = vertical ? "row-resize" : "col-resize";

    const move = (moveEvent: globalThis.PointerEvent) => {
      const delta = (vertical ? moveEvent.clientY : moveEvent.clientX) - origin;
      onResize(edge === "left" || edge === "top" ? startSize - delta : startSize + delta);
    };
    const stop = () => {
      stopDrag.current = null;
      setDragging(false);
      document.documentElement.style.cursor = "";
      handle.removeEventListener("pointermove", move);
      handle.removeEventListener("pointerup", stop);
      handle.removeEventListener("pointercancel", stop);
      onCommit();
    };
    stopDrag.current = stop;
    handle.addEventListener("pointermove", move);
    handle.addEventListener("pointerup", stop);
    handle.addEventListener("pointercancel", stop);
  }

  return (
    <div
      role="separator"
      aria-orientation={vertical ? "horizontal" : "vertical"}
      aria-label={label}
      onPointerDown={startDrag}
      onDoubleClick={onReset}
      className={cn(
        "group/handle absolute z-20 flex",
        vertical ? "inset-x-0 h-2 cursor-row-resize items-center" : "inset-y-0 w-2 cursor-col-resize justify-center",
        edge === "top" && "-top-1",
        edge === "bottom" && "-bottom-1",
        edge === "right" && "-right-1",
        edge === "left" && "-left-1",
      )}
    >
      <div
        className={cn(
          "bg-transparent transition-colors group-hover/handle:bg-ring/60",
          vertical ? "h-px w-full" : "h-full w-px",
          dragging && "bg-ring",
        )}
      />
    </div>
  );
}
