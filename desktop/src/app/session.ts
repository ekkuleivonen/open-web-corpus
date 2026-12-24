import { useNavigate } from "@tanstack/react-router";
import { useOptionalResearch } from "@/app/research";
import { clearQuery } from "@/features/query/run";
import type { NewCrawl, Scope } from "@/lib/control";
import { formatSql } from "@/lib/sql";
import { createStore } from "@/lib/store";

export const newCrawlSheet = createStore<{ scope: Scope; initial: NewCrawl } | null>(null);
export const watchedCrawl = createStore<string | null>(null);
export const selectedViewName = createStore<string | null>(null);
export type SetupIntent = "auto" | "welcome" | "join" | "picker" | "remote";
export const setupIntent = createStore<SetupIntent>("auto");
export type SoloOnboardingPage = "welcome" | "join" | "create";
export const soloOnboarding = createStore<SoloOnboardingPage | null>(null);

export function openSoloOnboarding(page: SoloOnboardingPage = "welcome") {
  soloOnboarding.set(page);
}

type QueryOrigin = "/crawls" | "/browse" | "/views";
export const queryDraft = createStore<{ sql: string; from?: QueryOrigin; scope?: Scope } | null>(null);

export type ActionError = { message: string; at: number };

export const lastActionError = createStore<ActionError | null>(null);

export function openNewCrawl(scope: Scope, initial: NewCrawl = { pattern: "", from: null, limit: null }) {
  if (!newCrawlSheet.get()) newCrawlSheet.set({ scope, initial });
}

export function useOpenQuery(from: QueryOrigin, scope: Scope) {
  const navigate = useNavigate();
  const research = useOptionalResearch();
  return (sql: string) => {
    if (research) {
      research.openSql(sql);
      return;
    }
    clearQuery();
    queryDraft.set({ sql: formatSql(sql), from, scope });
    void navigate({ to: "/sql" });
  };
}

export function reportActionError(error: unknown) {
  lastActionError.set({ message: error instanceof Error ? error.message : String(error), at: Date.now() });
}
