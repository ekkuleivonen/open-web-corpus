import { useIsMutating, useMutation, useQuery, useQueryClient, type UseQueryResult } from "@tanstack/react-query";
import { Copy } from "lucide-react";
import { useContext, useState } from "react";
import { EmptyState, InspectorSection, PropertyList, Screen } from "@/components/layout/screen";
import { Button } from "@/components/ui/button";
import { Timestamp } from "@/features/crawls/display";
import { Invitations } from "@/features/network/invitations";
import {
  control,
  type Member,
  type NetworkStatus,
  type Operation,
  type PeerDetails,
  type PeerStatus,
} from "@/lib/control";
import { copyText } from "@/lib/native";
import { Details, PeerLabel, Rename } from "./details";
import { fleetKey, inspection, known, members, request, Unreachable } from "./fleet";
import { RunPeerAction } from "./peer-action";
import { useStatus } from "./queries";
import { RemoteControls } from "./remote";

export function PeerScreen() {
  const status = useStatus();
  if (!status.isSuccess || !status.data.peer) return null;
  const ids = members(status.data.peer);
  if (!ids.length) return <EmptyState>The connected peer isn’t a current member of this fleet.</EmptyState>;
  return <Fleet status={status.data} peer={status.data.peer} ids={ids} now={status.dataUpdatedAt} />;
}

function Fleet({
  status,
  peer,
  ids,
  now,
}: {
  status: NetworkStatus;
  peer: PeerStatus;
  ids: string[];
  now: number;
}) {
  const client = useQueryClient();
  const [picked, select] = useState(peer.peerId);
  const peerId = ids.includes(picked) ? picked : peer.peerId;
  const member = { generation: status.generation, networkId: peer.networkId, fleetId: peer.fleetId, peerId };
  const query = useQuery(inspection(member));
  const local = useQuery({
    queryKey: ["this-computer", status.generation],
    queryFn: () => control.discover(null),
    enabled: !!status.ssh,
    retry: false,
    networkMode: "always",
  });
  const here = status.ssh ? local.data?.peerId : peer.peerId;
  return (
    <Screen title="My fleet" subtitle={status.network}>
      <div className="shrink-0 border-b px-4 py-2">
        <Invitations status={status} />
      </div>
      <div className="flex min-h-0 flex-1 text-[13px]">
        <nav aria-label="Peers in my fleet" className="w-1/3 max-w-72 shrink-0 space-y-1 overflow-y-auto p-2">
          {ids.map((id) => {
            const cached = known(client, { ...member, peerId: id });
            const seen = cached?.dataUpdatedAt;
            return (
              <button
                key={id}
                aria-current={peerId === id}
                onClick={() => select(id)}
                className="block w-full space-y-1 rounded-lg p-2 text-left hover:bg-muted aria-current:bg-primary/10"
              >
                <PeerLabel id={id} profile={cached?.data?.profile} />
                <span className="block pl-6 text-xs text-muted-foreground">
                  {id === here && <span className="block">This computer</span>}
                  {id === peer.peerId ? (
                    "Connected peer"
                  ) : seen ? (
                    <>
                      Last seen <Timestamp value={new Date(seen).toISOString()} now={Math.max(now, seen)} />
                    </>
                  ) : (
                    "Not seen yet"
                  )}
                </span>
              </button>
            );
          })}
        </nav>
        <Selected
          key={JSON.stringify(fleetKey(member))}
          member={member}
          query={query}
          now={now}
          network={status.network}
          connected={peerId === peer.peerId}
          local={peerId === here}
        />
      </div>
    </Screen>
  );
}

type Props = {
  member: Member;
  query: UseQueryResult<PeerDetails>;
  now: number;
  network: string;
  connected: boolean;
  local: boolean;
};

