import { useMutation, useQueryClient } from "@tanstack/react-query";
import { control, type NetworkStatus, type Scope } from "@/lib/control";
import { peerKeys } from "@/features/peer/queries";

type Request = Parameters<typeof control.requestCrawl>[0];

export function useRequestCrawl(scope: Scope) {
  const client = useQueryClient();
  return useMutation({
    mutationKey: ["request-crawl", scope],
    networkMode: "always",
    retry: false,
    mutationFn: async (request: Request) => {
      try {
        await control.requestCrawl(request);
      } catch (error) {
        const status = client.getQueryData<NetworkStatus>([...peerKeys.status, scope.generation]);
        if (status?.peer?.networkId === scope.networkId) throw error;
      }
    },
  });
}
