import { queryOptions } from "@tanstack/react-query";
import { control } from "@/lib/control";

export function diaryQuery(generation: number, paused: boolean) {
  return queryOptions({
    queryKey: ["diary", generation],
    queryFn: ({ signal }) => {
      signal.throwIfAborted();
      return control.diary(generation);
    },
    enabled: !paused,
    refetchInterval: paused ? false : 3000,
    refetchOnWindowFocus: !paused,
    gcTime: 0,
  });
}
