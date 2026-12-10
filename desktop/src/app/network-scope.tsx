import { useQueryClient } from "@tanstack/react-query";
import { useEffect, useRef } from "react";
import { networkKeys, useSelectedNetwork } from "@/features/network/queries";
import { peerKeys, useStatus } from "@/features/peers/queries";
import { clearQuery } from "@/features/query/run";

const KEPT = new Set<unknown>([peerKeys.status[0], networkKeys.networks[0]]);

export function NetworkScope() {
  const queryClient = useQueryClient();
  const selected = useSelectedNetwork();
  const status = useStatus().data;
  const peerNetwork = status?.network;
  const scope = `${selected ?? ""}/${peerNetwork ?? ""}/${status?.peer ? "running" : "stopped"}`;
  const previous = useRef<string | null>(null);

  useEffect(() => {
    if (selected === undefined || peerNetwork === undefined) return;
    if (previous.current !== null && previous.current !== scope) {
      clearQuery();
      void queryClient.resetQueries({ predicate: (query) => !KEPT.has(query.queryKey[0]) });
    }
    previous.current = scope;
  }, [scope, selected, peerNetwork, queryClient]);

  return null;
}
