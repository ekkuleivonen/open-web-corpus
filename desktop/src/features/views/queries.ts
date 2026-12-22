import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { queryKeys } from "@/features/query/queries";
import { control, type DeleteViewRequest, type SaveViewRequest, type Scope, type ViewInfo } from "@/lib/control";

const TABLES_KEY = ["tables"] as const;

export const viewKeys = {
  all: ["views"] as const,
  list: (scope: Scope) => ["views", scope] as const,
};

export function useViews(scope: Scope | null | undefined) {
  const canList = Boolean(scope) && typeof control.listViews === "function";
  return useQuery({
    queryKey: scope ? viewKeys.list(scope) : ["views", null],
    queryFn: () => {
      if (!scope || typeof control.listViews !== "function") return Promise.resolve<ViewInfo[]>([]);
      return control.listViews(scope);
    },
    enabled: canList,
    networkMode: "always",
    staleTime: 10000,
  });
}

export function useSaveView(scope: Scope) {
  const client = useQueryClient();
  return useMutation({
    networkMode: "always",
    retry: false,
    mutationFn: (request: SaveViewRequest) => control.saveView(scope, request),
    onSuccess: (_, request) => {
      if (!request.dry_run) {
        void client.invalidateQueries({ queryKey: viewKeys.all });
        void client.invalidateQueries({ queryKey: queryKeys?.tables ?? TABLES_KEY });
      }
    },
  });
}

export function useDeleteView(scope: Scope) {
  const client = useQueryClient();
  return useMutation({
    networkMode: "always",
    retry: false,
    mutationFn: (request: DeleteViewRequest) => control.deleteView(scope, request),
    onSuccess: () => {
      void client.invalidateQueries({ queryKey: viewKeys.all });
      void client.invalidateQueries({ queryKey: queryKeys?.tables ?? TABLES_KEY });
    },
  });
}
