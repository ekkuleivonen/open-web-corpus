import { forceCollide, forceLink, forceSimulation, forceX, forceY, type SimulationNodeDatum } from "d3-force";
import type { LinkDirection } from "./sql";

export type LinksLayoutInput = {
  direction: LinkDirection;
  count: number;
};

export type LinksLayoutPoint = SimulationNodeDatum & {
  x: number;
  y: number;
  goalX: number;
  goalY: number;
  radius: number;
  above: boolean;
  direction: LinkDirection | "centre";
};

export type LinksProjectedPoint = {
  x: number;
  y: number;
  ux: number;
  uy: number;
  countPosition: { x: number; y: number } | null;
  labelWidth: number;
};

const layoutWidth = 560;
const centreX = layoutWidth / 2;
const halfTarget = 22;
const drift = 2;
const arrowSpace = 12;

function clamp(value: number, min: number, max: number) {
  if (min >= max) return (min + max) / 2;
  return Math.max(min, Math.min(max, value));
}

function hemisphereAngles(total: number): number[] {
  if (total <= 0) return [];
  if (total === 1) return [0];
  if (total === 2) return [-0.62, 0.62];
  if (total === 3) return [-0.84, 0, 0.84];
  const span = Math.min(1.16, 0.78 + (total - 3) * 0.08);
  return Array.from({ length: total }, (_, index) => -span + (2 * span * index) / (total - 1));
}

