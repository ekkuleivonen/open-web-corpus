import { queryOptions } from "@tanstack/react-query";
import { control, type LogLevel } from "@/lib/control";

export function logsQuery(generation: number, paused: boolean, level: LogLevel | null = null) {
  return queryOptions({
    queryKey: ["logs", generation, level],
    queryFn: ({ signal }) => {
      signal.throwIfAborted();
      return control.logs(generation, level);
    },
    enabled: !paused,
    refetchInterval: paused ? false : 3000,
    refetchOnWindowFocus: !paused,
    networkMode: "always",
    gcTime: 0,
  });
}
