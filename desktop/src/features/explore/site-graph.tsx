import { type PointerEvent, useContext, useLayoutEffect, useRef, useState } from "react";
import type { Value } from "@/lib/control";
import { count } from "@/lib/text";
import { Lookup } from "./reads";
import { siteLayout } from "./site-layout";

type Props = { centre: string; rows: Value[][]; selected: string | null; open: (site: string) => void; hint: string };

const compact = new Intl.NumberFormat("en", { notation: "compact" });

function CentreContours() {
  const lines = "M-3 32C15 30 27 39 50 29S77 21 96 24M-3 26C16 23 27 34 47 24S70 14 96 18M-3 20C18 16 26 29 44 19S72 8 97 12" +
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
      <path d={lines} transform={`rotate(${key % 63 - 31} 20 20)`} vectorEffect="non-scaling-stroke" />
    </svg>
  );
}

export function SiteGraph({ centre, rows, selected, open, hint }: Props) {
  const visible = useContext(Lookup)?.visible;
  const held = useRef(-1);
  const field = useRef<HTMLDivElement>(null);
  const layout = useRef<ReturnType<typeof siteLayout> | null>(null);
  const paint = useRef<() => void>(() => {});
  const arrived = useRef(false);
  const drag = useRef<{ id: number; index: number; x: number; y: number } | null>(null);
  const moved = useRef(false);
  const [highlight, highlightSite] = useState(-1);
  const sites = [centre, ...rows.map(([name]) => String(name))];
  const sources = (index: number) => count(Number(rows[index - 1][1]), "URL");

  useLayoutEffect(() => {
    const group = field.current;
    if (!group || !visible || !window.ResizeObserver) return;
    const buttons = group.querySelectorAll("button");
    const lines = group.querySelectorAll("line");
    const labels = group.querySelectorAll("text");
    const reduced = window.matchMedia("(prefers-reduced-motion: reduce)");
    let inView = false;
    let frame = 0;
    let last = 0;
    function draw(time: number) {
      frame = 0;
      const current = layout.current;
      if (!current || !inView || document.hidden) return;
      if (!reduced.matches && rows.length) frame = window.requestAnimationFrame(draw);
      if (last && time - last < (current.moving() ? 15 : 50)) return;
      last = time;
      const points = current.tick(time, reduced.matches);
      points.forEach(({ x, y, ux, uy, sources, labelWidth }, i) => {
        const button = buttons[i];
        button.style.transform = `translate3d(${x}px,${y}px,0)`;
        if (!i) return;
        button.style.setProperty("--label-width", `${labelWidth}px`);
        const line = lines[i - 1];
        line.setAttribute("x1", String(points[0].x));
        line.setAttribute("y1", String(points[0].y));
        const radius = current.points[i].radius + (held.current === i ? 5 : 0);
        line.setAttribute("x2", String(x + ux * radius));
        line.setAttribute("y2", String(y + uy * radius));
        const label = labels[i - 1];
        label.style.visibility = sources ? "visible" : "hidden";
        if (sources) {
          label.setAttribute("x", String(sources.x));
          label.setAttribute("y", String(sources.y));
        }
      });
    }
    function refresh() {
      window.cancelAnimationFrame(frame);
      last = 0;
      draw(performance.now());
    }
    function resize() {
      if (!inView || document.hidden || !group?.clientWidth || !group.clientHeight) {
        window.cancelAnimationFrame(frame);
        return;
      }
      layout.current = siteLayout(rows.map((row) => Number(row[1])), group.clientWidth, group.clientHeight, !arrived.current && !reduced.matches);
      arrived.current ||= !!rows.length;
      layout.current.pin(held.current);
      layout.current.points.forEach(({ radius, above }, i) => {
        buttons[i].style.setProperty("--radius", `${radius}px`);
        buttons[i].classList.toggle("above", above);
      });
      refresh();
    }
    paint.current = refresh;
    const observer = new window.ResizeObserver(resize);
    const viewport = new window.IntersectionObserver(([entry]) => {
      inView = entry.isIntersecting;
      resize();
    });
    viewport.observe(group);
    observer.observe(group);
    reduced.addEventListener("change", refresh);
    document.addEventListener("visibilitychange", resize);
    return () => {
      observer.disconnect();
      viewport.disconnect();
      reduced.removeEventListener("change", refresh);
      document.removeEventListener("visibilitychange", resize);
      window.cancelAnimationFrame(frame);
      layout.current = null;
      paint.current = () => {};
      drag.current = null;
    };
  }, [visible, rows]);

  function hold(index: number) {
    if (drag.current) return;
    held.current = index;
    highlightSite(index);
    layout.current?.pin(index);
    paint.current();
  }
  function start(event: PointerEvent<HTMLButtonElement>, index: number) {
    if (event.button !== 0 || drag.current) return;
    hold(index);
    event.currentTarget.setPointerCapture(event.pointerId);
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
    hold(focused ? sites.indexOf(focused.value) : -1);
  }
  return (
    <>
      <p className="my-2 flex h-4 gap-1 text-xs" aria-live="polite">
        {highlight >= 0 && sites[highlight] ? <>
          <strong className="truncate font-medium">{sites[highlight]}</strong>
          {highlight > 0 && <><span className="shrink-0">· Linked from {sources(highlight)} on</span><span className="truncate">{centre}</span></>}
        </> : <span className="truncate">{hint}</span>}
      </p>
      <div ref={field} role="group" aria-label={`Sites linked from ${centre}`} className="site-graph relative min-h-[460px] max-[820px]:min-h-[504px] flex-1 overflow-hidden rounded-lg border">
        <svg aria-hidden="true" className="pointer-events-none absolute inset-0 size-full">
          <defs>{["edge", "active"].map((id) => (
            <marker key={id} id={id} markerUnits="userSpaceOnUse" markerWidth="7" markerHeight="8" refX="7" refY="4" orient="auto">
              <path d="M0 0L7 4L0 8Z" fill={id === "active" ? "var(--info-foreground)" : "var(--edge)"} />
            </marker>
          ))}</defs>
          {rows.map(([name, sources], i) => {
            const active = i + 1 === highlight;
            return (
              <g key={String(name)} data-active={active}>
                <line stroke={active ? "var(--info-foreground)" : "var(--edge)"} strokeWidth={active ? 2 : 1}
                  markerEnd={active ? "url(#active)" : "url(#edge)"} />
                <text textAnchor="middle" dy="0.35em">{compact.format(Number(sources))}</text>
              </g>
            );
          })}
        </svg>
        {sites.map((site, i) => (
          <button key={site} type="button" value={site} aria-label={`Open pages on ${site}`} aria-pressed={site === selected} title={i ? `${site} · Linked from ${sources(i)} on ${centre}` : site}
            className={i ? "linked" : "centre"} data-active={i === highlight}
            onFocus={() => hold(i)} onBlur={() => hold(-1)}
            onPointerEnter={(event) => { if (event.pointerType !== "touch") hold(i); }}
            onPointerLeave={leave}
            onPointerDown={(event) => start(event, i)} onPointerMove={move} onPointerUp={end} onPointerCancel={end} onLostPointerCapture={end}
            onClick={(event) => { if (!event.detail || !moved.current) open(site); }}>
            {i ? <LinkedContours site={site} large={Number(rows[i - 1][1]) >= Number(rows[0][1]) / 4} /> : <CentreContours />}
            <span className="truncate">{site}</span>
          </button>
        ))}
      </div>
    </>
  );
}
