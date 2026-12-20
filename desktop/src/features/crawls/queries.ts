import { queryOptions, skipToken, useMutation, useMutationState, useQueries, useQuery, useQueryClient } from "@tanstack/react-query";
import { useState } from "react";
import { control, type NetworkStatus, type Scope, type Value } from "@/lib/control";
import { peerKeys } from "@/features/peer/queries";
import { type Crawl, summary, crawlKey } from "./history";
import { activity, activitySql, type CaptureFilters, capturesSql } from "./captures";

function statusReader() {
  const waiting: (() => void)[] = [];
  let available = 3;
  return async (scope: Scope, key: string, signal: AbortSignal) => {
    if (available) available--;
    else await new Promise<void>((start) => waiting.push(start));
    try {
      signal.throwIfAborted();
      return await control.crawlStatus(scope, key);
    } finally {
      const next = waiting.shift();
      if (next) next();
      else available++;
    }
  };
}

const listKey = (scope: Scope) => ["crawls", scope, "list"];
const statusKey = (scope: Scope, key: string) => ["crawls", scope, "status", key];

export function useHistory(scope: Scope, requesting: boolean) {
  const [read] = useState(statusReader);
  const list = useQuery({
    queryKey: listKey(scope),
    queryFn: () => control.listCrawls(scope),
    networkMode: "always",
    refetchInterval: requesting ? 2000 : 15000,
  });
  const fleetCrawls = list.data ?? [];
  const statuses = useQueries({
    queries: fleetCrawls.map((fleetCrawl) => {
      const key = crawlKey(fleetCrawl);
      return queryOptions({
        queryKey: statusKey(scope, key),
        queryFn: ({ signal }) => read(scope, key, signal),
        networkMode: "always",
        staleTime: 5000,
        refetchInterval: ({ state: { data, status } }) => {
          if (status === "error" || !data) return 60000;
          if (data.state === "StillCollecting" || (data.index_answered && data.awaiting_indexing)) return 5000;
          return data.partial ? 15000 : 60000;
        },
      });
    }),
  });
  const crawls = fleetCrawls.map((item, i) => summary(item, statuses[i].isError ? null : statuses[i].data));
  return { list, crawls, checking: statuses.some((s) => s.isPending) };
}

export function useWatchCrawl(scope: Scope) {
  const client = useQueryClient();
  return useMutation({
    networkMode: "always",
    mutationFn: (key: string) => control.watchCrawl(scope, key),
    onSuccess: async (status, key) => {
      const queryKey = statusKey(scope, key);
      await client.cancelQueries({ queryKey });
      client.setQueryData(queryKey, status);
      const list = { queryKey: listKey(scope) };
      await client.cancelQueries(list);
      await client.invalidateQueries(list);
    },
  });
}

function captureQuery<T>(scope: Scope, crawl: Crawl, sql: string | null, read: (rows: Value[][]) => T) {
  const revision = `${crawl.saved}/${crawl.indexed}/${crawl.status}`;
  return queryOptions({
    queryKey: ["crawl-captures", scope, crawl.id, sql],
    networkMode: "always",
    queryFn: sql === null ? skipToken : async ({ signal }) => {
      const answer = await control.sql(sql, signal, scope);
      return { value: read(answer.rows), coverage: answer.coverage, uncertain: answer.indexingUncertain, revision };
    },
    staleTime: ({ state }) => state.data?.revision === revision ? Infinity : 0,
    refetchInterval: ({ state }) => state.status === "success" && (state.data?.revision !== revision || state.data?.uncertain) ? 15000 : false,
    gcTime: 120000,
  });
}

export function activityQuery(scope: Scope, crawl: Crawl) {
  return captureQuery(scope, crawl, activitySql(crawl), activity);
}

export function previewQuery(scope: Scope, crawl: Crawl, filters: CaptureFilters) {
  return captureQuery(scope, crawl, capturesSql(crawl, filters, true), (rows) => rows);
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
  const refresh = () => void client.invalidateQueries({ queryKey: listKey(scope) });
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
