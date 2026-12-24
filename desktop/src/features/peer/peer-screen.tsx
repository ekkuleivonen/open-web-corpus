import { useIsMutating, useMutation, useQuery, useQueryClient, type UseQueryResult } from "@tanstack/react-query";
import { Copy, Laptop } from "lucide-react";
import { type ReactNode, useContext, useState } from "react";
import { EmptyState, InspectorSection, PropertyList, Screen } from "@/components/layout/screen";
import { StateLabel } from "@/components/state-dot";
import { Button } from "@/components/ui/button";
import { Dialog, DialogContent, DialogHeader, DialogTitle } from "@/components/ui/dialog";
import { Timestamp } from "@/components/timestamp";
import { useOptionalResearch } from "@/app/research";
import { Invitations } from "@/features/network/invitations";
import { replacingPeer } from "@/features/network/queries";
import { DeletePeer, Heading, RemoteSolo, SetupColumn, SetupFlow } from "@/features/network/setup";
import { useBrowserSandbox } from "@/features/peer/browser-sandbox";
import {
  control,
  type BrowserCheck,
  type Member,
  type NetworkStatus,
  type Operation,
  type PeerDetails,
  type PeerStatus,
} from "@/lib/control";
import { copyText } from "@/lib/native";
import { Details, PeerLabel, Rename } from "./details";
import { type AfterSSH, fleetKey, inspection, inspectionState, members, request, useKnownPeers } from "./fleet";
import { RunPeerAction } from "./peer-action";
import { useStatus } from "./queries";
import { RemoteControls } from "./remote";
import { networkLabel } from "@/lib/text";

