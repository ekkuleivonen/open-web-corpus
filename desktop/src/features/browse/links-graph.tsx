import { type PointerEvent, useEffect, useId, useLayoutEffect, useMemo, useRef, useState } from "react";
import { count } from "@/lib/text";
import { linksLayout } from "./links-layout";
import type { SiteLinkGroup } from "./sql";

export type LinksGraphProps = {
  pageUrl: string;
  pageSite: string;
  incoming: SiteLinkGroup[];
  outgoing: SiteLinkGroup[];
  selectedId: string | null;
  onSelect: (groupId: string | null) => void;
  hint: string;
};

const compact = new Intl.NumberFormat("en", { notation: "compact" });

function CentreContours() {
  const lines =
    "M-3 32C15 30 27 39 50 29S77 21 96 24M-3 26C16 23 27 34 47 24S70 14 96 18M-3 20C18 16 26 29 44 19S72 8 97 12" +
    "M-3 15C20 9 24 24 41 13S71 2 96 6M-3 10C18 3 24 18 38 8S70 -5 95 0M0 5C20 -2 19 13 36 2S68 -12 95 -6" +
    "M7 0C19 -6 21 5 34 -4S57 -15 82 -16";
  return (
    <svg viewBox="0 0 92 92" aria-hidden="true">
      <path d={lines} />
      <path d={lines} transform="rotate(180 46 46)" />
    </svg>
  );
}

function LinkedContours({ site, large }: { site: string; large: boolean }) {
  const key = Array.from(site).reduce((value, letter) => (value * 31 + letter.charCodeAt(0)) >>> 0, 7);
  const lines = large
    ? "M-1 11C9 11 9 5 17 -2M-2 17C17 17 10 0 26 0M-1 23C22 21 12 4 33 4M-2 29C14 29 20 23 23 16S31 9 42 9M3 35C35 31 20 13 44 15M10 39C38 35 25 19 44 21M20 42C40 37 31 26 43 26"
    : "M-2 14C15 14 9 -2 25 -2M-2 23C22 23 12 4 39 4M-3 32C32 32 16 12 46 12M5 41C38 41 24 20 45 20M20 46C44 43 30 28 48 28";
  return (
    <svg viewBox="0 0 40 40" aria-hidden="true">
      <path d={lines} transform={`rotate(${(key % 63) - 31} 20 20)`} vectorEffect="non-scaling-stroke" />
    </svg>
  );
}

function centreLabels(pageUrl: string, pageSite: string): { pathLabel: string; hostLabel: string } {
  try {
    const parsed = new URL(pageUrl);
    const pathLabel = `${parsed.pathname || "/"}${parsed.search}`;
    return {
      pathLabel: pathLabel || "/",
      hostLabel: parsed.host || pageSite,
    };
  } catch {
    return { pathLabel: pageUrl, hostLabel: pageSite };
  }
}

export function describeLinkGroup(group: SiteLinkGroup): string {
  if (group.direction === "incoming") {
    return `${group.site} · ${count(group.count, "incoming link")}`;
  }
  const base = `${group.site} · ${count(group.count, "outgoing link")}`;
  if (group.captured === true) return `${base} · captured`;
  if (group.captured === false) return `${base} · not captured yet`;
  return base;
}

