import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { control } from "@/lib/control";

export const crawlKeys = {
  crawls: ["crawls"] as const,
};

export function useCrawls() {
  return useQuery({ queryKey: crawlKeys.crawls, queryFn: control.crawls });
}

export function useRequestCrawl() {
  const queryClient = useQueryClient();
  return useMutation({
    mutationFn: control.requestCrawl,
    onSuccess: () => queryClient.invalidateQueries({ queryKey: crawlKeys.crawls }),
  });
}
