import { X } from "lucide-react";
import { type ReactNode, useEffect, useEffectEvent, useLayoutEffect, useRef, useState } from "react";
import { Button } from "@/components/ui/button";
import { type Anchor, placePanel } from "./record";

export function Panel({
  title,
  anchor,
  width,
  closeLabel = "Close",
  escapeAnywhere = false,
  onClose,
  children,
}: {
  title: string;
  anchor: Anchor | null;
  width: number;
  closeLabel?: string;
  escapeAnywhere?: boolean;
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
    if (!escapeAnywhere && !box.current.contains(event.target as Node)) return;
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
      aria-label={title}
      data-add-to-view=""
      onMouseDown={(event) => {
        if (!(event.target as Element).closest("textarea, select, .select-text")) event.preventDefault();
      }}
      style={{ ...place, width }}
      className="fixed z-40 max-h-[calc(100vh-16px)] max-w-[calc(100vw-16px)] space-y-2.5 overflow-y-auto rounded-xl border bg-popover p-3 text-xs text-popover-foreground shadow-lg"
    >
      <div className="flex items-center justify-between gap-2">
        <h2 className="min-w-0 truncate text-[12.5px] font-semibold">{title}</h2>
        <Button type="button" variant="ghost" size="icon-xs" aria-label={closeLabel} title={closeLabel} onClick={onClose}>
          <X />
        </Button>
      </div>
      {children}
    </section>
  );
}

export function CommentBox({
  label,
  placeholder,
  value,
  onChange,
  onSubmit,
}: {
  label: string;
  placeholder: string;
  value: string;
  onChange: (value: string) => void;
  onSubmit: () => void;
}) {
  return (
    <textarea
      rows={2}
      aria-label={label}
      placeholder={placeholder}
      value={value}
      onChange={(event) => onChange(event.target.value)}
      onKeyDown={(event) => {
        if (event.key === "Enter" && !event.shiftKey && !event.nativeEvent.isComposing) {
          event.preventDefault();
          onSubmit();
        }
      }}
      className="block w-full resize-none rounded-md border bg-card px-2.5 py-1.5 leading-relaxed outline-none placeholder:text-muted-foreground focus-visible:border-input"
    />
  );
}
