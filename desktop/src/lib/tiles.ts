export function litTiles(value: number, amount: number, slots: number) {
  return value > 0 ? Math.max(1, Math.min(slots, Math.round(value / amount))) : 0;
}

export function tileAmount(highest: number, slots: number) {
  for (let scale = 1; ; scale *= 10) {
    for (const step of [1, 2, 5]) {
      if (step * scale * slots >= highest) return step * scale;
    }
  }
}
