import { useQueryClient } from "@tanstack/react-query";
import { useLayoutEffect, useRef } from "react";
import { choicesKey } from "@/features/network/queries";
import { peerKeys, useStatus } from "@/features/peer/queries";
import { clearQuery } from "@/features/query/run";
import { lastActionError, newCrawlSheet, queryDraft } from "./session";

const KEPT = new Set<unknown>([peerKeys.status[0], choicesKey[0]]);

export function NetworkScope() {
  const queryClient = useQueryClient();
  const { data: status, isSuccess } = useStatus();
  const peerNetwork = status?.peer?.networkId;
  const scope = `${status?.generation}/${peerNetwork ?? ""}/${isSuccess && status?.peer ? "running" : "stopped"}`;
  const previous = useRef<string | null>(null);

  useLayoutEffect(() => {
    const draft = newCrawlSheet.get();
    if (draft && (!isSuccess || status.confirm || status.generation !== draft.scope.generation ||
      (peerNetwork && peerNetwork !== draft.scope.networkId))) {
      newCrawlSheet.set(null);
    }
    if (previous.current !== null && previous.current !== scope) {
      clearQuery();
      queryDraft.set(null);
      lastActionError.set(null);
      void queryClient.resetQueries({ predicate: (query) => !KEPT.has(query.queryKey[0]) });
    }
    previous.current = scope;
  }, [scope, queryClient, status, isSuccess, peerNetwork]);

  return null;
}
