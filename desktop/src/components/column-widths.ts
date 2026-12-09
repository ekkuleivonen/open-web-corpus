import { useCallback, useState } from "react";

export type ColumnWidths = Record<string, number>;

export const MIN_COLUMN_WIDTH = 48;

function read(key: string): ColumnWidths {
  try {
    const stored = JSON.parse(localStorage.getItem(key) ?? "{}");
    return stored && typeof stored === "object" ? stored : {};
  } catch {
    return {};
  }
}

function write(key: string, widths: ColumnWidths) {
  try {
    localStorage.setItem(key, JSON.stringify(widths));
  } catch {
    return;
  }
}

export function useColumnWidths(id: string) {
  const key = `owc.columns.${id}`;
  const [widths, setWidths] = useState<ColumnWidths>(() => read(key));

  const update = useCallback(
    (next: ColumnWidths) => {
      setWidths(next);
      write(key, next);
    },
    [key],
  );

  const reset = useCallback(() => update({}), [update]);

  return { widths, update, reset };
}
