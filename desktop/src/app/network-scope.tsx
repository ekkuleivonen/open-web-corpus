import { useQueryClient } from "@tanstack/react-query";
import { useLayoutEffect, useRef } from "react";
import { choicesKey } from "@/features/network/queries";
import { peerKeys, useStatus } from "@/features/peers/queries";
import { clearQuery } from "@/features/query/run";
import { lastActionError, newCrawlSheet, queryDraft } from "./session";

const KEPT = new Set<unknown>([peerKeys.status[0], choicesKey[0]]);

export function NetworkScope() {
  const queryClient = useQueryClient();
  const { data: status, isSuccess } = useStatus();
  const peerNetwork = status?.network;
  const scope = `${status?.generation}/${peerNetwork ?? ""}/${isSuccess && status?.peer && !status.peer.pendingApproval ? "running" : "stopped"}`;
  const previous = useRef<string | null>(null);

  useLayoutEffect(() => {
    if (previous.current !== null && previous.current !== scope) {
      newCrawlSheet.set(false);
      clearQuery();
      queryDraft.set(null);
      lastActionError.set(null);
      void queryClient.resetQueries({ predicate: (query) => !KEPT.has(query.queryKey[0]) });
    }
    previous.current = scope;
  }, [scope, queryClient]);

  return null;
}
