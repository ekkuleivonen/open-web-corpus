import { useMutation, useQuery } from "@tanstack/react-query";
import { control } from "@/lib/control";

export const queryKeys = {
  tables: ["tables"] as const,
};

export function useTables() {
  return useQuery({ queryKey: queryKeys.tables, queryFn: control.tables, staleTime: Infinity });
}

export function useRunSql() {
  return useMutation({ mutationFn: control.sql });
}
