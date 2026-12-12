import { useContext, useState } from "react";
import { Button } from "@/components/ui/button";
import { Dialog, DialogContent, DialogDescription, DialogFooter, DialogHeader, DialogTitle } from "@/components/ui/dialog";
import { RunPeerAction } from "./peer-action";
import { type Column, DataTable } from "@/components/data-table";
import { EmptyState, Inspector, InspectorSection, PropertyList, Screen } from "@/components/layout/screen";
import { StateLabel } from "@/components/state-dot";
import { Tag } from "@/components/ui/tag";
import { count } from "@/lib/text";
import { useSelection } from "@/lib/use-selection";
import type { NetworkStatus, OwnPeer } from "@/lib/control";
import { copyText, showContextMenu } from "@/lib/native";
import { useOwnPeers, useStatus } from "./queries";

type PeerRow = {
  peerId: string;
  thisMachine: boolean;
  online: boolean;
  reach: string;
  storage: string;
  doing: string;
  details: [string, string][];
};

const columns: Column<PeerRow>[] = [
  {
    key: "peer",
    header: "Peer",
    cell: (peer) => (
      <span className="inline-flex items-center gap-2">
        <span className="font-mono">{shorten(peer.peerId)}</span>
        {peer.thisMachine && <Tag>this computer</Tag>}
      </span>
    ),
  },
  {
    key: "state",
    header: "State",
    cell: (peer) => <StateLabel tone={peer.online ? "success" : "idle"}>{peer.online ? "online" : "offline"}</StateLabel>,
  },
  { key: "reach", header: "Reach", cell: (peer) => peer.reach },
  {
    key: "storage",
    header: "Storage",
    align: "right",
    cell: (peer) => peer.storage || <span className="text-muted-foreground">—</span>,
  },
  { key: "doing", header: "Doing", cell: (peer) => <span className="text-muted-foreground">{peer.doing}</span> },
];

export function PeersScreen() {
  const status = useStatus();
  const ownPeers = useOwnPeers();
  const rows = [
    ...thisMachineRow(status.data),
    ...(ownPeers.data ?? []).filter((peer) => !peer.thisMachine).map(sampleRow),
  ];
  const { selected, selectedKey, select } = useSelection(rows, (peer) => peer.peerId);

  function openMenu(peer: PeerRow) {
    void showContextMenu([{ label: "Copy peer id", action: () => copyText(peer.peerId) }]);
  }

  return (
    <Screen
      title="Peers"
      subtitle={status.data ? `${status.data.ssh ?? "This computer"} · ${status.data.network}` : "Your computers"}
      inspector={
        <Inspector>
          {selected ? <PeerDetails peer={selected} /> : <EmptyState className="h-full">No peer selected</EmptyState>}
          {status.data?.peer && selected?.peerId === status.data.peer.peerId && (
            <InspectorSection title="Connected peer">
              <PeerControls status={status.data} />
            </InspectorSection>
          )}
        </Inspector>
      }
    >
      {ownPeers.isError ? (
        <EmptyState>Could not read your peers: {ownPeers.error.message}</EmptyState>
      ) : status.isPending || ownPeers.isPending || rows.length === 0 ? null : (
        <DataTable
          label="Your peers"
          rememberWidthsAs="peers"
          rows={rows}
          columns={columns}
          rowKey={(peer) => peer.peerId}
          selectedKey={selectedKey}
          onSelect={select}
          onContextMenu={openMenu}
        />
      )}
    </Screen>
  );
}

function PeerDetails({ peer }: { peer: PeerRow }) {
  return (
    <>
      <InspectorSection>
        <p className="font-mono text-xs break-all select-text">{peer.peerId}</p>
        <div className="flex items-center gap-2">
          <StateLabel tone={peer.online ? "success" : "idle"}>{peer.online ? "online" : "offline"}</StateLabel>
          <Tag>{peer.thisMachine ? "this computer" : "another computer"}</Tag>
        </div>
      </InspectorSection>
      <InspectorSection title="Details">
        <PropertyList rows={peer.details} />
      </InspectorSection>
    </>
  );
}

function thisMachineRow(status: NetworkStatus | undefined): PeerRow[] {
  const peer = status?.peer;
  if (!peer) return [];
  return [
    {
      peerId: peer.peerId,
      thisMachine: !status.ssh,
      online: true,
      reach: peer.reach ?? "unknown",
      storage: "",
      doing: `Crawling ${count(peer.activeCrawls, "site")}, ${count(peer.connectedPeers ?? 0, "peer")} connected`,
      details: [
        ["Reach", peer.reach ?? "unknown"],
        ["Connected peers", peer.connectedPeers?.toString() ?? "unknown"],
        ["Active crawls", peer.activeCrawls.toString()],
        ["Computer", status.ssh ?? "This computer"],
        ["Listening on", peer.listenAddresses.join("\n") || "nothing yet"],
      ],
    },
  ];
}

function sampleRow(peer: OwnPeer): PeerRow {
  return {
    peerId: peer.peerId,
    thisMachine: false,
    online: peer.online,
    reach: peer.open ? "open" : "not open",
    storage: peer.storageOffered,
    doing: peer.doing,
    details: [
      ["Reach", peer.open ? "open" : "not open"],
      ["Storage", peer.storageOffered],
      ["Doing", peer.doing],
    ],
  };
}

function shorten(peerId: string) {
  return peerId.length > 20 ? `${peerId.slice(0, 8)}…${peerId.slice(-6)}` : peerId;
}

function PeerControls({ status }: { status: NetworkStatus }) {
  const [action, setAction] = useState<"stop" | "restart" | null>(null);
  const run = useContext(RunPeerAction);
  const label = action === "stop" ? "Stop peer" : "Restart peer";
  return (
    <>
      <div className="flex flex-wrap gap-2">
        <Button size="sm" variant="outline" onClick={() => setAction("restart")}>
          Restart peer
        </Button>
        <Button size="sm" variant="outline" onClick={() => setAction("stop")}>
          Stop peer
        </Button>
      </div>
      <Dialog open={!!action} onOpenChange={(open) => !open && setAction(null)}>
        <DialogContent>
          <DialogHeader>
            <DialogTitle>{label}?</DialogTitle>
            <DialogDescription className="wrap-anywhere">
              This interrupts active crawls and queries on {status.ssh ?? "this computer"} in {status.network}.
              {action === "stop"
                ? " You’ll return to the start page. The peer will stay stopped."
                : " The app will reconnect once the same peer answers again."}
            </DialogDescription>
          </DialogHeader>
          <DialogFooter>
            <Button variant="outline" onClick={() => setAction(null)}>Cancel</Button>
            <Button variant="destructive" onClick={() => action && run(action)}>{label}</Button>
          </DialogFooter>
        </DialogContent>
      </Dialog>
    </>
  );
}
