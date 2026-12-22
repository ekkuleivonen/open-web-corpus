import { useQuery } from "@tanstack/react-query";
import { control } from "@/lib/control";

export const queryKeys = {
  tables: ["tables"] as const,
};

export function useTables() {
  return useQuery({
    queryKey: queryKeys.tables,
    queryFn: control.tables,
    networkMode: "always",
    staleTime: 10000,
  });
}