export function linksLayout(items: LinksLayoutInput[], width: number, height: number, arrive: boolean) {
  const safeWidth = Math.max(240, width);
  const safeHeight = Math.max(240, height);
  const scale = safeWidth / layoutWidth;
  const compact = safeWidth < 540 || safeHeight < 350;
  const short = safeHeight < 420;
  const countWidth = short ? 24 : 30;
  const innerRing = short ? 0.86 : 0.76;
  const spread = !arrive ? 1 : safeWidth < 660 ? 0.86 : 0.68;
  const peak = Math.max(1, ...items.map((item) => item.count));

  const incomingOrder = new Map<number, number>();
  const outgoingOrder = new Map<number, number>();
  let incomingTotal = 0;
  let outgoingTotal = 0;
  items.forEach((item, index) => {
    if (item.direction === "incoming") {
      incomingOrder.set(index, incomingTotal++);
    } else {
      outgoingOrder.set(index, outgoingTotal++);
    }
  });

  const incomingAngles = hemisphereAngles(incomingTotal);
  const outgoingAngles = hemisphereAngles(outgoingTotal);
  const maxSide = Math.max(incomingTotal, outgoingTotal);

  const centreRadius = compact ? 36 : 46;
  const horizontalReach = Math.max(96, centreX - 56);
  const verticalReach = Math.max(72, safeHeight / 2 - 48);

  const points: LinksLayoutPoint[] = [
    {
      radius: centreRadius,
      above: false,
      direction: "centre",
      goalX: centreX,
      goalY: safeHeight / 2,
      x: centreX,
      y: safeHeight / 2,
    },
    ...items.map((item, index) => {
      const isIncoming = item.direction === "incoming";
      const sideIndex = isIncoming ? incomingOrder.get(index)! : outgoingOrder.get(index)!;
      const sideTotal = isIncoming ? incomingTotal : outgoingTotal;
      const localAngle = isIncoming ? incomingAngles[sideIndex] : outgoingAngles[sideIndex];
      const distance = sideTotal < 4 ? 0.82 : sideIndex % 2 === 0 ? 1 : innerRing;
      const sign = isIncoming ? -1 : 1;
      const dx = sign * horizontalReach * distance * Math.cos(localAngle);
      const dy = verticalReach * distance * Math.sin(localAngle);
      const radius = 6 + (compact ? 9 : 13) * Math.sqrt(Math.max(1, item.count) / peak);
      return {
        radius,
        above: dy < 0,
        direction: item.direction,
        goalX: centreX + dx,
        goalY: safeHeight / 2 + dy,
        x: centreX + dx * spread,
        y: safeHeight / 2 + dy * spread,
      };
    }),
  ];

  const centre = points[0];
  const links = points.slice(1).map((target) => ({ source: centre, target }));
  const nodeCollision = maxSide > 8 ? (compact ? 30 : 34) : compact ? 40 : 42;
  const strength = (p: LinksLayoutPoint) => (p === centre ? 0.6 : 0.16);

  const simulation = forceSimulation(points)
    .stop()
    .alphaDecay(0.08)
    .velocityDecay(0.32)
    .force(
      "links",
      forceLink<LinksLayoutPoint, (typeof links)[number]>(links)
        .strength(0.14)
        .distance(({ target }) => Math.hypot(target.goalX - centre.goalX, target.goalY - centre.goalY)),
    )
    .force("x", forceX<LinksLayoutPoint>((p) => p.goalX).strength(strength))
    .force("y", forceY<LinksLayoutPoint>((p) => p.goalY).strength(strength))
    .force(
      "space",
      forceCollide<LinksLayoutPoint>((p) => (p === centre ? centreRadius + 16 : nodeCollision)).iterations(3),
    );

  function move(p: LinksLayoutPoint, x: number, y: number, allowCrossHemisphere = false) {
    const margin = p === centre ? p.radius + 10 : 48;
    const minX = margin / scale;
    const maxX = layoutWidth - margin / scale;
    let clampedX = clamp(x, minX, maxX);
    if (!allowCrossHemisphere && p.direction !== "centre") {
      const clearance = (centre.radius + p.radius + 16) / scale;
      if (p.direction === "incoming") {
        clampedX = clamp(clampedX, minX, Math.max(minX, centre.x - clearance));
      } else {
        clampedX = clamp(clampedX, Math.min(maxX, centre.x + clearance), maxX);
      }
    }
    p.x = clampedX;
    p.y = clamp(y, margin, safeHeight - margin);
  }

  function pin(index: number, dx = 0, dy = 0) {
    for (const [i, p] of points.entries()) {
      if (i === index) {
        move(p, p.x + dx / scale, p.y + dy, true);
        p.fx = p.x;
        p.fy = p.y;
      } else {
        p.fx = p.fy = null;
      }
    }
    if (dx || dy || index < 0) simulation.alpha(0.55);
  }

  function labelY(p: LinksLayoutPoint) {
    return p.y + (p.above ? -1 : 1) * (p.radius + 14);
  }

  function project(p: LinksLayoutPoint, shiftX = 0, shiftY = 0) {
    const x = p.x * scale + shiftX;
    const y = p.y + shiftY;
    const dx = centre.x * scale - x;
    const dy = centre.y - y;
    const distance = Math.hypot(dx, dy) || 1;
    const ux = dx / distance;
    const uy = dy / distance;
    const gap = distance - centre.radius - p.radius - arrowSpace;
    const offset =
      p.direction === "incoming"
        ? p.radius + gap / 2
        : p.radius + arrowSpace + gap / 2;
    const countPosition =
      p === centre || gap < countWidth + 4
        ? null
        : { x: x + ux * offset, y: y + uy * offset };
    return { x, y, ux, uy, countPosition };
  }

  function labelWidth(p: LinksLayoutPoint, positions: ReturnType<typeof project>[]) {
    const y = labelY(p);
    let space = Math.min(96, p.x * scale - 6, safeWidth - p.x * scale - 6);
    for (const other of points) {
      if (p === other) continue;
      const gap = Math.abs(p.x - other.x) * scale;
      const target = Math.max(halfTarget, other.radius + 5);
      if (Math.abs(y - other.y) < target + 15) space = Math.min(space, gap - target - 6);
      if (other !== centre && Math.abs(y - labelY(other)) < 24) space = Math.min(space, (gap - 8) / 2);
    }
    for (const { countPosition } of positions) {
      if (countPosition && Math.abs(y - countPosition.y) < 19) {
        space = Math.min(space, Math.abs(p.x * scale - countPosition.x) - countWidth / 2 - 5);
      }
    }
    return Math.max(32, Math.floor(space * 2));
  }

  function tick(time: number, settle = false): LinksProjectedPoint[] {
    if (simulation.alpha() > 0.001) simulation.tick(settle ? 90 : 1);
    for (const p of points) {
      move(p, p.x, p.y, p.fx != null);
    }
    const positions = points.map((p) => project(p));
    return points.map((p, i) => {
      const point =
        p.fx == null && i > 0 && !settle
          ? project(p, drift * Math.sin(time / 1600 + i), drift * Math.cos(time / 1900 + i))
          : positions[i];
      return { ...point, labelWidth: i > 0 ? labelWidth(p, positions) : 0 };
    });
  }

  return { points, pin, tick, moving: () => simulation.alpha() > 0.001 };
}
