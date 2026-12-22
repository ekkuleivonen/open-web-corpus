import type { PeerReport, PeerStatus } from "@/lib/control";

type ParsedSemver = {
  major: number;
  minor: number;
  patch: number;
  pre: string[];
};

export function parseSemver(raw: string): ParsedSemver | null {
  const cleaned = raw.trim().replace(/^v/, "").split("+")[0];
  const [core, prePart] = cleaned.split("-", 2);
  const parts = core.split(".");
  if (parts.length !== 3 || parts.some((p) => !/^\d+$/.test(p))) return null;
  const [major, minor, patch] = parts.map(Number);
  const pre = prePart ? prePart.split(".") : [];
  return { major, minor, patch, pre };
}

export function compareSemver(a: ParsedSemver, b: ParsedSemver): number {
  if (a.major !== b.major) return a.major - b.major;
  if (a.minor !== b.minor) return a.minor - b.minor;
  if (a.patch !== b.patch) return a.patch - b.patch;
  if (a.pre.length === 0 && b.pre.length === 0) return 0;
  if (a.pre.length === 0) return 1;
  if (b.pre.length === 0) return -1;
  const len = Math.max(a.pre.length, b.pre.length);
  for (let i = 0; i < len; i++) {
    const left = a.pre[i];
    const right = b.pre[i];
    if (left === undefined) return -1;
    if (right === undefined) return 1;
    const leftNum = /^\d+$/.test(left);
    const rightNum = /^\d+$/.test(right);
    if (leftNum && rightNum) {
      const diff = Number(left) - Number(right);
      if (diff !== 0) return diff;
    } else if (leftNum !== rightNum) {
      return leftNum ? -1 : 1;
    } else if (left !== right) {
      return left < right ? -1 : 1;
    }
  }
  return 0;
}

export function newerFleetVersion(
  currentVersion: string,
  peer: Pick<PeerStatus, "peerId" | "fleetId" | "removed"> | null | undefined,
  reports: PeerReport[] | undefined,
): string | null {
  if (!peer || !reports?.length) return null;
  const current = parseSemver(currentVersion);
  if (!current) return null;
  const removed = new Set(peer.removed);
  let best: { raw: string; parsed: ParsedSemver } | null = null;
  for (const report of reports) {
    if (report.peer_id === peer.peerId) continue;
    if (report.fleet_id !== peer.fleetId) continue;
    if (removed.has(report.peer_id)) continue;
    if (!report.software_version) continue;
    const parsed = parseSemver(report.software_version);
    if (!parsed) continue;
    if (compareSemver(parsed, current) > 0 && (!best || compareSemver(parsed, best.parsed) > 0)) {
      best = { raw: report.software_version.trim().replace(/^v/, ""), parsed };
    }
  }
  return best?.raw ?? null;
}
