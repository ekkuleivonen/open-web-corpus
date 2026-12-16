import { forceCollide, forceLink, forceSimulation, forceX, forceY, type SimulationNodeDatum } from "d3-force";

type SitePoint = SimulationNodeDatum & {
  x: number; y: number; goalX: number; goalY: number; radius: number; above: boolean;
};

const layoutWidth = 560;
const centreX = layoutWidth / 2;
const halfTarget = 22;
const drift = 2;

function clamp(x: number, margin: number, size: number) {
  return Math.max(margin, Math.min(size - margin, x));
}

export function siteLayout(sources: number[], width: number, height: number, arrive: boolean) {
  const scale = width / layoutWidth;
  const compact = width < 540;
  const spread = !arrive ? 1 : width < 660 ? 0.86 : 0.68;
  const peak = Math.max(1, ...sources);
  const points: SitePoint[] = [0, ...sources].map((count, i) => {
    const angle = -2.25 + 2 * Math.PI * (i - 1) / Math.max(1, sources.length);
    const distance = !i ? 0 : sources.length < 5 ? 0.72 : i % 2 ? 1 : 0.73;
    const dx = (centreX - 55) * distance * Math.cos(angle);
    const dy = (height / 2 - 53) * distance * Math.sin(angle);
    const radius = i ? 6 + (compact ? 9 : 13) * Math.sqrt(count / peak) : compact ? 36 : 46;
    return {
      radius, above: dy < 0, goalX: centreX + dx, goalY: height / 2 + dy,
      x: centreX + dx * spread, y: height / 2 + dy * spread,
    };
  });
  const centre = points[0];
  const links = points.slice(1).map((target) => ({ source: centre, target }));
  const strength = (p: SitePoint) => p === centre ? 0.5 : 0.11;
  const simulation = forceSimulation(points).stop().alphaDecay(0.08).velocityDecay(0.32)
    .force("links", forceLink<SitePoint, typeof links[number]>(links).strength(0.14)
      .distance(({ target }) => Math.hypot(target.goalX - centre.goalX, target.goalY - centre.goalY)))
    .force("x", forceX<SitePoint>((p) => p.goalX).strength(strength))
    .force("y", forceY<SitePoint>((p) => p.goalY).strength(strength))
    .force("space", forceCollide<SitePoint>((p) => p === centre ? 62 : compact ? 45 : 42).iterations(3));

  function move(p: SitePoint, x: number, y: number) {
    const margin = p === centre ? p.radius + 10 : 48;
    p.x = clamp(x, margin / scale, layoutWidth);
    p.y = clamp(y, margin, height);
  }

  function pin(index: number, dx = 0, dy = 0) {
    for (const [i, p] of points.entries()) {
      if (i === index) {
        move(p, p.x + dx / scale, p.y + dy);
        p.fx = p.x;
        p.fy = p.y;
      } else {
        p.fx = p.fy = null;
      }
    }
    if (dx || dy || index < 0) simulation.alpha(0.55);
  }

  function labelY(p: SitePoint) {
    return p.y + (p.above ? -1 : 1) * (p.radius + 14);
  }

  function labelWidth(p: SitePoint) {
    const y = labelY(p);
    let space = Math.min(90, p.x * scale - 6, width - p.x * scale - 6);
    for (const other of points) {
      if (p === other) continue;
      const gap = Math.abs(p.x - other.x) * scale;
      const target = Math.max(halfTarget, other.radius + 5);
      if (Math.abs(y - other.y) < target + 15) space = Math.min(space, gap - target - 6);
      if (other !== centre && Math.abs(y - labelY(other)) < 24) space = Math.min(space, (gap - 8) / 2);
    }
    return Math.max(32, Math.floor(space * 2));
  }

  function tick(time: number, settle = false) {
    if (simulation.alpha() > 0.001) simulation.tick(settle ? 90 : 1);
    for (const p of points) move(p, p.x, p.y);
    return points.map((p, i) => {
      const float = p.fx == null && i && !settle ? drift : 0;
      const x = p.x * scale + float * Math.sin(time / 1600 + i);
      const y = p.y + float * Math.cos(time / 1900 + i);
      const dx = centre.x * scale - x;
      const dy = centre.y - y;
      const distance = Math.hypot(dx, dy) || 1;
      return { x, y, labelWidth: i ? labelWidth(p) : 0, ux: dx / distance, uy: dy / distance };
    });
  }
  return { points, pin, tick, moving: () => simulation.alpha() > 0.001 };
}
