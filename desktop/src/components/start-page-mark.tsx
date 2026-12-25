import { useEffect, useRef } from "react";
import { OwcLogo } from "@/components/brand/owc-logo";

export const columns = 31;
export const rows = 7;
const step = 11;
const tile = 3.5;
const width = (columns - 1) * step + tile;
const height = (rows - 1) * step + tile;
const frameMs = 1000 / 30;

function chance(x: number, y: number, z: number) {
  let hash = Math.imul(x, 374761393) ^ Math.imul(y, 668265263) ^ Math.imul(z, 2147483647);
  hash = Math.imul(hash ^ (hash >>> 13), 1274126177);
  return ((hash ^ (hash >>> 16)) >>> 0) / 2 ** 32;
}

function noise(x: number, y: number, z: number) {
  const [left, top, near] = [x, y, z].map(Math.floor);
  const [u, v, w] = [x - left, y - top, z - near].map((part) => part * part * (3 - 2 * part));
  let sum = 0;
  for (const corner of [0, 1, 2, 3, 4, 5, 6, 7]) {
    const [right, below, later] = [corner & 1, (corner >> 1) & 1, corner >> 2];
    sum += (right ? u : 1 - u) * (below ? v : 1 - v) * (later ? w : 1 - w) * chance(left + right, top + below, near + later);
  }
  return sum;
}

export function light(column: number, row: number, seconds: number) {
  const patches = noise(column * 0.36 - seconds * 0.9, row * 0.5 + seconds * 0.24, seconds * 0.45);
  const sparkle = noise(column * 0.9 + 40, row * 0.9, seconds * 1.5 + 90);
  const level = Math.min(1, Math.max(0, (patches * 0.68 + sparkle * 0.32 - 0.42) / 0.22));
  return level * level * (3 - 2 * level);
}

const tiles = Array.from({ length: columns * rows }, (_, index) => {
  const column = index % columns;
  const row = Math.floor(index / columns);
  const across = (column - (columns - 1) / 2) / (columns / 2);
  const down = (row - (rows - 1) / 2) / (rows / 2 + 0.4);
  const behindLogo = Math.abs(across) < 0.32 && Math.abs(down) < 0.34;
  return { column, row, fade: Math.max(0, 1 - across ** 2 - down ** 2) * (behindLogo ? 0.28 : 1) };
});

function draw(canvas: HTMLCanvasElement, context: CanvasRenderingContext2D, seconds: number) {
  const scale = window.devicePixelRatio;
  if (canvas.width !== Math.round(width * scale)) {
    canvas.width = Math.round(width * scale);
    canvas.height = Math.round(height * scale);
  }
  context.setTransform(scale, 0, 0, scale, 0, 0);
  context.clearRect(0, 0, width, height);
  context.fillStyle = getComputedStyle(canvas).color;
  for (const { column, row, fade } of tiles) {
    context.globalAlpha = fade * (0.07 + 0.45 * light(column, row, seconds));
    context.beginPath();
    context.roundRect(column * step, row * step, tile, tile, 0.9);
    context.fill();
  }
}

export function StartPageMark() {
  const field = useRef<HTMLCanvasElement>(null);
  useEffect(() => {
    const canvas = field.current;
    const context = canvas?.getContext("2d");
    if (!canvas || !context) return;
    const still = window.matchMedia("(prefers-reduced-motion: reduce)");
    const start = Math.random() * 1000;
    draw(canvas, context, start);
    let last = -Infinity;
    let frame = 0;
    function next(now: number) {
      frame = requestAnimationFrame(next);
      if (now - last < frameMs - 2 || !canvas!.offsetParent) return;
      last = now;
      draw(canvas!, context!, start + (still.matches ? 0 : now / 1000));
    }
    frame = requestAnimationFrame(next);
    return () => cancelAnimationFrame(frame);
  }, []);
  return (
    <div className="relative mb-3.5 flex items-center justify-center py-3">
      <canvas
        ref={field}
        aria-hidden="true"
        style={{ width, height }}
        className="pointer-events-none absolute top-1/2 left-1/2 max-w-none -translate-x-1/2 -translate-y-1/2 text-foreground select-none"
      />
      <OwcLogo className="relative h-7 w-auto text-foreground" />
    </div>
  );
}