export function PeerScreen() {
  const status = useStatus();
  if (!status.isSuccess || !status.data.peer) return null;
  if (status.data.peer.solo && status.data.ssh)
    return (
      <Screen title="My fleet">
        <RemoteSolo ssh={status.data.ssh} />
      </Screen>
    );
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
  const known = useKnownPeers(useQueryClient());
  const research = useOptionalResearch();
  const [adding, add] = useState(false);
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
  if (adding)
    return (
      <Screen title="My fleet">
        <div className="min-h-0 flex-1 overflow-y-auto pt-[clamp(1rem,12vh,7rem)]">
          <SetupColumn>
            <SetupFlow
              page="create"
              generation={status.generation}
              initialName="My network"
              addComputer
              leave={() => add(false)}
            >
              <Heading>Add another computer</Heading>
              <p className="text-muted-foreground">
                This starts a network for your computers. Everything you’ve captured here stays.
              </p>
              <p className="text-muted-foreground">
                Have an invitation?{" "}
                <Button
                  variant="link"
                  className="h-auto p-0"
                  onClick={() => research?.openOperational("network")}
                >
                  Join that network
                </Button>{" "}
                first, then add your computers.
              </p>
            </SetupFlow>
          </SetupColumn>
        </div>
      </Screen>
    );
  return (
    <Screen title="My fleet" subtitle={peer.solo ? undefined : networkLabel(status.network, peer.networkId)}>
      <div className="shrink-0 border-b px-3 py-2">
        {peer.solo ? (
          <Button variant="outline" onClick={() => add(true)}>
            <Laptop />
            Add another computer
          </Button>
        ) : (
          <Invitations status={status} />
        )}
      </div>
      <div className="flex min-h-0 flex-1 text-[13px]">
        <nav aria-label="Peers in my fleet" className="w-[clamp(10.5rem,20vw,14rem)] shrink-0 space-y-1 overflow-y-auto p-2">
          {ids.map((id) => {
            const cached = known({ ...member, peerId: id });
            const seen = cached?.dataUpdatedAt;
            return (
              <button
                key={id}
                aria-current={peerId === id}
                onClick={() => select(id)}
                className="block w-full space-y-1 rounded-md p-2 text-left hover:bg-accent aria-current:bg-selected"
              >
                <PeerLabel id={id} local={id === here} profile={cached?.data?.profile} />
                <span className="block pl-6 text-[11px] text-muted-foreground">
                  {id === here && cached?.data?.profile.name && <span className="block">This computer</span>}
                  {id === peer.peerId ? (
                    "Connected peer"
                  ) : cached?.error ? (
                    <StateLabel tone="warning">Last check failed</StateLabel>
                  ) : seen ? (
                    <>
                      Last seen <Timestamp value={new Date(seen).toISOString()} now={Math.max(now, seen)} />
                    </>
                  ) : (
                    "No recent details"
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
          browser={peerId === peer.peerId ? peer.browser : null}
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
  browser: BrowserCheck | null | undefined;
};

function Selected({ member, query, now, network, connected, local, browser }: Props) {
  const client = useQueryClient();
  const [afterSSH, record] = useState<AfterSSH | null>(null);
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
  const state = inspectionState(query, afterSSH);
  const ready = state === "running" && !changing;
  const mode =
    state === "checking" || state === "reconnecting" || state === "failed" || changing ? null : state;
  return (
    <aside className="min-w-0 flex-1 overflow-auto border-l bg-panel" aria-label="Selected peer">
      <InspectorSection>
        <div className="flex flex-wrap items-center justify-between gap-1">
          <PeerLabel profile={info?.profile} local={local} id={member.peerId} />
          {info && <Rename profile={info.profile} save={ready ? edit.mutate : undefined} />}
        </div>
        <div className="flex flex-wrap items-center gap-y-1 divide-x text-xs text-muted-foreground [&>span]:px-2 [&>span:first-child]:pl-0">
          {info && <span>OWC {info.version}</span>}
          {connected && <span>Connected peer</span>}
          {local && info?.profile.name && <span>This computer</span>}
          <Button
            size="xs"
            variant="ghost"
            title={member.peerId}
            onClick={() => copyText(member.peerId)}
            className="text-muted-foreground hover:text-foreground"
          >
            <Copy />
            Copy peer ID
          </Button>
        </div>
        <details className="space-y-2 text-xs">
          <summary>Identity</summary>
          <PropertyList
            rows={[
              ["Peer ID", member.peerId],
              ["Fleet ID", member.fleetId],
              ["Network ID", member.networkId],
            ]}
          />
        </details>
        <div role="status" className="space-y-1 border-t pt-2 text-xs wrap-anywhere">
          <div className="flex flex-wrap items-center gap-x-3 gap-y-1">
            {state === "running" && <StateLabel tone="success">Live reply</StateLabel>}
            {state === "stopped" && <StateLabel tone="idle">Stopped via SSH</StateLabel>}
            {state === "recovery" && <StateLabel tone="warning">Unreachable</StateLabel>}
            {state === "rejected" && <StateLabel tone="error">Unverified</StateLabel>}
            {state === "unsupported" && <StateLabel tone="warning">Incompatible version</StateLabel>}
            {state === "failed" && <StateLabel tone="error">Check failed</StateLabel>}
            {state === "reconnecting" && <StateLabel tone="info">SSH succeeded. Reconnecting…</StateLabel>}
            {state === "checking" && <StateLabel tone="info">{info ? "Reconnecting…" : "Connecting…"}</StateLabel>}
            {info && <span className="text-muted-foreground">
              {state === "running" ? "Updated " : "Showing last known details · Last seen "}
              <Timestamp value={new Date(query.dataUpdatedAt).toISOString()} now={Math.max(now, query.dataUpdatedAt)} />
            </span>}
          </div>
          {state === "recovery" && afterSSH && afterSSH.at >= query.dataUpdatedAt && (
            <p>SSH succeeded, but the peer hasn’t reconnected.</p>
          )}
          {(state === "rejected" || state === "unsupported" || state === "failed") && (
            <p className="select-text">{query.error instanceof Error ? query.error.message : String(query.error)}</p>
          )}
          {edit.isPending && <p>Saving…</p>}
          {edit.isSuccess && <p>Changes confirmed by the peer.</p>}
          {edit.error && <p role="alert" className="text-destructive-foreground select-text">{String(edit.error)}</p>}
        </div>
        {connected && local ? (
          <LocalControls generation={member.generation} />
        ) : (
          !local && (
            <RemoteControls
              member={member}
              name={name}
              mode={mode}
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
      {connected && browser && <BrowserStatusSection browser={browser} generation={member.generation} />}
      {info && <Details network={networkLabel(network, member.networkId)} info={info} save={ready ? edit.mutate : undefined} />}
    </aside>
  );
}

function LocalControls({ generation }: { generation: number }) {
  const run = useContext(RunPeerAction);
  const deleting = useIsMutating({ mutationKey: replacingPeer }) > 0;
  const [action, select] = useState<"stop" | "restart" | "delete" | null>(null);
  return (
    <div className="flex flex-wrap items-center gap-2">
      {action && action !== "delete" ? (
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
          <Button variant="outline" size="sm" onClick={() => select("delete")}>
            Delete peer…
          </Button>
          <Dialog open={action === "delete"} onOpenChange={(open) => !open && !deleting && select(null)}>
            <DialogContent showCloseButton={!deleting}>
              <DialogHeader>
                <DialogTitle>Delete this computer’s peer?</DialogTitle>
              </DialogHeader>
              <DeletePeer generation={generation} close={() => select(null)} />
            </DialogContent>
          </Dialog>
        </>
      )}
    </div>
  );
}

export function BrowserStatusSection({
  browser,
  generation,
}: {
  browser: BrowserCheck;
  generation: number;
}) {
  const { pending, error, setAllowed } = useBrowserSandbox(generation);

  const statusLabel = browser.page ? (
    <StateLabel tone="success">{browser.allowNoSandbox ? "Complete (without sandbox)" : "Complete"}</StateLabel>
  ) : browser.sandboxBlocked && browser.allowNoSandbox ? (
    <StateLabel tone="info">Checking without sandbox…</StateLabel>
  ) : browser.sandboxBlocked ? (
    <StateLabel tone="warning">Sandbox blocked</StateLabel>
  ) : browser.problem ? (
    <StateLabel tone="warning">{browser.problem}</StateLabel>
  ) : (
    <StateLabel tone="info">Checking…</StateLabel>
  );

  const rows: [string, ReactNode][] = [["Status", <span className="font-sans">{statusLabel}</span>]];
  const label = browser.browser ?? browser.version;
  if (label) rows.push(["Browser", label]);
  if (!browser.page && browser.sandboxBlocked && browser.problem) {
    rows.push(["Problem", <span className="font-sans">{browser.problem}</span>]);
  }

  return (
    <InspectorSection title="Browser">
      <PropertyList rows={rows} />
      {browser.allowNoSandbox ? (
        <Button size="sm" variant="outline" disabled={pending} onClick={() => void setAllowed(false)}>
          {pending ? "Updating…" : "Require sandbox"}
        </Button>
      ) : (
        browser.sandboxBlocked && (
          <Button size="sm" variant="outline" disabled={pending} onClick={() => void setAllowed(true)}>
            {pending ? "Enabling…" : "Allow running without sandbox"}
          </Button>
        )
      )}
      {error && (
        <p role="alert" className="text-xs text-destructive-foreground select-text">
          {error}
        </p>
      )}
    </InspectorSection>
  );
}
