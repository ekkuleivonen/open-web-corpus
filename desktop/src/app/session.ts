import { useNavigate } from "@tanstack/react-router";
import { clearQuery } from "@/features/query/run";
import type { NewCrawl, Scope } from "@/lib/control";
import { createStore } from "@/lib/store";

export const newCrawlSheet = createStore<{ scope: Scope; initial: NewCrawl } | null>(null);

type QueryOrigin = "/crawls" | "/browse" | "/explore";
export const queryDraft = createStore<{ sql: string; from?: QueryOrigin; scope?: Scope } | null>(null);

export type ActionError = { message: string; at: number };

export const lastActionError = createStore<ActionError | null>(null);

export function openNewCrawl(scope: Scope, initial: NewCrawl = { pattern: "", from: null, limit: null }) {
  if (!newCrawlSheet.get()) newCrawlSheet.set({ scope, initial });
}

export function useOpenQuery(from: QueryOrigin, scope: Scope) {
  const navigate = useNavigate();
  return (sql: string) => {
    clearQuery();
    queryDraft.set({ sql, from, scope });
    void navigate({ to: "/sql" });
  };
}

export function reportActionError(error: unknown) {
  lastActionError.set({ message: error instanceof Error ? error.message : String(error), at: Date.now() });
}
