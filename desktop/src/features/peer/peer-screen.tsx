import { EmptyState, PropertyList, Screen } from "@/components/layout/screen";
import { Button } from "@/components/ui/button";
import { copyText } from "@/lib/native";
import { useContext, useState } from "react";
import { RunPeerAction } from "./peer-action";
import { useStatus } from "./queries";

export function PeerScreen() {
  const status = useStatus();
  const peer = status.data?.peer;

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
              ["Peer id", <span className="font-mono break-all select-text">{peer.peerId}</span>],
              ["Active crawls", peer.activeCrawls.toString()],
            ]}
          />
          <Button variant="outline" size="xs" onClick={() => copyText(peer.peerId)}>
            Copy peer id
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
        </div>
      ) : null}
    </Screen>
  );
}
