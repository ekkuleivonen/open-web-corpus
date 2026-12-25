import { queryOptions, skipToken, useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { control, type NewCrawl, type Scope, type Value } from "@/lib/control";
import { type Crawl, following } from "./history";
import { activity, activitySql, type CaptureFilters, capturesSql } from "./captures";

const listKey = (scope: Scope) => ["crawls", scope, "list"];

export function useHistory(scope: Scope, active: boolean) {
  const list = useQuery({
    queryKey: listKey(scope),
    queryFn: () => control.listCrawls(scope),
    networkMode: "always",
    refetchInterval: ({ state }) => active || state.data?.some(following) ? 2000 : 15000,
  });
  const crawls = (list.data ?? []).map((crawl) => ({
    ...crawl,
    id: `${crawl.site}/${crawl.name}`,
    last_known: crawl.last_known || list.isError,
    ready_last_known: crawl.ready_last_known || list.isError,
  }));
  return { list, crawls };
}

function captureQuery<T>(scope: Scope, crawl: Crawl, sql: string | null, read: (rows: Value[][]) => T) {
  const revision = `${crawl.captures}/${crawl.ready_captures}/${crawl.state}`;
  return queryOptions({
    queryKey: ["crawl-captures", scope, crawl.id, sql],
    networkMode: "always",
    queryFn: sql === null ? skipToken : async ({ signal }) => {
      const answer = await control.sql(sql, signal, scope);
      return { value: read(answer.rows), uncertain: answer.indexingUncertain, revision };
    },
    staleTime: ({ state }) => state.data?.revision === revision ? Infinity : 0,
    refetchInterval: ({ state }) => {
      if (!crawl.ended) return 5000;
      return state.status === "success" && (state.data?.revision !== revision || state.data?.uncertain) ? 15000 : false;
    },
    gcTime: 120000,
  });
}

export function activityQuery(scope: Scope, crawl: Crawl) {
  return captureQuery(scope, crawl, activitySql(crawl), activity);
}

export function previewQuery(scope: Scope, crawl: Crawl, filters: CaptureFilters) {
  return captureQuery(scope, crawl, capturesSql(crawl, filters, "preview"), (rows) => rows);
}

export function useRequestCrawl(scope: Scope) {
  const client = useQueryClient();
  return useMutation({
    networkMode: "always",
    retry: false,
    mutationFn: (request: NewCrawl) => control.requestCrawl(scope, request),
    onSuccess: () => void client.invalidateQueries({ queryKey: listKey(scope) }),
  });
}
