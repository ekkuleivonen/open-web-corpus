export function litTiles(value: number, amount: number, slots: number) {
  return value > 0 ? Math.max(1, Math.min(slots, Math.round(value / amount))) : 0;
}

export function tileAmount(highest: number, slots: number) {
  for (let scale = 1; ; scale *= 10) {
    for (const step of [1, 2, 3, 4, 5, 6, 8]) {
      if (step * scale * slots >= highest) return step * scale;
    }
  }
}

export function tilePath(x: number, y: number, size: number) {
  const round = Math.min(1.5, size / 5);
  const side = Number((size - 2 * round).toFixed(2));
  const corner = (dx: number, dy: number) => `a${round} ${round} 0 0 1 ${dx} ${dy}`;
  return `M${Number((x + round).toFixed(2))} ${Number(y.toFixed(2))}h${side}${corner(round, round)}v${side}${corner(-round, round)}h${-side}${corner(-round, -round)}v${-side}${corner(round, -round)}z`;
}
