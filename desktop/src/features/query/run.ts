import { control, type QueryResult, type Scope } from "@/lib/control";
import { createStore } from "@/lib/store";

export type QueryRun =
  | { status: "idle"; id: number }
  | { status: "running"; id: number; startedAt: number; controller: AbortController }
  | { status: "done"; id: number; result: QueryResult }
  | { status: "failed"; id: number; message: string };

export const queryRun = createStore<QueryRun>({ status: "idle", id: 0 });

export function runQuery(sql: string, scope?: Scope) {
  const current = queryRun.get();
  if (current.status === "running" || sql.trim() === "") return;
  const id = current.id + 1;
  const controller = new AbortController();
  queryRun.set({ status: "running", id, startedAt: Date.now(), controller });
  control.sql(sql, controller.signal, scope).then(
    (result) => {
      if (queryRun.get().id === id) queryRun.set({ status: "done", id, result });
    },
    (error: unknown) => {
      if (controller.signal.aborted || queryRun.get().id !== id) return;
      queryRun.set({ status: "failed", id, message: error instanceof Error ? error.message : String(error) });
    },
  );
}

export function cancelQuery() {
  const current = queryRun.get();
  if (current.status !== "running") return;
  current.controller.abort();
  queryRun.set({ status: "idle", id: current.id + 1 });
}

export function clearQuery() {
  cancelQuery();
  queryRun.set({ status: "idle", id: queryRun.get().id + 1 });
}
