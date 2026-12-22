import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { control, type DeleteViewRequest, type SaveViewRequest, type Scope, type ViewInfo } from "@/lib/control";

const VIEWS_REFRESH_INTERVAL_MS = 15_000;

export const viewKeys = {
  all: ["views"] as const,
  list: (scope: Scope) => ["views", scope] as const,
};

export function useViews(scope: Scope | null | undefined) {
  return useQuery({
    queryKey: scope ? viewKeys.list(scope) : ["views", null],
    queryFn: () => {
      if (!scope) return Promise.resolve<ViewInfo[]>([]);
      return control.listViews(scope);
    },
    enabled: Boolean(scope),
    networkMode: "always",
    staleTime: 10_000,
    refetchInterval: VIEWS_REFRESH_INTERVAL_MS,
    refetchIntervalInBackground: false,
  });
}

export function useSaveView(scope: Scope) {
  const client = useQueryClient();
  return useMutation({
    networkMode: "always",
    retry: false,
    meta: { inlineError: true },
    mutationFn: (request: SaveViewRequest) => control.saveView(scope, request),
    onSuccess: (_, request) => {
      if (!request.dry_run) {
        void client.invalidateQueries({ queryKey: viewKeys.all });
      }
    },
  });
}

export function useDeleteView(scope: Scope) {
  const client = useQueryClient();
  return useMutation({
    networkMode: "always",
    retry: false,
    meta: { inlineError: true },
    mutationFn: (request: DeleteViewRequest) => control.deleteView(scope, request),
    onSuccess: () => {
      void client.invalidateQueries({ queryKey: viewKeys.all });
    },
  });
}
