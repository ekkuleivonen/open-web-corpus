import { createStore } from "@/lib/store";

export const newCrawlSheet = createStore(false);

export const queryDraft = createStore<string | null>(null);

export type ActionError = { message: string; at: number };

export const lastActionError = createStore<ActionError | null>(null);

export function openNewCrawl() {
  newCrawlSheet.set(true);
}

export function openQuery(sql: string) {
  queryDraft.set(sql);
}

export function reportActionError(error: unknown) {
  lastActionError.set({ message: error instanceof Error ? error.message : String(error), at: Date.now() });
}
