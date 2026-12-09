import { useState } from "react";

export function useSelection<T>(rows: T[], keyOf: (row: T) => string) {
  const [chosen, setChosen] = useState<string | null | undefined>(undefined);
  const selected = chosen === undefined ? rows[0] : rows.find((row) => keyOf(row) === chosen);
  return {
    selected,
    selectedKey: selected ? keyOf(selected) : null,
    select: (row: T) => setChosen(keyOf(row)),
  };
}