export function LinksGraph({
  pageUrl,
  pageSite,
  incoming,
  outgoing,
  selectedId,
  onSelect,
  hint,
}: LinksGraphProps) {
  const markerPrefix = useId().replaceAll(":", "");
  const edgeMarker = `${markerPrefix}-edge`;
  const activeMarker = `${markerPrefix}-active`;
  const uncapturedMarker = `${markerPrefix}-uncaptured`;

  const groups = useMemo(() => [...incoming, ...outgoing], [incoming, outgoing]);
  const peakCount = useMemo(() => Math.max(1, ...groups.map((item) => item.count)), [groups]);
  const { pathLabel, hostLabel } = useMemo(() => centreLabels(pageUrl, pageSite), [pageUrl, pageSite]);

  const held = useRef(-1);
  const selectedIdRef = useRef<string | null>(selectedId);
  const field = useRef<HTMLDivElement>(null);
  const layout = useRef<ReturnType<typeof linksLayout> | null>(null);
  const paint = useRef<() => void>(() => {});
  const arrived = useRef(false);
  const drag = useRef<{ id: number; index: number; x: number; y: number } | null>(null);
  const moved = useRef(false);
  const [highlight, setHighlight] = useState(-1);

  useEffect(() => {
    selectedIdRef.current = selectedId;
    paint.current();
  }, [selectedId]);

  useLayoutEffect(() => {
    const groupEl = field.current;
    if (!groupEl || !window.ResizeObserver) return;
    const buttons = groupEl.querySelectorAll("button");
    const lines = groupEl.querySelectorAll("line");
    const badges = groupEl.querySelectorAll<SVGGElement>("g.edge-badge");
    const reduced = window.matchMedia
      ? window.matchMedia("(prefers-reduced-motion: reduce)")
      : ({ matches: true, addEventListener: () => {}, removeEventListener: () => {} } as unknown as MediaQueryList);
    let inView = !window.IntersectionObserver;
    let frame = 0;
    let last = 0;

    function draw(time: number) {
      frame = 0;
      const current = layout.current;
      if (!current || !inView || document.hidden) return;
      if (!reduced.matches && groups.length > 0) frame = window.requestAnimationFrame(draw);
      if (last && time - last < (current.moving() ? 15 : 50)) return;
      last = time;
      const points = current.tick(time, reduced.matches);
      const centrePoint = points[0];
      const centreRadius = current.points[0].radius + (held.current === 0 ? 7 : 2);

      points.forEach(({ x, y, ux, uy, countPosition, labelWidth }, i) => {
        const button = buttons[i];
        if (!button) return;
        button.style.transform = `translate3d(${x}px,${y}px,0)`;
        if (!i) return;
        button.style.setProperty("--label-width", `${labelWidth}px`);
        const item = groups[i - 1];
        const line = lines[i - 1];
        if (line && item) {
          const orbRadius =
            current.points[i].radius + (held.current === i || item.id === selectedIdRef.current ? 8 : 2);
          const distance = Math.hypot(centrePoint.x - x, centrePoint.y - y);
          const canTrim = distance > orbRadius + centreRadius + 4;
          if (item.direction === "incoming") {
            line.setAttribute("x1", String(canTrim ? x + ux * orbRadius : x));
            line.setAttribute("y1", String(canTrim ? y + uy * orbRadius : y));
            line.setAttribute("x2", String(canTrim ? centrePoint.x - ux * centreRadius : centrePoint.x));
            line.setAttribute("y2", String(canTrim ? centrePoint.y - uy * centreRadius : centrePoint.y));
          } else {
            line.setAttribute("x1", String(canTrim ? centrePoint.x - ux * centreRadius : centrePoint.x));
            line.setAttribute("y1", String(canTrim ? centrePoint.y - uy * centreRadius : centrePoint.y));
            line.setAttribute("x2", String(canTrim ? x + ux * orbRadius : x));
            line.setAttribute("y2", String(canTrim ? y + uy * orbRadius : y));
          }
        }
        const badge = badges[i - 1];
        if (badge) {
          badge.style.visibility = countPosition ? "visible" : "hidden";
          if (countPosition && item) {
            const labelText = compact.format(item.count);
            const badgeWidth = Math.max(20, labelText.length * 6.5 + 10);
            const badgeHeight = 16;
            const rect = badge.querySelector("rect");
            const text = badge.querySelector("text");
            if (rect) {
              rect.setAttribute("x", String(countPosition.x - badgeWidth / 2));
              rect.setAttribute("y", String(countPosition.y - badgeHeight / 2));
              rect.setAttribute("width", String(badgeWidth));
              rect.setAttribute("height", String(badgeHeight));
            }
            if (text) {
              text.setAttribute("x", String(countPosition.x));
              text.setAttribute("y", String(countPosition.y));
            }
          }
        }
      });
    }

    function refresh() {
      window.cancelAnimationFrame(frame);
      last = 0;
      draw(performance.now());
    }

    function resize() {
      if (!inView || document.hidden || !groupEl?.clientWidth || !groupEl.clientHeight) {
        window.cancelAnimationFrame(frame);
        return;
      }
      layout.current = linksLayout(
        groups.map((item) => ({ direction: item.direction, count: item.count })),
        groupEl.clientWidth,
        groupEl.clientHeight,
        !arrived.current && !reduced.matches,
      );
      arrived.current ||= groups.length > 0;
      layout.current.pin(held.current);
      layout.current.points.forEach(({ radius, above }, i) => {
        const button = buttons[i];
        if (!button) return;
        button.style.setProperty("--radius", `${radius}px`);
        button.classList.toggle("above", above);
      });
      refresh();
    }

    paint.current = refresh;
    const observer = new window.ResizeObserver(resize);
    const viewport = window.IntersectionObserver
      ? new window.IntersectionObserver(([entry]) => {
          inView = entry.isIntersecting;
          resize();
        })
      : null;
    viewport?.observe(groupEl);
    observer.observe(groupEl);
    reduced.addEventListener("change", refresh);
    document.addEventListener("visibilitychange", resize);
    resize();

    return () => {
      observer.disconnect();
      viewport?.disconnect();
      reduced.removeEventListener("change", refresh);
      document.removeEventListener("visibilitychange", resize);
      window.cancelAnimationFrame(frame);
      layout.current = null;
      paint.current = () => {};
      drag.current = null;
    };
  }, [groups]);

  function hold(index: number) {
    if (drag.current) return;
    held.current = index;
    setHighlight(index);
    layout.current?.pin(index);
    paint.current();
  }

  function start(event: PointerEvent<HTMLButtonElement>, index: number) {
    if (event.button !== 0 || drag.current) return;
    hold(index);
    event.currentTarget.setPointerCapture?.(event.pointerId);
    moved.current = false;
    drag.current = { index, id: event.pointerId, x: event.clientX, y: event.clientY };
  }

  function move(event: PointerEvent<HTMLButtonElement>) {
    const pointer = drag.current;
    if (!pointer || pointer.id !== event.pointerId) return;
    const dx = event.clientX - pointer.x;
    const dy = event.clientY - pointer.y;
    if (!moved.current && Math.hypot(dx, dy) < 5) return;
    moved.current = true;
    pointer.x = event.clientX;
    pointer.y = event.clientY;
    layout.current?.pin(pointer.index, dx, dy);
    paint.current();
  }

  function end(event: PointerEvent<HTMLButtonElement>) {
    if (drag.current?.id !== event.pointerId) return;
    drag.current = null;
    hold(-1);
  }

  function leave() {
    const focused = field.current?.querySelector<HTMLButtonElement>("button:focus-visible");
    if (!focused) {
      hold(-1);
      return;
    }
    if (focused.value === "__centre__") {
      hold(0);
      return;
    }
    const idx = groups.findIndex((item) => item.id === focused.value);
    hold(idx >= 0 ? idx + 1 : -1);
  }

  const hoveredGroup = highlight > 0 ? groups[highlight - 1] ?? null : null;
  const overlayText =
    highlight === 0
      ? `Current page · ${pageUrl}`
      : hoveredGroup && hoveredGroup.id !== selectedId
        ? describeLinkGroup(hoveredGroup)
        : !selectedId
          ? hint
          : null;

  return (
    <div
      ref={field}
      role="group"
      aria-label={`Links for ${pageUrl}`}
      className="links-graph relative size-full min-h-0 flex-1 overflow-hidden"
    >
      <span
        aria-hidden="true"
        className="pointer-events-none absolute top-2.5 left-3.5 text-[11px] font-medium text-muted-foreground/80"
      >
        Incoming
      </span>
      <span
        aria-hidden="true"
        className="pointer-events-none absolute top-2.5 right-3.5 text-[11px] font-medium text-muted-foreground/80"
      >
        Outgoing
      </span>

      <svg aria-hidden="true" className="pointer-events-none absolute inset-0 size-full">
        <defs>
          <marker
            id={edgeMarker}
            markerUnits="userSpaceOnUse"
            markerWidth="7"
            markerHeight="8"
            refX="7"
            refY="4"
            orient="auto"
          >
            <path d="M0 0L7 4L0 8Z" fill="var(--edge)" />
          </marker>
          <marker
            id={uncapturedMarker}
            markerUnits="userSpaceOnUse"
            markerWidth="7"
            markerHeight="8"
            refX="7"
            refY="4"
            orient="auto"
          >
            <path d="M0 0L7 4L0 8Z" fill="var(--edge-uncaptured)" />
          </marker>
          <marker
            id={activeMarker}
            markerUnits="userSpaceOnUse"
            markerWidth="7"
            markerHeight="8"
            refX="7"
            refY="4"
            orient="auto"
          >
            <path d="M0 0L7 4L0 8Z" fill="var(--info-foreground)" />
          </marker>
        </defs>
        {groups.map((item, i) => {
          const active = i + 1 === highlight || item.id === selectedId;
          const uncaptured = item.captured === false;
          return (
            <g
              key={item.id}
              data-direction={item.direction}
              data-captured={item.captured === null ? "unknown" : String(item.captured)}
              data-active={active}
            >
              <line
                stroke={
                  active
                    ? "var(--info-foreground)"
                    : uncaptured
                      ? "var(--edge-uncaptured)"
                      : "var(--edge)"
                }
                strokeWidth={active ? 2 : 1.1}
                strokeDasharray={uncaptured ? "4 3" : undefined}
                markerEnd={
                  active
                    ? `url(#${activeMarker})`
                    : uncaptured
                      ? `url(#${uncapturedMarker})`
                      : `url(#${edgeMarker})`
                }
              />
              <g className="edge-badge">
                <rect className="edge-badge-bg" rx="8" ry="8" />
                <text className="edge-badge-text" textAnchor="middle" dy="0.35em">
                  {compact.format(item.count)}
                </text>
              </g>
            </g>
          );
        })}
      </svg>

      <button
        type="button"
        value="__centre__"
        aria-label={`Current page ${pageUrl}`}
        title={pageUrl}
        className="centre"
        data-active={highlight === 0}
        onFocus={() => hold(0)}
        onBlur={() => hold(-1)}
        onPointerEnter={(event) => {
          if (event.pointerType !== "touch") hold(0);
        }}
        onPointerLeave={leave}
        onPointerDown={(event) => start(event, 0)}
        onPointerMove={move}
        onPointerUp={end}
        onPointerCancel={end}
        onLostPointerCapture={end}
        onClick={(event) => {
          if (!event.detail || !moved.current) onSelect(null);
        }}
      >
        <CentreContours />
        <div className="centre-label">
          <span className="centre-path truncate">{pathLabel}</span>
          <span className="centre-host truncate">{hostLabel}</span>
        </div>
      </button>

      {groups.map((item, i) => {
        const index = i + 1;
        const selected = item.id === selectedId;
        const label = describeLinkGroup(item);
        return (
          <button
            key={item.id}
            type="button"
            value={item.id}
            aria-label={label}
            aria-pressed={selected}
            title={label}
            className="linked"
            data-direction={item.direction}
            data-captured={item.captured === null ? "unknown" : String(item.captured)}
            data-active={index === highlight}
            onFocus={() => hold(index)}
            onBlur={() => hold(-1)}
            onPointerEnter={(event) => {
              if (event.pointerType !== "touch") hold(index);
            }}
            onPointerLeave={leave}
            onPointerDown={(event) => start(event, index)}
            onPointerMove={move}
            onPointerUp={end}
            onPointerCancel={end}
            onLostPointerCapture={end}
            onClick={(event) => {
              if (!event.detail || !moved.current) onSelect(item.id);
            }}
          >
            <LinkedContours site={item.site} large={item.count >= peakCount / 4} />
            <span className="truncate">{item.site}</span>
          </button>
        );
      })}

      <p
        aria-live="polite"
        className="pointer-events-none absolute bottom-2.5 left-3.5 max-w-[calc(100%-28px)] truncate rounded bg-background/80 px-1.5 py-0.5 text-[11px] text-muted-foreground empty:hidden"
      >
        {overlayText}
      </p>
    </div>
  );
}
