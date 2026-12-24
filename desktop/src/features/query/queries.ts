import { useQuery } from "@tanstack/react-query";
import { SQL_FUNCTIONS } from "@/features/query/sql-functions";
import { control } from "@/lib/control";

export const queryKeys = {
  tables: ["tables"] as const,
  functions: ["functions"] as const,
};

export function useTables() {
  return useQuery({
    queryKey: queryKeys.tables,
    queryFn: control.tables,
    networkMode: "always",
    staleTime: 10000,
  });
}

export function useFunctions() {
  return useQuery({
    queryKey: queryKeys.functions,
    queryFn: control.functions,
    select: (names) => SQL_FUNCTIONS.filter((item) => names.includes(item.name)),
    networkMode: "always",
    staleTime: 10000,
  });
}
