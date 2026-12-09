import { useState } from "react";
import { type Column, DataTable } from "@/components/data-table";
import { EmptyState, Inspector, InspectorSection, PropertyList, Screen } from "@/components/layout/screen";
import { StateLabel } from "@/components/state-dot";
import { Tag } from "@/components/ui/tag";
import { count } from "@/lib/text";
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
  const ownPeers = useOwnPeers().data ?? [];
  const rows = [...thisMachineRow(status.data), ...ownPeers.filter((peer) => !peer.thisMachine).map(sampleRow)];
  const [selectedId, setSelectedId] = useState<string | null>(null);
  const selected = rows.find((row) => row.peerId === selectedId) ?? rows[0];

  function openMenu(peer: PeerRow) {
    void showContextMenu([{ label: "Copy peer id", action: () => copyText(peer.peerId) }]);
  }

  return (
    <Screen
      title="Peers"
      subtitle={status.data ? `Your computers in ${status.data.network}` : "Your computers"}
      inspector={
        <Inspector>
          {selected ? <PeerDetails peer={selected} /> : <EmptyState className="h-full">No peer selected</EmptyState>}
        </Inspector>
      }
    >
      {status.isError ? (
        <EmptyState>Could not reach the peer: {String(status.error)}</EmptyState>
      ) : rows.length === 0 && !status.isPending ? (
        <EmptyState>
          No peer is running. Start one with <code className="mx-1 font-mono">owc peer start</code>.
        </EmptyState>
      ) : (
        <DataTable
          label="Your peers"
          rows={rows}
          columns={columns}
          rowKey={(peer) => peer.peerId}
          selectedKey={selected?.peerId}
          onSelect={(peer) => setSelectedId(peer.peerId)}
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
      thisMachine: true,
      online: true,
      reach: peer.reach ?? "unknown",
      storage: "",
      doing: `Crawling ${count(peer.activeCrawls, "site")}, ${count(peer.connectedPeers ?? 0, "peer")} connected`,
      details: [
        ["Reach", peer.reach ?? "unknown"],
        ["Connected peers", peer.connectedPeers?.toString() ?? "unknown"],
        ["Active crawls", peer.activeCrawls.toString()],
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
