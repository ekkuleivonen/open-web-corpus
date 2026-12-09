import { useCallback, useRef, useState } from "react";

export type ColumnWidths = Record<string, number>;

export const MIN_COLUMN_WIDTH = 48;

function read(key: string | null): ColumnWidths {
  if (key === null) return {};
  try {
    const stored: unknown = JSON.parse(localStorage.getItem(key) ?? "{}");
    if (!stored || typeof stored !== "object" || Array.isArray(stored)) return {};
    return Object.fromEntries(
      Object.entries(stored).filter(
        (entry): entry is [string, number] => typeof entry[1] === "number" && Number.isFinite(entry[1]) && entry[1] > 0,
      ),
    );
  } catch {
    return {};
  }
}

function write(key: string | null, widths: ColumnWidths) {
  if (key === null) return;
  try {
    localStorage.setItem(key, JSON.stringify(widths));
  } catch {
    return;
  }
}

export function useColumnWidths(id: string | null) {
  const key = id === null ? null : `owc.columns.${id}`;
  const [widths, setWidths] = useState<ColumnWidths>(() => read(key));
  const latest = useRef(widths);

  const update = useCallback((next: ColumnWidths) => {
    latest.current = next;
    setWidths(next);
  }, []);

  const commit = useCallback(() => write(key, latest.current), [key]);

  const replace = useCallback(
    (next: ColumnWidths) => {
      update(next);
      write(key, next);
    },
    [update, key],
  );

  return { widths, update, commit, replace };
}
