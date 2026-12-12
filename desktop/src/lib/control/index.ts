import { invoke } from "@tauri-apps/api/core";
import { sampleNetworks } from "./samples";
import type { NetworkEntry, NetworkStatus, QueryResult, TableInfo, Value } from "./types";

export type * from "./types";

const SAMPLE_DELAY_MS = 250;

function sample<T>(value: T): Promise<T> {
  return new Promise((resolve) => setTimeout(() => resolve(structuredClone(value)), SAMPLE_DELAY_MS));
}

type Answer = { columns: string[]; rows: Value[][] };

async function sql(query: string, signal?: AbortSignal): Promise<QueryResult> {
  const [id] = crypto.getRandomValues(new Uint32Array(1));
  const startedAt = performance.now();
  const cancel = () => void invoke("cancel_sql", { id });
  signal?.addEventListener("abort", cancel, { once: true });
  try {
    const answer = await invoke<Answer>("sql", { id, sql: query });
    return { ...answer, elapsedMs: Math.round(performance.now() - startedAt) };
  } finally {
    signal?.removeEventListener("abort", cancel);
  }
}

function typeName(arrowType: string) {
  if (/^(Large)?Utf8(View)?$/.test(arrowType)) return "text";
  if (/^U?Int\d+$/.test(arrowType)) return "integer";
  if (/^Float\d+$/.test(arrowType)) return "float";
  if (arrowType === "Boolean") return "boolean";
  if (arrowType.startsWith("Timestamp")) return "timestamp";
  return arrowType;
}

function columnOf(answer: QueryResult, name: string) {
  const index = answer.columns.indexOf(name);
  if (index < 0) throw new Error(`the peer's answer has no ${name} column`);
  return answer.rows.map((row) => String(row[index]));
}

async function tables(): Promise<TableInfo[]> {
  const shown = await sql("SHOW TABLES");
  const schemas = columnOf(shown, "table_schema");
  const names = columnOf(shown, "table_name").filter((_, row) => schemas[row] !== "information_schema");
  return Promise.all(
    names.map(async (name) => {
      const described = await sql(`DESCRIBE ${name}`);
      const types = columnOf(described, "data_type");
      return {
        name,
        columns: columnOf(described, "column_name").map((column, row) => ({ name: column, type: typeName(types[row]) })),
      };
    }),
  );
}

export const control = {
  status: () => invoke<NetworkStatus>("status"),
  start: (network: string) => invoke<string>("start", { network }),
  networks: (): Promise<NetworkEntry[]> => sample(sampleNetworks),
  selectNetwork: (name: string): Promise<void> => {
    for (const network of sampleNetworks) network.selected = network.name === name;
    return sample(undefined);
  },
  tables,
  sql,
};
