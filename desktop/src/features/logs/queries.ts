import { queryOptions } from "@tanstack/react-query";
import { control } from "@/lib/control";

export function logsQuery(generation: number, paused: boolean) {
  return queryOptions({
    queryKey: ["logs", generation],
    queryFn: ({ signal }) => {
      signal.throwIfAborted();
      return control.logs(generation);
    },
    enabled: !paused,
    refetchInterval: paused ? false : 3000,
    refetchOnWindowFocus: !paused,
    gcTime: 0,
  });
}
