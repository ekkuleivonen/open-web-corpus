import { useQuery, useQueryClient } from "@tanstack/react-query";
import { Layers } from "lucide-react";
import { type RefObject, useEffect } from "react";
import { AgentIcon } from "@/components/icons/agent-icon";
import { Button } from "@/components/ui/button";
import { type HarnessInfo, agentBridge } from "@/features/agent/bridge";
import { Tooltip } from "./panel";
import { type Pick, useHighlight } from "./use-highlight";

const HARNESS_STALE_MS = 30_000;

export function HighlightMenu({
  content,
  onView,
  onAsk,
}: {
  content: RefObject<HTMLElement | null>;
  onView: (pick: Pick) => void;
  onAsk: (pick: Pick) => void;
}) {
  const { pick, drop } = useHighlight(content);
  const queryClient = useQueryClient();
  const harnesses = useQuery({
    queryKey: ["agent", "harnesses"],
    queryFn: () => {
      const cached = queryClient.getQueryData<HarnessInfo[]>(["agent", "harnesses"]);
      const hadAvailable = cached === undefined || cached.some((harness) => harness.available);
      return agentBridge.harnesses(!hadAvailable);
    },
    networkMode: "always",
    staleTime: HARNESS_STALE_MS,
    refetchInterval: pick?.parsed ? HARNESS_STALE_MS : false,
    retry: false,
  });

  useEffect(() => {
    if (!pick?.parsed || harnesses.isFetching) return;
    if (harnesses.isStale || harnesses.isError || harnesses.isRefetchError) {
      void harnesses.refetch();
    }
  }, [pick?.range, pick?.parsed]);

  const canView = Boolean(
    pick?.parsed &&
      harnesses.status === "success" &&
      !harnesses.error &&
      harnesses.data.some((harness) => harness.available),
  );
  if (!pick) return null;
  return (
    <Tooltip anchor={pick.anchor} onClose={drop}>
      {canView && (
        <>
          <Button
            type="button"
            size="xs"
            variant="ghost"
            className="font-medium text-foreground"
            title="Your AI reads what you highlighted and checks other saved pages of this site"
            onClick={() => {
              drop();
              onView(pick);
            }}
          >
            <Layers />
            Make into a view
          </Button>
          <span aria-hidden="true" className="mx-0.5 h-4 w-px bg-border" />
        </>
      )}
      <Button
        type="button"
        size="xs"
        variant="ghost"
        className="text-muted-foreground hover:text-foreground"
        onClick={() => {
          drop();
          onAsk(pick);
        }}
      >
        <AgentIcon />
        Ask
      </Button>
    </Tooltip>
  );
}
