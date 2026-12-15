import { Invitations } from "@/features/network/invitations";
import { EmptyState, PropertyList, Screen } from "@/components/layout/screen";
import { Button } from "@/components/ui/button";
import type { Contribution } from "@/lib/control";
import { copyText } from "@/lib/native";
import { useContext, useState } from "react";
import { RunPeerAction } from "./peer-action";
import { useStatus } from "./queries";

export function PeerScreen() {
  const status = useStatus();
  const peer = status.data?.peer;
  const removed = new Set(peer?.removed);

  const run = useContext(RunPeerAction);
  const [action, select] = useState<"stop" | "restart" | null>(null);
  const target = `${status.data?.ssh ?? "This computer"} · ${status.data?.network}`;
  return (
    <Screen title="Peer" subtitle={target}>
      {status.isError ? (
        <EmptyState>Could not reach the peer: {status.error.message}</EmptyState>
      ) : peer ? (
        <div className="space-y-3 p-4 text-[13px]">
          <PropertyList
            rows={[
              ["Network ID", <span className="font-mono break-all select-text">{peer.networkId}</span>],
              ["Fleet ID", <span className="font-mono break-all select-text">{peer.fleetId}</span>],
              ["Peer ID", <span className="font-mono break-all select-text">{peer.peerId}</span>],
              ["Active crawls", peer.activeCrawls.toString()],
            ]}
          />
          <Button variant="outline" size="xs" onClick={() => copyText(peer.peerId)}>
            Copy peer ID
          </Button>
          <div className="flex flex-wrap items-center gap-3">
            {action ? <>
              <p>{action === "stop" ? "Stop" : "Restart"} the peer on {target}? This interrupts active work.</p>
              <Button variant="destructive" onClick={() => run(action)}>Confirm {action}</Button>
              <Button variant="outline" onClick={() => select(null)}>Cancel</Button>
            </> : <>
              <Button variant="outline" onClick={() => select("restart")}>Restart peer</Button>
              <Button variant="outline" onClick={() => select("stop")}>Stop peer</Button>
            </>}
          </div>
          <Invitations ssh={status.data?.ssh ?? null} />
          <h2 className="font-medium">Known peers</h2>
          {Object.entries(peer.fleetIds).map(([id, fleet]) => (
            <div key={id} className="break-all select-text">
              <p>Peer <span className="font-mono">{id}</span>{removed.has(id) && " (removed)"}</p>
              <p>Fleet <span className="font-mono">{fleet}</span>{fleet === peer.fleetId && " (this peer’s fleet)"}</p>
            </div>
          ))}
          <h2 className="font-medium">This peer’s contribution</h2>
          <Resources contribution={peer.contribution} />
          <h2 className="font-medium">Direct neighbours ({Object.keys(peer.neighbours).length})</h2>
          {Object.entries(peer.neighbours).map(([id, contribution]) => (
            <div className="space-y-2" key={id}>
              <p className="font-mono break-all select-text">{id}</p>
              {contribution ? <Resources contribution={contribution} /> : <p>No current contribution</p>}
            </div>
          ))}
        </div>
      ) : null}
    </Screen>
  );
}

function Resources({ contribution }: { contribution: Contribution }) {
  const amount = (n: number | null, unit: string) => n === null ? "Unknown" : `${n.toLocaleString()} ${unit}`;
  return (
    <PropertyList
      rows={[
        ["Roles", contribution.roles.join(", ") || "None"],
        ["CPU", amount(contribution.cpu_millicores, "millicores")],
        ["Memory", amount(contribution.memory_bytes, "bytes")],
        ["Disk", amount(contribution.disk_bytes, "bytes")],
        ["Inbound", amount(contribution.inbound_bytes_per_second, "bytes/s")],
        ["Outbound", amount(contribution.outbound_bytes_per_second, "bytes/s")],
        ["IP country (hint)", contribution.ip_country ?? "Unknown"],
      ]}
    />
  );
}
