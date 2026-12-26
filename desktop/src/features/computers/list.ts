import { useQueries } from "@tanstack/react-query";
import { useChoices } from "@/features/network/queries";
import { inspection, inspectionState, members } from "@/features/peer/fleet";
import { useStatus } from "@/features/peer/queries";
import type { Connection, Member, PeerDetails, Pending } from "@/lib/control";
import { createStore } from "@/lib/store";

export type Computer = {
  peerId: string;
  here: boolean;
  mine: boolean;
  name: string;
  ssh: string | null;
  pending: Pending | null;
  state: "running" | "checking" | "offline" | "update" | "problem";
  problem: string | null;
  seen: number | null;
  details: PeerDetails | null;
};

export type OpenDialog = { add: string | null } | { peerId: string } | null;
export const openDialog = createStore<OpenDialog>(null);

export type Refusal = { reason: string; discard: boolean };
export const refusals = createStore<Record<string, Refusal>>({});

export function refusal(computer: Computer) {
  const refused = computer.pending && computer.ssh ? refusals.get()[computer.ssh] : undefined;
  return refused && !refused.discard ? refused.reason : null;
}

export function parseAddress(text: string) {
  const words = text.trim().replace(/^ssh\s+/, "").split(/\s+/).filter(Boolean);
  let port: string | null = null;
  let host = "";
  for (let i = 0; i < words.length; i++) {
    if (words[i] === "-p") port = words[++i] ?? null;
    else if (words[i].startsWith("-p")) port = words[i].slice(2);
    else if (!words[i].startsWith("-") && !host) host = words[i];
  }
  const url = /^ssh:\/\/([^/]+?)(?::(\d+))?\/?$/.exec(host);
  const plain = /^([^:]+):(\d+)$/.exec(host);
  if (url) [host, port] = [url[1], url[2] ?? port];
  else if (plain) [host, port] = [plain[1], plain[2]];
  return port && port !== "22" ? `ssh://${host}:${port}` : host;
}

export function addressName(ssh: string) {
  return ssh.replace(/^ssh:\/\//, "").replace(/:\d+$/, "").replace(/^[^@]*@/, "");
}

function isAlias(ssh: string) {
  return !ssh.includes("@") && !ssh.includes("://") && !/^[\d.]+$/.test(ssh);
}

export function nameOf(ssh: string | null, known: string | undefined, peerId: string) {
  if (ssh && isAlias(ssh)) return ssh;
  return known || (ssh ? addressName(ssh) : `${peerId.slice(0, 8)}…`);
}

const states = {
  running: "running",
  stopped: "running",
  checking: "checking",
  reconnecting: "checking",
  recovery: "offline",
  unsupported: "update",
  rejected: "problem",
  failed: "problem",
} as const;

export function useComputers() {
  const status = useStatus().data;
  const saved = useChoices().data?.saved ?? [];
  const peer = status?.peer;
  const ids = peer ? (peer.solo ? [peer.peerId] : members(peer)) : [];
  const member = (peerId: string): Member => ({
    generation: status?.generation ?? 0,
    networkId: peer?.networkId ?? "",
    fleetId: peer?.fleetId ?? "",
    peerId,
  });
  const queries = useQueries({ queries: ids.map((id) => inspection(member(id))) });
  const remote = saved.filter(({ target }) => target.ssh);
  const address = (id: string) => remote.find(({ peerId }) => peerId === id);
  const computers: Computer[] = ids.map((peerId, i) => {
    const query = queries[i];
    const here = peerId === peer!.peerId;
    const ssh = address(peerId)?.target.ssh ?? null;
    const details = query.data ?? null;
    const state = states[inspectionState(query, null)];
    return {
      peerId,
      here,
      mine: true,
      name: here ? "This computer" : nameOf(ssh, details?.profile.name || address(peerId)?.name, peerId),
      ssh,
      pending: address(peerId)?.pending ?? null,
      state: here ? "running" : state === "checking" && !details && query.errorUpdateCount ? "offline" : state,
      problem: query.error ? String(query.error instanceof Error ? query.error.message : query.error) : null,
      seen: query.dataUpdatedAt || null,
      details,
    };
  });
  for (const connection of remote) {
    if (!peer || ids.includes(connection.peerId)) continue;
    const ssh = connection.target.ssh!;
    computers.push({
      peerId: connection.peerId,
      here: false,
      mine: false,
      name: nameOf(ssh, connection.name, connection.peerId),
      ssh,
      pending: connection.pending ?? null,
      state: "offline",
      problem: null,
      seen: null,
      details: null,
    });
  }
  return { computers, status, member };
}

function clock(at: number) {
  const date = new Date(at);
  const today = date.toDateString() === new Date().toDateString();
  return today
    ? date.toLocaleTimeString([], { hour: "2-digit", minute: "2-digit" })
    : date.toLocaleDateString([], { day: "numeric", month: "short" });
}

export function summary(computer: Computer) {
  if (refusal(computer)) return "Has the only copy of some pages";
  if (computer.pending === "move") return "Moves when it’s back";
  if (computer.pending === "remove") return "Resets when it’s back";
  if (!computer.mine) return "Not added yet";
  if (computer.state === "checking") return "Checking…";
  if (computer.state === "offline") return computer.seen ? `Offline since ${clock(computer.seen)}` : "Offline";
  if (computer.state === "update") return "Needs an update";
  if (computer.state === "problem") return "Needs a look";
  return null;
}

export function tone(computer: Computer) {
  if (refusal(computer)) return "warning";
  if (computer.pending) return "info";
  if (computer.state === "running" && computer.mine) return "success";
  return computer.state === "update" || computer.state === "problem" ? "warning" : "idle";
}

export function waiting(saved: Connection[]) {
  return saved.filter(({ target, pending }) => target.ssh && pending);
}