function Selected({ member, query, now, network, connected, local }: Props) {
  const client = useQueryClient();
  const [afterSSH, record] = useState<{ stopped: boolean; at: number } | null>(null);
  const mutationKey = fleetKey(member);
  const changing = useIsMutating({ mutationKey }) > 0;
  const edit = useMutation({
    mutationKey,
    mutationFn: (op: Operation) => request(member, op),
    retry: false,
    networkMode: "always",
    onSuccess: async (info) => {
      const queryKey = fleetKey(member);
      await client.cancelQueries({ queryKey });
      client.setQueryData(queryKey, info);
    },
    onError: () => client.invalidateQueries({ queryKey: fleetKey(member) }),
  });
  const info = query.data;
  const name = info?.profile.name || `${member.peerId.slice(0, 10)}…`;
  const waiting = afterSSH && afterSSH.at >= query.dataUpdatedAt;
  const failed = query.error instanceof Unreachable && (!waiting || query.errorUpdatedAt > afterSSH.at);
  const rejected = query.isError && !(query.error instanceof Unreachable);
  const stale = query.isError || query.failureCount > 0;
  const stopped = !!waiting && afterSSH.stopped && !rejected;
  const ready = query.isSuccess && !stale && !waiting && !changing;
  return (
    <aside className="min-w-0 flex-1 overflow-auto border-l bg-panel" aria-label="Selected peer">
      <InspectorSection>
        <div className="flex flex-wrap items-center justify-between gap-1">
          <PeerLabel profile={info?.profile} id={member.peerId} />
          {ready && info && <Rename profile={info.profile} save={edit.mutate} />}
        </div>
        <div className="flex flex-wrap items-center gap-x-2 text-xs text-muted-foreground">
          {info && <span>OWC {info.version}</span>}
          {connected && <span>Connected peer</span>}
          {local && <span>This computer</span>}
          <Button size="xs" variant="ghost" title={member.peerId} onClick={() => copyText(member.peerId)}>
            <Copy />
            Copy peer ID
          </Button>
        </div>
        <details className="text-xs">
          <summary>Identity</summary>
          <PropertyList
            rows={[
              ["Peer ID", member.peerId],
              ["Fleet ID", member.fleetId],
              ["Network ID", member.networkId],
            ]}
          />
        </details>
        <div role="status" className="space-y-1 text-xs">
          {stopped ? (
            <p>Stopped via SSH.</p>
          ) : failed ? (
            <p>
              {waiting && "SSH succeeded, but the peer hasn’t reconnected. "}Couldn’t reach {name}.
            </p>
          ) : rejected ? (
            <p>{String(query.error)}</p>
          ) : waiting ? (
            <p>SSH succeeded. Reconnecting…</p>
          ) : stale ? (
            <p>Reconnecting…</p>
          ) : (
            query.isPending && <p>Connecting…</p>
          )}
          {info && (stale || waiting) && (
            <p>
              Last seen{" "}
              <Timestamp
                value={new Date(query.dataUpdatedAt).toISOString()}
                now={Math.max(now, query.dataUpdatedAt)}
              />{" "}
              · Showing last known details
            </p>
          )}
          {edit.isPending && <p>Saving…</p>}
          {edit.isSuccess && <p>Changes confirmed by the peer.</p>}
          {edit.error && <p role="alert">{String(edit.error)}</p>}
        </div>
        {connected && local ? (
          <LocalControls />
        ) : (
          !local && (
            <RemoteControls
              member={member}
              name={name}
              mode={
                rejected
                  ? "rejected"
                  : changing
                    ? null
                    : stopped
                      ? "stopped"
                      : failed
                        ? "recovery"
                        : ready
                          ? "running"
                          : null
              }
              finished={async (stopped) => {
                const queryKey = fleetKey(member);
                await client.cancelQueries({ queryKey });
                record({ stopped, at: Date.now() });
                void client.invalidateQueries({ queryKey });
              }}
            />
          )
        )}
      </InspectorSection>
      {info && <Details network={network} info={info} save={ready ? edit.mutate : undefined} />}
    </aside>
  );
}

function LocalControls() {
  const run = useContext(RunPeerAction);
  const [action, select] = useState<"stop" | "restart" | null>(null);
  return (
    <div className="flex flex-wrap items-center gap-2">
      {action ? (
        <>
          <p>
            {action === "stop" ? "Stop" : "Restart"} the connected peer on this computer? This interrupts active
            work.
          </p>
          <Button variant="destructive" onClick={() => run(action)}>
            Confirm {action}
          </Button>
          <Button variant="outline" onClick={() => select(null)}>
            Cancel
          </Button>
        </>
      ) : (
        <>
          <Button variant="outline" size="sm" onClick={() => select("restart")}>
            Restart peer
          </Button>
          <Button variant="outline" size="sm" onClick={() => select("stop")}>
            Stop peer
          </Button>
        </>
      )}
    </div>
  );
}
