import { queryOptions, useMutation, useMutationState, useQueryClient } from "@tanstack/react-query";
import { control, type NetworkStatus, type Scope, type Value } from "@/lib/control";
import { peerKeys } from "@/features/peer/queries";
import { type Crawl, type History, historySql, pageSize, summaries } from "./history";
import { activity, activitySql, type CaptureFilters, capturesSql } from "./captures";

export function historyQuery(scope: Scope, fleet: string, history: History, requesting: boolean) {
  return queryOptions({
    queryKey: ["crawls", scope, fleet, history],
    networkMode: "always",
    queryFn: async ({ signal }) => {
      const answer = await control.sql(historySql(history, fleet), signal, scope);
      return {
        rows: summaries(answer.rows), more: answer.rows.length > pageSize, incomplete: answer.incompleteSummaries,
        elapsed: answer.elapsedMs,
      };
    },
    refetchInterval: ({ state: { data, status } }) => {
      if (status === "error") return 60000;
      const active = requesting || data?.rows.some((row) => !row.finished);
      return active ? Math.max(requesting ? 1000 : 5000, 5 * (data?.elapsed ?? 0)) : 60000;
    },
    gcTime: 30000,
  });
}

function captureQuery<T>(scope: Scope, crawl: Crawl, sql: string, read: (rows: Value[][]) => T) {
  const revision = `${crawl.saved}/${crawl.indexed}/${crawl.status}`;
  return queryOptions({
    queryKey: ["crawl-captures", scope, crawl.id, sql],
    networkMode: "always",
    queryFn: async ({ signal }) => {
      const answer = await control.sql(sql, signal, scope);
      return { value: read(answer.rows), coverage: answer.coverage, uncertain: answer.indexingUncertain, revision };
    },
    staleTime: ({ state }) => state.data?.revision === revision ? Infinity : 0,
    refetchInterval: ({ state }) => state.status === "success" && state.data?.revision !== revision ? 30000 : false,
    gcTime: 120000,
  });
}

export function activityQuery(scope: Scope, crawl: Crawl) {
  return captureQuery(scope, crawl, activitySql(crawl.id), activity);
}

export function previewQuery(scope: Scope, crawl: Crawl, filters: CaptureFilters) {
  return captureQuery(scope, crawl, capturesSql(crawl.id, filters, true), (rows) => rows);
}

type Request = Parameters<typeof control.requestCrawl>[0];

export function useRequests(scope: Scope) {
  return useMutationState({
    filters: { mutationKey: ["request-crawl", scope], status: "pending" },
    select: (mutation) => mutation.state.variables as Request,
  });
}

export function useRequestCrawl(scope: Scope) {
  const client = useQueryClient();
  const refresh = () => void client.invalidateQueries({ queryKey: ["crawls", scope] });
  return useMutation({
    mutationKey: ["request-crawl", scope],
    networkMode: "always",
    retry: false,
    mutationFn: async (request: Request) => {
      try {
        const result = control.requestCrawl(request);
        refresh();
        await result;
      } catch (error) {
        const status = client.getQueryData<NetworkStatus>([...peerKeys.status, scope.generation]);
        if (status?.peer?.networkId === scope.networkId) throw error;
      }
    },
    onSettled: refresh,
  });
}
